# Private-desktop UI Automation worker for magnet inspection and recovery.
param([string]$Application, [string]$Work, [switch]$KeepSearching, [switch]$PeerRetry)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero

function Edit-Value($label) {
    foreach ($node in (Controls)) {
        if ($node.Current.ControlType -ne [Windows.Automation.ControlType]::Edit -or
            $node.Current.Name -cne $label) { continue }
        return $node.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
    }
}

function Test-MagnetTrackers {
    Invoke-Button 'Ver archivos'
    $null = Wait-Until 'redacted tracker failure before the magnet deadline' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        if ($labels | Where-Object { $_ -is [string] -and ($_.Contains($case.secret) -or $_.Contains($case.tracker_path)) }) {
            throw 'Private tracker path or raw server text was displayed'
        }
        ($labels -like '*Acceso denegado (HTTP 403)*') -and ($labels -like "*$($case.origin)*") -and (Named 'Editar fuentes…')
    } 15
    if ($KeepSearching) {
        $null = Wait-Until 'same-origin sources report failure and success separately' {
            $first = Named "$($case.origin) (1)"
            $second = Named "$($case.origin) (2)"
            $denied = Named 'Acceso denegado (HTTP 403)'
            $accepted = Named 'Anuncio recibido'
            $first -and $second -and $denied -and $accepted -and
                $first.Current.BoundingRectangle.Top -lt $denied.Current.BoundingRectangle.Top -and
                $denied.Current.BoundingRectangle.Top -lt $second.Current.BoundingRectangle.Top -and
                $second.Current.BoundingRectangle.Top -lt $accepted.Current.BoundingRectangle.Top
        }
        # Hold one peer's real metadata reply across the window changes. The
        # same request must deliver the file list when it is released.
        [IO.File]::WriteAllText((Join-Path $Work 'continue'), '')
        $null = Wait-Until 'outstanding metadata request' { Test-Path -LiteralPath (Join-Path $Work 'requested') } 30
        $manager = $windowHandle
        Invoke-Button 'Separar diálogo en una ventana'
        $child = Wait-Until 'separate window containing the active magnet search' {
            $hwnd = [SmokeWindow]::FindTitle($app.Id, 'Añadir magnet · RustTorrent')
            if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
        }
        Invoke-Button 'Ajustes'
        $null = Wait-Until 'settings accessible in the library' { Named 'Buscar un ajuste' }
        $windowHandle = $child
        $null = Wait-Until 'search retained and docking disabled while settings is open' {
            $dock = Named 'Acoplar diálogo a la biblioteca' -Actionable
            $dock -and -not $dock.Current.IsEnabled -and (Named 'Anuncio recibido') -and (Named 'Editar fuentes…')
        }
        $windowHandle = $manager
        Invoke-Button 'Cancelar'
        $windowHandle = $child
        Invoke-Button 'Acoplar diálogo a la biblioteca'
        $windowHandle = $manager
        $null = Wait-Until 'the original search returned to the library' {
            [SmokeWindow]::FindTitle($app.Id, 'Añadir magnet · RustTorrent') -eq [IntPtr]::Zero -and
                (Named 'Anuncio recibido') -and (Named 'Editar fuentes…')
        }
        [IO.File]::WriteAllText((Join-Path $Work 'release-metadata'), '')
    } else {
        Invoke-Button 'Editar fuentes…'
        $null = Wait-Until 'original magnet parameters and editable refused tracker' {
            (Edit-Value 'Enlace magnet') -ceq $case.base -and (Edit-Value 'Trackers del magnet') -ceq $case.bad
        }
        $field = (Controls) | Where-Object {
            $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and $_.Current.Name -ceq 'Trackers del magnet'
        } | Select-Object -First 1
        $field.SetFocus()
        # Select the last character via UIA, then delete it from the real field.
        # No global keyboard state or clipboard is needed on the private desktop.
        $range = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).DocumentRange
        $range.MoveEndpointByRange([Windows.Automation.Text.TextPatternRangeEndpoint]::Start, $range,
                                   [Windows.Automation.Text.TextPatternRangeEndpoint]::End)
        [void]$range.MoveEndpointByUnit([Windows.Automation.Text.TextPatternRangeEndpoint]::Start,
                                       [Windows.Automation.Text.TextUnit]::Character, -1)
        $range.Select()
        $vk = 0x2e
        $scan = [SmokeWindow]::MapVirtualKey($vk, 0)
        $down = 1 -bor ($scan -shl 16)
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]$vk, [IntPtr]$down)
        Start-Sleep -Milliseconds 80
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]$vk, [IntPtr]($down -bor 0xc0000000))
        $null = Wait-Until 'corrected origin without the erroneous suffix' {
            (Edit-Value 'Trackers del magnet') -ceq $case.bad.Substring(0,$case.bad.Length-1)
        }
        Invoke-Button 'Ver archivos'
    }
    $null = Wait-Until 'metadata and matching native file selection' {
        (Test-Path -LiteralPath (Join-Path $Work 'metadata')) -and
            (Named "Seleccionar $($case.file)") -and (Named 'Añadir')
    } 30
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'empty library after cancelling file selection' {
        (Named 'Abrir torrent') -and -not (Named 'Añadir') -and -not (Named $case.name)
    }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.Arguments = '--magnet "' + $case.magnet + '"'
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native magnet window from the registered opener' {
        $hwnd = [SmokeWindow]::Find($app.Id)
        if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
    } 25
    [void][SmokeWindow]::MoveWindow($windowHandle, 48, 36, 1010, 748, $true)
    if ($PeerRetry) {
        . (Join-Path $PSScriptRoot 'smoke_windows_magnet_retry.ps1')
        Test-MagnetPeerRetry
    } else { Test-MagnetTrackers }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not close normally'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
