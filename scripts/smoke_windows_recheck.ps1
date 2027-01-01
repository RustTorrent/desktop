# UI Automation worker for smoke_windows_recheck.py's private Windows desktop.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$AffectedFiles, [switch]$Baseline)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero

function Wait-Pieces([int]$count, [string]$verified) {
    $null = Wait-Until "$count verified pieces in the selected file" {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $labels -ccontains "$count de 6 piezas verificadas" -and
            $labels -ccontains "$verified de 384,0 KiB"
    } 35
}

function Signal([string]$name) {
    [IO.File]::WriteAllText((Join-Path $Work $name), '')
}

function Wait-Worker([string]$name) {
    $null = Wait-Until $name { Test-Path -LiteralPath (Join-Path $Work $name) } 40
}

function Save-CheckedFrame {
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work 'checked.png'), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Test-OneDamagedPiece {
    Invoke-Button 'Elegir archivo'
    Invoke-Button 'Resumen.txt'
    Wait-Pieces 6 '384,0 KiB'
    $null = Wait-Until 'manually paused torrent' { (Named 'Reanudar').Current.IsEnabled }
    Signal 'initially-verified'
    Wait-Worker 'corrupted'
    # The file changed in place without a size or timestamp change. The
    # existing map must still claim the piece before manual verification.
    Wait-Pieces 6 '384,0 KiB'
    Invoke-Button 'Verificar datos locales'
    Wait-Pieces 5 '320,0 KiB'
    $null = Wait-Until 'completed recheck and exactly one piece lost' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        # The full torrent also has a verified 64 KiB piece in the omitted file.
        $labels -ccontains 'Verificación completada' -and
            $labels -ccontains 'Total verificado en el torrent: 384,0 KiB' -and
            $labels -ccontains 'Datos que han dejado de ser válidos: 64,0 KiB'
    } 25
    # The file begins at global piece 7 (one based). Its third piece
    # lost the hash and the leading 128 KiB should still be readable.
    Invoke-Button 'Tramo siguiente'
    $null = Wait-Until 'second piece' { Named 'Pieza 8' }
    Invoke-Button 'Tramo siguiente'
    $null = Wait-Until 'actual corrupt range and retained pause' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $labels -ccontains 'Pieza 9' -and $labels -ccontains 'Pendiente' -and
            $labels -ccontains 'Se pueden leer 128,0 KiB desde el inicio del archivo.' -and
            (Named 'Reanudar').Current.IsEnabled
    }
    Signal 'checked'
    Wait-Worker 'can-resume'
    if ($Capture) { Save-CheckedFrame }
    Signal 'resume'
    Invoke-Button 'Reanudar'
    Wait-Worker 'repaired'
    Wait-Pieces 6 '384,0 KiB'
    $null = Wait-Until 'repaired range is verified' { (Named 'Pieza 9') -and (Named 'Verificada') }
    Signal 'clean-check'
    Wait-Worker 'clean-ready'
    Invoke-Button 'Verificar datos locales'
    $null = Wait-Until 'rechecking the repaired, active transfer reports no changes' {
        (Named 'Sin cambios en los datos verificados.') -and (Named 'Total verificado en el torrent: 448,0 KiB') -and
            (Named 'Pausar').Current.IsEnabled
    } 30
    Wait-Pieces 6 '384,0 KiB'
}

