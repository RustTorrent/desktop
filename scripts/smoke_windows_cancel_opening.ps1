# Leave a player waiting for byte zero, then decode a complete file in the same torrent.
param([string]$Application, [string]$Work, [switch]$FirstOpen)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero

function Shows-ColourBars {
    $bitmap = Get-WindowBitmap
    try {
        # The sample contains vertical bars that brighten from left to right.
        # Check both the brightness ramp and the same bars in two different rows.
        $previous = $null
        $steps = 0
        foreach ($column in .25, .35, .45, .55, .65, .75) {
            $x = [int]($bitmap.Width * $column)
            $upper = $bitmap.GetPixel($x, [int]($bitmap.Height * .35))
            $lower = $bitmap.GetPixel($x, [int]($bitmap.Height * .65))
            if ([Math]::Abs($upper.R - $lower.R) -gt 8 -or [Math]::Abs($upper.G - $lower.G) -gt 8 -or
                [Math]::Abs($upper.B - $lower.B) -gt 8) { return $false }
            $brightness = ($upper.R + $upper.G + $upper.B) / 3
            if ($null -ne $previous -and $brightness - $previous -ge 8) { $steps++ }
            $previous = $brightness
        }
        return $steps -ge 4
    } finally { $bitmap.Dispose() }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"'
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'the import window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    Invoke-Button 'Añadir y reproducir…'
    $backMs = $null
    $timer = [Diagnostics.Stopwatch]::new()
    if ($FirstOpen) {
        Invoke-Button 'Chart.mkv' -activationTimer $timer
    } else {
        Invoke-Button 'Offline.avi'
        $null = Wait-Until 'the first frame blocked on missing torrent data' {
            (Named 'Esperando piezas del torrent') -and (Named 'Volver a transferencias (Esc)') -and (Playback-Time) -le 0 -and
                -not (Named 'Abriendo archivo…') -and -not (Named 'Esperando el primer fotograma…')
        } 35
        $nameProperty = [Windows.Automation.AutomationElement]::NameProperty
        $openTorrent = [Windows.Automation.PropertyCondition]::new($nameProperty, 'Abrir torrent')
        $surface = [Windows.Automation.PropertyCondition]::new($nameProperty, 'Superficie de vídeo')
        Invoke-Button 'Volver a transferencias (Esc)' -activationTimer $timer
        $null = Wait-Until 'the manager becomes usable while byte zero is still unavailable' {
            $root = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
            $button = $root.FindFirst($descendants, $openTorrent)
            $button -and $button.Current.IsEnabled -and -not $root.FindFirst($descendants, $surface)
        }
        $backMs = $timer.ElapsedMilliseconds
        Invoke-Button 'Todas'
        Invoke-Button 'Opening study'
        Invoke-Button 'Archivos'
        Play-FileRow 'Chart.mkv' -activationTimer $timer
    }
    $null = Wait-Until 'the HEVC chart renders in the player' { Shows-ColourBars } 30
    $frameMs = $timer.ElapsedMilliseconds
    $seconds = Wait-Until 'the HEVC video advances with its own transport and no waiting status' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        if ($labels -cnotcontains 'Chart.mkv' -or $labels -cnotcontains 'Superficie de vídeo' -or
            ($labels -cnotcontains 'Pausar (Espacio)' -and $labels -cnotcontains 'Volver a reproducir (Espacio)') -or
            $labels -ccontains 'Esperando piezas del torrent' -or $labels -ccontains 'Abriendo archivo…' -or
            $labels -ccontains 'Esperando el primer fotograma…') { return }
        # This short clip may have reached EOF before the next accessibility poll.
        foreach ($label in $labels) {
            if ($label -match '^Ir a un momento \(Ctrl\+G\) · (\d+):(\d\d)$') {
                $at = 60 * [int]$matches[1] + [int]$matches[2]
                if ($at -gt 0) { return $at }
            }
        }
    }
    [void][SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'RustTorrent did not exit normally' }
    @{backMs=$backMs; frameMs=$frameMs; seconds=$seconds} |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'result.json') -Encoding UTF8
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
