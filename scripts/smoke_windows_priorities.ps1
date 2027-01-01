# UI worker launched by smoke_windows_priorities.py on its private desktop.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$CaptureSelection)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$profileDir = Join-Path $Work 'profile'
$app = $null
$windowHandle = [IntPtr]::Zero
$finalFiles = '0,1,3,4'

function Start-Atlas {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'native window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 48, 1010, 700, $true)
    Invoke-Button 'Atlas de costa' 25
    Invoke-Button 'Archivos'
    $null = Wait-Until 'file list' { Named 'Apendice.txt' }
}

function Close-Atlas {
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not close normally'
    }
}

function Wait-Priorities([string]$expected, [string]$wanted = '0,1,2,3') {
    $null = Wait-Until "paused session with included files $wanted and priorities '$expected'" {
        # The engine atomically replaces session.json. A reader that denies
        # FILE_SHARE_DELETE can itself cause a Windows priority-save failure.
        $session = Join-Path $profileDir 'session/session.json'
        $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
        $stream = [IO.File]::Open($session, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
        $reader = [IO.StreamReader]::new($stream)
        try { $json = $reader.ReadToEnd() } finally { $reader.Dispose() }
        $state = $json | ConvertFrom-Json
        $row = $state.torrents.'0'
        if ($row.is_paused -ne $true) { throw 'Changing file settings resumed the paused torrent' }
        $included = if ($null -eq $row.only_files) { '0,1,2,3,4' } else { ($row.only_files | Sort-Object) -join ',' }
        $overrides = if ($row.file_priorities) {
            $row.file_priorities.PSObject.Properties | Sort-Object Name | ForEach-Object { "$($_.Name)=$($_.Value)" }
        }
        $included -ceq $wanted -and ($overrides -join ',') -ceq $expected
    }
}

function Open-Priority {
    Invoke-Button 'Prioridad de descarga'
    $null = Wait-Until 'priority choices' { (Named 'Alta') -and (Named 'Baja') -and (Named 'Normal') }
}

function Choose-Level($label) {
    Open-Priority
    Invoke-Button $label
}

function Check-SelectedLevel([string]$current) {
    foreach ($level in 'Baja', 'Normal', 'Alta') {
        $option = Named $level
        $pattern = $null
        if ($option.Current.ControlType -ne [Windows.Automation.ControlType]::RadioButton -or
            -not $option.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern) -or
            $pattern.Current.IsSelected -ne ($level -ceq $current)) {
            throw "Unexpected radio state for '$level' with '$current' selected"
        }
    }
}

function Folder-Exclusions {
    foreach ($node in (Controls)) {
        if ((Label $node) -like '2 de 3 archivos incluidos*') { return $true }
    }
}

function File-Command($label) {
    Invoke-Button 'Selección de archivos'
    Invoke-Button $label
}

function Save-InspectorCapture($name) {
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work $name), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Check-WantedFiles {
    # Costa and Reserva are selected. Only Costa is included at first.
    Invoke-Button 'Selección de archivos'
    $null = Wait-Until 'both download actions enabled for the mixed selection' {
        $omit = Named 'Omitir de la descarga'
        $include = Named 'Incluir en la descarga'
        $omit -and $include -and $omit.Current.IsEnabled -and $include.Current.IsEnabled
    }
    if ($CaptureSelection) { Save-InspectorCapture 'selection.png' }
    Invoke-Button 'Omitir de la descarga'
    Wait-Priorities '0=low' '0,1,3'
    Invoke-Button 'Mapas/Costa.txt'
    File-Command 'Incluir en la descarga'
    Wait-Priorities '0=low'
    Invoke-Button 'Mapas/Estuario.txt'
    File-Command 'Invertir selección'
    File-Command 'Incluir en la descarga'
    Wait-Priorities '0=low' '0,1,2,3,4'
    File-Command 'Seleccionar todo'
    File-Command 'Omitir de la descarga'
    Wait-Priorities '0=low' '0,1'
    Invoke-Button 'Borrar búsqueda'
    Invoke-Button 'Resumen.txt'
    File-Command 'Omitir de la descarga'
    Wait-Priorities '0=low' '0'
    Invoke-Button 'Apendice.txt'
    Invoke-Button 'Selección de archivos'
    $null = Wait-Until 'last included file cannot be omitted' {
        $omit = Named 'Omitir de la descarga'
        $include = Named 'Incluir en la descarga'
        $omit -and $include -and -not $omit.Current.IsEnabled -and -not $include.Current.IsEnabled
    }
    Invoke-Button 'Selección de archivos'
    Invoke-Button 'Resumen.txt'
    File-Command 'Incluir en la descarga'
    Wait-Priorities '0=low' '0,1'
    Invoke-Button 'Mapas'
    Invoke-Button 'Mapas/Costa.txt'
    File-Command 'Invertir selección'
    File-Command 'Incluir en la descarga'
    Wait-Priorities '0=low' $finalFiles
    Invoke-Button 'Subir un nivel'
    $null = Wait-Until 'root files restored' { Named 'Apendice.txt' }
}

