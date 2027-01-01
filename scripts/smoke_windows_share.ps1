# Windows worker for smoke_windows_share.py. All URLs and libraries are local fixtures.
param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_file_picker.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$exports = Join-Path $Work 'exports'
$pickerTitle = 'Guardar archivo .torrent'
$save = 'Guardar .torrent…'
$copy = 'Copiar enlace magnet'
$consent = 'Incluir direcciones de trackers'
$app = $null
$windowHandle = [IntPtr]::Zero
$phase = 'Open the source library'
function Phase([string]$name) {
    $script:phase = $name
    [IO.File]::WriteAllText((Join-Path $Work 'phase'), $name)
}

function Start-Client([string]$profile, [string]$file) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work $profile
    if ($file) { $start.Arguments = '"' + (Join-Path $exports $file) + '"' }
    [Diagnostics.Process]::Start($start)
}

function Open-Library([string]$profile) {
    $script:app = Start-Client $profile
    $script:windowHandle = Wait-Until 'private native library' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 48, 40, 1024, 720, $true)
    $null = Wait-Until 'ready library toolbar' { Named 'Abrir torrent' }
}

function Close-Library {
    [void][SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'Library did not close normally' }
    $app.Dispose()
    $script:app = $null
}

function Share($torrent, [switch]$Shortcut) {
    Invoke-Control 'select the correct managed transfer' { Transfer-Row $torrent.title }
    $row = Wait-Until 'correct managed transfer' { Transfer-Row $torrent.title }
    $row.SetFocus()
    $null = Wait-Until 'keyboard focus on the source transfer' { (Transfer-Row $torrent.title).Current.HasKeyboardFocus }
    if (-not $Shortcut) {
        Invoke-Button 'Compartir transferencia…'
    } else {
        $null = Wait-Until 'Ctrl+Shift+S on the selected transfer' {
            if (Named $save) { return $true }
            (Transfer-Row $torrent.title).SetFocus()
            Invoke-Modified 17 {
                $key = 0x53
                $bits = ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16) -bor 1
                [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)
                Start-Sleep -Milliseconds 100
                [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000))
                Start-Sleep -Milliseconds 200
            } -WithShift
            return (Named $save)
        }
    }
    $null = Wait-Until 'sharing dialog for the expected content hash' {
        (Named $save) -and (Named $copy) -and (Named $consent) -and
            ((Controls) | Where-Object { ([string](Label $_)).Contains($torrent.hash) } | Select-Object -First 1)
    }
}

function Assert-Disclosure([bool]$checked, [bool]$actions) {
    $null = Wait-Until 'explicit tracker choice and matching actions' {
        $box = Named $consent
        $toggle = [Windows.Automation.TogglePattern]::ToggleStateProperty
        $on = [Windows.Automation.ToggleState]::On
        $box -and (($box.GetCurrentPropertyValue($toggle) -eq $on) -eq $checked) -and
            (Named $save).Current.IsEnabled -eq $actions -and (Named $copy).Current.IsEnabled -eq $actions
    }
    foreach ($node in (Controls)) {
        $value = $node.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
        foreach ($field in $node.Current.Name, $node.Current.HelpText, $node.Current.ItemStatus, $value) {
            if ($field -is [string] -and $field -match 'fixture-(private|public|web|old)|4814[2-7]|[?]key=') {
                throw 'A tracker address or credential was exposed by the sharing dialog'
            }
        }
    }
}

function Save-Export([string]$filename, [switch]$Cancel, [switch]$Protected) {
    $path = if ($Protected) { Join-Path (Join-Path $Work 'source/session') $filename }
            else { Join-Path $exports $filename }
    Invoke-Button $save
    $picker = Wait-Until 'native Save As dialog' {
        $h = [SmokeWindow]::FindTitle($app.Id, $pickerTitle)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 25
    Set-SmokePickerName $picker $path
    $command = if ($cancel) { 2 } else { 1 }
    [void][SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]$command, [IntPtr]::Zero)
    $null = Wait-Until 'file picker closed' { [SmokeWindow]::FindTitle($app.Id, $pickerTitle) -eq [IntPtr]::Zero }
    if ($cancel) {
        $null = Wait-Until 'cancel returns to sharing' { (Named $save).Current.IsEnabled }
        if (Test-Path -LiteralPath $path) { throw 'Cancelled export created a file' }
    } elseif ($Protected) {
        $null = Wait-Until 'private session folder is blocked and the picker can be retried' {
            (Named $save).Current.IsEnabled -and ((Controls) | Where-Object {
                ([string](Label $_)).Contains('Elige una carpeta fuera de los datos de la biblioteca.')
            } | Select-Object -First 1)
        }
        if (Test-Path -LiteralPath $path) { throw 'An export wrote into the managed session' }
    } else {
        $null = Wait-Until 'export was saved and acknowledged' {
            (Test-Path -LiteralPath $path -PathType Leaf) -and (Named 'Archivo .torrent guardado')
        }
    }
}