function Test-AffectedFiles {
    $total = '18 de 30 piezas verificadas'
    $toggle = 'Archivos con cambios (3)'
    $changes = @(
        @('Resumen.txt', '65536 bytes sin verificar · 0 bytes recuperados', 5, '320,0 KiB', 7),
        @('Mapas/Costa.txt', '65536 bytes sin verificar · 0 bytes recuperados', 0, '0 B', 13),
        @('Mapas/Estuario.txt', '0 bytes sin verificar · 131072 bytes recuperados', 6, '384,0 KiB', 19)
    )
    $null = Wait-Until 'all initial file pieces counted while paused' { (Named $total) -and (Named 'Reanudar').Current.IsEnabled } 35
    Signal 'initially-verified'
    Wait-Worker 'changed'
    Invoke-Button 'Verificar datos locales'
    $null = Wait-Until 'two pieces lost and two recovered with the same overall count' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $labels -ccontains 'Verificación completada' -and $labels -ccontains $total -and
            $labels -ccontains 'Datos que han dejado de ser válidos: 128,0 KiB' -and
            $labels -ccontains 'Datos recuperados: 128,0 KiB'
    } 35
    if ($Baseline) {
        if (Named $toggle) { throw 'The previous build already shows a changed-files report' }
        if ($Capture) { Save-CheckedFrame }
    } else {
        $null = Wait-Until 'open the collapsed report with its native toggle' {
            $button = Named $toggle
            if (-not $button -or -not $button.Current.IsEnabled) { return }
            $control = $button.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
            if ($control.Current.ToggleState -ne [Windows.Automation.ToggleState]::Off) { throw 'Expected a collapsed file report' }
            $control.Toggle()
            $true
        }
        $null = Wait-Until 'the accessible report control reports its open state' {
            $pattern = (Named $toggle).GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
            $pattern.Current.ToggleState -eq [Windows.Automation.ToggleState]::On
        }
        foreach ($change in $changes) {
            $name = "Ver piezas de $($change[0])"
            $null = Wait-Until $name {
                $row = Named $name
                if (-not $row) { return }
                $description = $row.Current.HelpText
                if (-not $description) { $description = Get-UiDescription $windowHandle $name }
                $description -ceq $change[1]
            }
        }
        if ((Named 'Ver piezas de Apendice.txt') -or (Named 'Ver piezas de Mapas/Reserva.txt')) {
            throw 'The report includes a file with no change in verified pieces'
        }
        Invoke-Button 'Ordenar por Recuperados'
        $null = Wait-Until 'recovered file sorted above both files with losses' {
            $recovered = (Named 'Ver piezas de Mapas/Estuario.txt').Current.BoundingRectangle.Top
            $lost = (Named 'Ver piezas de Mapas/Costa.txt').Current.BoundingRectangle.Top
            $other = (Named 'Ver piezas de Resumen.txt').Current.BoundingRectangle.Top
            $recovered -lt $lost -and $lost -lt $other
        }
        if ($Capture) { Save-CheckedFrame }
        foreach ($change in $changes) {
            $name = "Ver piezas de $($change[0])"
            if (-not (Named $name)) { Open-ChangedFilesWithKeyboard $toggle }
            Invoke-Button $name
            Wait-Pieces $change[2] $change[3]
            $null = Wait-Until 'exact global piece range of the inspected file' { Named "Pieza $($change[4])" }
        }
    }
    Invoke-Button 'Verificar datos locales'
    $null = Wait-Until 'a subsequent unchanged recheck replaces the previous report' {
        (Named 'Sin cambios en los datos verificados.') -and -not (Named $toggle) -and (Named 'Reanudar').Current.IsEnabled
    } 30
}

function Open-ChangedFilesWithKeyboard($name) {
    (Named $name).SetFocus()
    $null = Wait-Until "keyboard focus on $name" { (Named $name).Current.HasKeyboardFocus }
    $scan = [SmokeWindow]::MapVirtualKey(13, 0)
    $down = 1 -bor ($scan -shl 16)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]13, [IntPtr]$down)) { throw 'Enter down failed' }
    Start-Sleep -Milliseconds 80
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]13, [IntPtr]($down -bor 0xc0000000))) { throw 'Enter up failed' }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'private library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    Invoke-Button 'Atlas de costa' 30
    Invoke-Button 'Piezas'
    if ($AffectedFiles) { Test-AffectedFiles } else { Test-OneDamagedPiece }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not exit normally after repairing the file'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    $report = Join-Path $Work 'error.txt'
    $details | Set-Content -LiteralPath $report -Encoding UTF8
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { (((Controls) | ForEach-Object { Label $_ }) -join ' | ') | Add-Content -LiteralPath $report -Encoding UTF8 } catch {}
    }
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