function Check-FilteredBatch {
    Enter-SearchText 'Buscar en el torrent' 'mapas'
    $null = Wait-Until 'three filtered files' {
        (Named 'Mapas/Costa.txt') -and (Named 'Mapas/Estuario.txt') -and
        (Named 'Mapas/Reserva.txt') -and -not (Named 'Apendice.txt')
    }
    File-Command 'Seleccionar todo'
    Open-Priority
    $null = Wait-Until 'all three search results selected' {
        (Named '3 elementos seleccionados') -and (Folder-Exclusions)
    }
    Invoke-Button 'Prioridad de descarga'
    File-Command 'Quitar selección'
    $null = Wait-Until 'empty search selection has no priority target' {
        $priority = Named 'Prioridad de descarga'
        $priority -and -not $priority.Current.IsEnabled
    }
    # Invert the middle result so the two selected files are discontiguous,
    # with the last result still excluded from the download.
    Invoke-Button 'Mapas/Estuario.txt'
    Invoke-Button 'Selección de archivos'
    $null = Wait-Until 'one or more selected files' {
        $clear = Named 'Quitar selección'
        $clear -and $clear.Current.IsEnabled
    }
    Invoke-Button 'Invertir selección'
    Open-Priority
    $null = Wait-Until 'one included file among the two selected' {
        (Named '2 elementos seleccionados') -and (Named '1 de 2 archivos incluidos. Los omitidos también guardan la prioridad.')
    }
    if ($Capture) { Save-InspectorCapture 'priorities.png' }
    Invoke-Button 'Alta'
    Wait-Priorities '0=low,2=high,4=high'
    Choose-Level 'Normal'
    Wait-Priorities '0=low'
    Check-WantedFiles
}

function Check-CompactView {
    $frame = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Window closed' }
    $width = 680 + ($frame.Right - $frame.Left) - $client.Right
    $height = 470 + ($frame.Bottom - $frame.Top) - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 64, 48, $width, $height, $true)) { throw 'Could not resize the private window' }
    $null = Wait-Until 'priority control inside the compact file table' {
        # AccessKit can briefly expose the old desktop layout during a resize.
        if (Named 'Nueva categoría') { return $false }
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return $false }
        $control = Named 'Prioridad de descarga'
        if (-not $control) { return $false }
        $box = $control.Current.BoundingRectangle
        $control.Current.IsEnabled -and -not $box.IsEmpty -and $box.Height -ge 28 -and
            $box.Right -le $origin.X + 681 -and $box.Left -ge $origin.X -and $box.Bottom -le $origin.Y + 471
    }
}

$result = 1
try {
    Start-Atlas
    Wait-Priorities ''
    Invoke-Button 'Apendice.txt'
    Choose-Level 'Alta'
    Wait-Priorities '0=high'
    Choose-Level 'Baja'
    Wait-Priorities '0=low'
    Check-FilteredBatch
    Invoke-Button 'Mapas'
    $null = Wait-Until 'Mapas contents' { Named 'Mapas/Costa.txt' }
    Open-Priority
    $null = Wait-Until 'folder exclusion count' { Folder-Exclusions }
    Invoke-Button 'Alta'
    Wait-Priorities '0=low,2=high,3=high,4=high' $finalFiles
    Invoke-Button 'Mapas/Estuario.txt'
    Open-Priority
    Check-SelectedLevel 'Alta'
    Invoke-Button 'Normal'
    Wait-Priorities '0=low,2=high,4=high' $finalFiles
    Close-Atlas

    Start-Atlas
    Wait-Priorities '0=low,2=high,4=high' $finalFiles
    Invoke-Button 'Mapas'
    $null = Wait-Until 'restored folder' { Named 'Mapas/Reserva.txt' }
    Open-Priority
    $null = Wait-Until 'mixed priorities after restart' { Named 'Los archivos tienen prioridades distintas.' }
    $null = Wait-Until 'restored exclusions' { Folder-Exclusions }
    Check-SelectedLevel ''
    # Close the menu by activating its owning button, then resume the selected torrent.
    Invoke-Button 'Prioridad de descarga'
    $null = Wait-Until 'closed priority menu' { -not (Named 'Los archivos tienen prioridades distintas.') }
    Check-CompactView
    [IO.File]::WriteAllText((Join-Path $Work 'resume'), '')
    Invoke-Button 'Reanudar'
    $null = Wait-Until 'verified downloaded bytes' { Test-Path -LiteralPath (Join-Path $Work 'downloaded') } 35
    Invoke-Button 'Cerrar detalle'
    Invoke-Button 'Completadas'
    $null = Wait-Until 'torrent in completed filter' { Named 'Atlas de costa' }
    Close-Atlas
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