function Close-Share {
    Invoke-Button 'Cerrar'
    $null = Wait-Until 'returned to the library' { -not (Named $copy) }
}

function Check-DetachedShare($torrent) {
    $manager = $windowHandle
    $title = 'Compartir transferencia · ' + $torrent.title + ' · RustTorrent'
    Invoke-Button 'Separar diálogo en una ventana'
    $child = Wait-Until 'separate sharing window' {
        $h = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    Invoke-Button 'En pausa'
    $null = Wait-Until 'library still responds behind the detached window' { Transfer-Row $torrent.title }
    $script:windowHandle = $child
    Assert-Disclosure $false $true
    [void][SmokeWindow]::PostMessage($child, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    $null = Wait-Until 'native close button dismissed the detached window' {
        [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero
    }
    $script:windowHandle = $manager
}

function Save-Dialog {
    $bounds = (Named 'Compartir transferencia').Current.BoundingRectangle
    foreach ($node in @((Named 'Cerrar diálogo'), (Named 'Cerrar'), (Named $save), (Named $copy))) {
        if ($node) { $bounds.Union($node.Current.BoundingRectangle) }
    }
    $margin = [Math]::Round((Named $save).Current.BoundingRectangle.Height * 0.52)
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client coordinates' }
    $rect = [Drawing.Rectangle]::FromLTRB(
        [int]$bounds.Left - $origin.X - $margin, [int]$bounds.Top - $origin.Y - $margin,
        [int]$bounds.Right - $origin.X + $margin, [int]$bounds.Bottom - $origin.Y + $margin)
    $image = Get-WindowBitmap
    try {
        $crop = $image.Clone($rect, $image.PixelFormat)
        try { $crop.Save((Join-Path $Work 'sharing.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $crop.Dispose() }
    } finally { $image.Dispose() }
}

function Reimport([string]$profile, [string]$file, $torrent) {
    $handoff = Start-Client $profile $file
    try {
        if (-not $handoff.WaitForExit(12000) -or $handoff.ExitCode -ne 0) { throw 'Shell handoff failed' }
    } finally { $handoff.Dispose() }
    $null = Wait-Until 'display the exported file list for review' { Named ('Seleccionar ' + $torrent.title) } 25
    Invoke-Button 'Añadir'
    $null = Wait-Until 'the transfer is present in the new library' { Transfer-Row $torrent.title }
}

$result = 1
try {
    Open-Library 'source'
    Phase 'Select public transfer and open sharing'
    Share $case.public
    Assert-Disclosure $false $true
    if ($Capture) { Save-Dialog }
    Phase 'Cancel one public export and save a trackerless .torrent'
    Save-Export 'cancelled.torrent' -Cancel
    Save-Export 'share-test.torrent' -Protected
    Save-Export 'public.torrent'
    Invoke-Button $consent
    Assert-Disclosure $true $true
    Phase 'Save the public torrent with its current trackers'
    Save-Export 'tracked.torrent'
    Close-Share
    Share $case.public -Shortcut
    Check-DetachedShare $case.public
    Phase 'Private sharing requires an explicit tracker choice'
    Share $case.private
    Assert-Disclosure $false $false
    Invoke-Button $consent
    Assert-Disclosure $true $true
    Save-Export 'private.torrent'
    Close-Share
    Close-Library
    [IO.File]::WriteAllText((Join-Path $Work 'exported'), '')
    $null = Wait-Until 'validate exported bytes and private fields' { Test-Path -LiteralPath (Join-Path $Work 'validated') }
    Phase 'Import the saved files in clean libraries'
    Open-Library 'clean'
    Reimport 'clean' 'public.torrent' $case.public
    Reimport 'clean' 'private.torrent' $case.private
    Close-Library
    Open-Library 'with-trackers'
    Reimport 'with-trackers' 'tracked.torrent' $case.public
    Close-Library
    $result = 0
} catch {
    $details = $phase + [Environment]::NewLine + ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
