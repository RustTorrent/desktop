# Native metadata repair on the fixture's isolated desktop.
param([string]$Application, [string]$Work, [ValidateSet('Inspect', 'Repair', 'Picker', 'Restart', 'Locked', 'ReadOnly', 'Forget', 'Gone')][string]$Stage, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$start = [Diagnostics.ProcessStartInfo]::new()
$start.FileName = $Application
$start.WorkingDirectory = Split-Path -LiteralPath $Application
$start.UseShellExecute = $false
$start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
if ($Stage -eq 'Repair') { $start.Arguments = '"' + (Join-Path $Work 'original.torrent') + '"' }
$lock = $null
if ($Stage -in @('Locked', 'ReadOnly')) {
    $start.Arguments = '"' + (Join-Path $Work 'import.torrent') + '"'
    $sidecar = Get-Content -LiteralPath (Join-Path $Work 'sidecar.txt') -Raw -Encoding UTF8
    if ($Stage -eq 'Locked') {
        $lock = [IO.File]::Open($sidecar, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    } else {
        (Get-Item -LiteralPath $sidecar).IsReadOnly = $true
    }
}

function Select-Original([string]$filename) {
    $title = 'Localizar el archivo .torrent original'
    Invoke-Button 'Localizar .torrent…'
    $picker = Wait-Until 'native .torrent file picker' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 25
    $path = Join-Path $Work $filename
    Set-SmokePickerName $picker $path
    if ([SmokeWindow]::FindTitle($app.Id, $title) -ne $picker -or
        -not [SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]1, [IntPtr]::Zero)) { throw 'File picker closed prematurely' }
    $null = Wait-Until 'file picker closed after selecting the local torrent' { [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero }
}

$result = 1
try {
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 52, 48, 1024, 720, $true)
    if ($Stage -in @('Locked', 'ReadOnly')) {
        Invoke-Button 'Expandir Catalogo'
        Invoke-Button 'Seleccionar Catalogo/Archivo.mkv'
        Invoke-Button 'Añadir en pausa'
        Invoke-Button 'Añadir'
        $failure = if ($Stage -eq 'Locked') { 'Otro programa tiene abierto un archivo de la biblioteca. Ciérralo y vuelve a intentarlo.' }
                   else { 'No se pudo guardar la transferencia en la biblioteca. Comprueba el espacio y los permisos y vuelve a intentarlo.' }
        $null = Wait-Until 'failed save or a prematurely accepted transfer' {
            (Named 'Cerrar detalle') -or (Named $failure) -or (Named 'Detalles técnicos')
        } 20
        if (-not (Named '2 de 3 archivos seleccionados')) { throw 'RustTorrent accepted the import despite the metadata write failure' }
        $null = Wait-Until 'the import draft explains this particular write failure' { Named $failure }
        [IO.File]::WriteAllText((Join-Path $Work 'blocked'), '')
        $null = Wait-Until 'verified that nothing was committed' { Test-Path -LiteralPath (Join-Path $Work 'checked') }
        if ($lock) { $lock.Dispose(); $lock = $null }
        if ($Stage -eq 'ReadOnly') { (Get-Item -LiteralPath $sidecar).IsReadOnly = $false }
        Invoke-Button 'Añadir'
        $null = Wait-Until 'successful retry from the same import draft' { Named 'Cerrar detalle' } 30
    } else {
        $null = Wait-Until 'healthy transfer in the library' { Named 'Atlas de mareas' } 30
    }
    if ($Stage -eq 'Inspect') {
        $null = Wait-Until 'unavailable transfer or the foreign torrent in the library' {
            (Named 'Se necesita el .torrent original') -or (Named 'Planos ajenos')
        } 12
        if (Named 'Planos ajenos') { throw 'The foreign torrent appeared in the library under the damaged entry' }
        $null = Wait-Until 'local repair is available' { (Named 'Localizar .torrent…').Current.IsEnabled }
        $saved = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'profile/session/session.json') | ConvertFrom-Json
        $entry = $saved.torrents.'1'
        $name = if ($entry.display_name) { $entry.display_name } else { 'Transferencia 1' }
        $label = $name + ' · ' + $entry.info_hash.Substring(0, 12)
        $null = Wait-Until 'saved identity of the unavailable transfer' { Named $label }
        if ($Capture) {
            $image = Get-WindowBitmap
            try { $image.Save((Join-Path $Work 'library.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $image.Dispose() }
        }
        Invoke-Button 'Cartografia'
        $null = Wait-Until 'its category contains the recoverable transfer only' { (Named $label) -and -not (Named 'Atlas de mareas') }
        Invoke-Button 'Todas'
    }
    if ($Stage -eq 'Picker') {
        . (Join-Path $PSScriptRoot 'smoke_windows_file_picker.ps1')
        Select-Original 'foreign.torrent'
        $null = Wait-Until 'unrelated torrent rejected before changing the library' {
            (Named 'Este archivo .torrent pertenece a otra transferencia.') -and (Named 'Localizar .torrent…').Current.IsEnabled
        }
        Select-Original 'original.torrent'
    }
    if ($Stage -eq 'Forget') {
        Invoke-Button 'Quitar de la biblioteca…'
        $null = Wait-Until 'confirmation that downloaded files will be kept' { Named 'Los archivos descargados se conservarán.' }
        Invoke-Button 'Cancelar'
        $null = Wait-Until 'cancelling preserved the recoverable transfer' { (Named 'Localizar .torrent…').Current.IsEnabled }
        Invoke-Button 'Quitar de la biblioteca…'
        Invoke-Button 'Quitar de la biblioteca'
    }
    if ($Stage -in @('Forget', 'Gone')) {
        $null = Wait-Until 'only the independent transfer remains' {
            (Named '1 transferencia') -and (Named 'Atlas de mareas') -and -not (Named 'Se necesita el .torrent original')
        } 30
    }
    if ($Stage -in @('Repair', 'Picker', 'Restart')) {
        $null = Wait-Until 'repaired private transfer in the library' { Named 'Registro de boyas' } 30
        if ((Named 'Planos ajenos') -or (Named 'Se necesita el .torrent original')) { throw 'The repaired entry remained unavailable' }
        if (Named 'Cerrar detalle') { Invoke-Button 'Cerrar detalle' }
        Invoke-Button 'Registro de boyas'
        $null = Wait-Until 'original files in the repaired transfer inspector' { (Named 'Lecturas.csv') -and (Named 'Notas.txt') }
    }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'RustTorrent did not close normally' }
    $result = 0
} catch {
    $detail = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $detail += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $detail | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($lock) { $lock.Dispose() }
    if ($Stage -eq 'ReadOnly' -and (Test-Path -LiteralPath $sidecar)) { (Get-Item -LiteralPath $sidecar).IsReadOnly = $false }
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
