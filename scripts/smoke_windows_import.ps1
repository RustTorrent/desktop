# UI worker for smoke_windows_priorities.py --import-torrent.
param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$profileDir = Join-Path $Work 'profile'
$app = $null
$windowHandle = [IntPtr]::Zero

function Set-ImportPriority($target, $from, $to) {
    Invoke-Button "$from · $target"
    Invoke-Button $to
}

function Save-ImportTable {
    # Export just the file table. The destination below it can contain the Windows account name.
    $header = (Named 'Seleccionar todos los archivos').Current.BoundingRectangle
    $last = (Named 'Prioridad normal · Resumen.txt').Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'No client coordinates' }
    $scale = $last.Width / 86
    $rect = [Drawing.Rectangle]::FromLTRB(
        [int]($header.Left - $origin.X), [int]($header.Top - $origin.Y),
        [int]($last.Right + 81 * $scale - $origin.X), [int]($last.Bottom - $origin.Y))
    $image = Get-WindowBitmap
    try {
        $table = $image.Clone($rect, $image.PixelFormat)
        try { $table.Save((Join-Path $Work 'priorities.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $table.Dispose() }
    } finally { $image.Dispose() }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.Arguments = '"' + (Join-Path $Work 'import.torrent') + '"'
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native import window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 48, 1010, 800, $true)
    Set-ImportPriority 'Apendice.txt' 'Prioridad normal' 'Baja'
    Set-ImportPriority 'Mapas' 'Prioridad normal' 'Alta'
    Invoke-Button 'Expandir Mapas'
    Set-ImportPriority 'Mapas/Estuario.txt' 'Prioridad alta' 'Normal'
    Invoke-Button 'Seleccionar Mapas/Reserva.txt'
    $null = Wait-Until 'mixed folder with one excluded member' {
        (Named 'Prioridad mixta · Mapas') -and (Named '4 de 5 archivos seleccionados')
    }
    if ($Capture) { Save-ImportTable }
    Set-FileView 'Todos los archivos' 'Omitidos' 'Archivos omitidos'
    $null = Wait-Until 'only the omitted file appears during import' {
        (Named 'Seleccionar Mapas/Reserva.txt') -and -not (Named 'Seleccionar Mapas/Costa.txt') -and
        -not (Named 'Seleccionar Apendice.txt') -and (Named '4 de 5 archivos seleccionados')
    }
    Invoke-Button 'Seleccionar Mapas/Reserva.txt'
    $null = Wait-Until 'no import omissions remain after including the result' {
        (Named 'Ver todos los archivos') -and (Named '5 de 5 archivos seleccionados') -and
        -not (Named 'Seleccionar Mapas/Reserva.txt')
    }
    Set-FileView 'Archivos omitidos' 'Incluidos' 'Archivos incluidos'
    Invoke-Button 'Seleccionar Mapas/Reserva.txt'
    $null = Wait-Until 'live included view preserves the original import selection' {
        (Named 'Seleccionar Mapas/Costa.txt') -and -not (Named 'Seleccionar Mapas/Reserva.txt') -and
        (Named '4 de 5 archivos seleccionados')
    }
    [IO.File]::WriteAllText((Join-Path $Work 'resume'), '')
    Invoke-Button 'Añadir'
    $null = Wait-Until 'selected files received on first import' {
        Test-Path -LiteralPath (Join-Path $Work 'downloaded')
    } 40
    [void][SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Clean application exit failed' }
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
