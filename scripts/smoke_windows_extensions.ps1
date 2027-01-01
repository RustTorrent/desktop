# Exercise suffix filtering in the real import dialog and the restored Files inspector.
param([string]$Application, [string]$Work, [ValidateSet('Import', 'Inspect')][string]$Phase, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$windowHandle = [IntPtr]::Zero
$app = $null
$pilot = 'T01 - Invierno/Piloto.mkv'
$summer = 'T02 - Verano/Piloto.mkv'
$mp4 = 'T01 - Invierno/Muelle.MP4'
$upper = 'T01 - Invierno/Plano.MKV'
$sidecar = 'T01 - Invierno/Notas.mkv.txt'
$notes = 'Archivo.mkv/T01 rodaje.txt'

function Test-Import {
    $name = 'Buscar en los archivos'
    Enter-SearchText $name 't01 *.mkv *.mp4'
    $null = Wait-Until 'only winter MKV and MP4 file rows' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        ($labels -ccontains "Seleccionar $pilot") -and ($labels -ccontains "Seleccionar $mp4") -and
            ($labels -ccontains "Seleccionar $upper") -and ($labels -cnotcontains "Seleccionar $summer") -and
            ($labels -cnotcontains "Seleccionar $sidecar") -and ($labels -cnotcontains "Seleccionar $notes") -and
            ($labels -cnotcontains 'Seleccionar T02 - Verano/Plano.mp4')
    }
    Invoke-Button 'Seleccionar'
    Invoke-Button 'Alta'
    Invoke-Button 'Seleccionar'
    Invoke-Button 'Desmarcar todos'
    $null = Wait-Until 'three skipped, high-priority matches in this draft' {
        (Named "Prioridad alta · $pilot") -and (Named "Prioridad alta · $upper") -and
            (Named "Prioridad alta · $mp4") -and (Named '6 de 9 archivos seleccionados')
    }
    Invoke-Button 'Añadir en pausa'
    Invoke-Button 'Añadir'
    Invoke-Button 'Cerrar detalle'
    $null = Wait-Until 'paused transfer stored in the library' {
        (Get-UiDescription $windowHandle 'Cuaderno de campo') -ceq 'En pausa'
    } 35
}

function Save-Matches {
    $tab = (Named 'Archivos').Current.BoundingRectangle
    $close = (Named 'Cerrar detalle').Current.BoundingRectangle
    $last = @($pilot, $upper, $summer | ForEach-Object { (Named $_).Current.BoundingRectangle.Bottom } |
        Measure-Object -Maximum).Maximum
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Window closed' }
    $image = Get-WindowBitmap
    try {
        $rect = [Drawing.Rectangle]::FromLTRB(
            [Math]::Max(0, [int]($tab.Left - $origin.X - 6)), [Math]::Max(0, [int]($tab.Top - $origin.Y - 4)),
            [Math]::Min($image.Width, [int]($close.Right - $origin.X + 6)), [Math]::Min($image.Height, [int]($last - $origin.Y + 6)))
        $panel = $image.Clone($rect, $image.PixelFormat)
        try { $panel.Save((Join-Path $Work 'extensions.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $panel.Dispose() }
    } finally { $image.Dispose() }
}

function Test-Files {
    Invoke-Button 'Cuaderno de campo' 30
    Invoke-Button 'Piezas'
    Invoke-Button 'Elegir archivo'
    Enter-SearchText 'Buscar en los archivos' 't02 *.mkv'
    $null = Wait-Until 'piece picker offers only the summer MKV, including among namesakes and sidecars' {
        (Named $summer) -and -not (Named 'T02 - Verano/Piloto.mkv.srt') -and
            -not (Named 'T02 - Verano/Plano.mp4') -and -not (Named $pilot)
    }
    Invoke-Button $summer
    $null = Wait-Until 'piece 2 belongs to the selected summer pilot' {
        -not (Named 'Buscar en los archivos') -and (Named $summer) -and (Named 'Pieza 2')
    }
    Invoke-Button 'Archivos'
    Invoke-Button 'T01 - Invierno'
    Invoke-Button $pilot
    Invoke-Button 'Selección de archivos'
    Invoke-Button 'Buscar archivos *.mkv'
    $null = Wait-Until 'the selected file supplies its extension and the search spans both seasons' {
        $field = Named 'Buscar en el torrent'
        $priority = Named 'Prioridad de descarga'
        $field -and $field.Current.HasKeyboardFocus -and
            $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq '*.mkv' -and
            (Named $pilot) -and (Named $upper) -and (Named $summer) -and -not (Named $mp4) -and
            -not (Named $sidecar) -and -not (Named $notes) -and (Named 'Torrent completo · 3 coincidencias') -and
            -not (Named 'Subir un nivel') -and $priority -and -not $priority.Current.IsEnabled
    }
    if ($Capture) { Save-Matches }
    Invoke-Button 'Selección de archivos'
    Invoke-Button 'Seleccionar todo'
    Invoke-Button 'Selección de archivos'
    Invoke-Button 'Incluir en la descarga'
    $null = Wait-Until 'all three MKV rows are now included' {
        $saved = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'profile/session/session.json') | ConvertFrom-Json
        (($saved.torrents.'0'.only_files | Sort-Object) -join ',') -ceq '0,1,3,4,5,6,7,8'
    }
    (Named 'Buscar en el torrent').SetFocus()
    $null = Wait-Until 'search has keyboard focus' { (Named 'Buscar en el torrent').Current.HasKeyboardFocus }
    $escape = 0x1b
    $down = ([SmokeWindow]::MapVirtualKey($escape, 0) -shl 16) -bor 1
    [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$escape, [IntPtr]$down)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$escape, [IntPtr]($down -bor 0xc0000000))
    $null = Wait-Until 'Escape returns to the original winter folder' {
        (Named 'Subir un nivel') -and (Named 'T01 - Invierno') -and
            (Named $pilot) -and (Named $sidecar) -and -not (Named $summer) -and -not (Named 'Borrar búsqueda')
    }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    if ($Phase -eq 'Import') { $start.Arguments = '"' + (Join-Path $Work 'import.torrent') + '"' }
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native RustTorrent window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 45, 40, 1090, 740, $true)
    if ($Phase -eq 'Import') { Test-Import } else { Test-Files }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Clean exit failed' }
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
