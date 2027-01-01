# Reconnect a disposable download at a new path on this worker's private desktop.
$pickerTitle = 'Localizar la carpeta de descarga'
$locateAction = 'Localizar carpeta…'
$restartAction = 'Reiniciar y usar carpeta'
$cancelAction = 'Cancelar cambio de carpeta'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class OfflineRestart {
    [DllImport("kernel32.dll", SetLastError=true)]
    public static extern bool GetExitCodeProcess(IntPtr process, out uint code);
}
'@

function Pick-ExistingFolder([string]$path) {
    Invoke-Button $locateAction
    $picker = Wait-Until 'native download folder picker' {
        $h = [SmokeWindow]::FindTitle($app.Id, $pickerTitle)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 25
    if ($path) { Set-SmokePickerName $picker $path }
    $command = if ($path) { 1 } else { 2 }
    if (-not [SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]$command, [IntPtr]::Zero)) {
        throw 'The native picker did not receive its dialog command'
    }
    $null = Wait-Until 'native download folder picker dismissed' {
        if ([SmokeWindow]::FindTitle($app.Id, $pickerTitle) -eq [IntPtr]::Zero) { return $true }
        if ($path) {
            # Some Shell versions navigate first, then accept the current folder.
            $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
            foreach ($control in $dialog.FindAll($descendants, $all)) {
                if ($control.Current.AutomationId -eq '1001' -and
                    ([string](Label $control)).EndsWith($path, [StringComparison]::OrdinalIgnoreCase)) {
                    [void][SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]1, [IntPtr]::Zero)
                    break
                }
            }
        }
        return $false
    }
}

function Save-PendingActions {
    # Limit the capture to the two controls; the private profile path is in the row above.
    $bounds = (Named $restartAction).Current.BoundingRectangle
    $bounds.Union((Named $cancelAction).Current.BoundingRectangle)
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'The window closed during capture' }
    $image = Get-WindowBitmap
    try {
        $area = [Drawing.Rectangle]::FromLTRB(
            [Math]::Max(0, [int]($bounds.Left - $origin.X - 4)), [Math]::Max(0, [int]($bounds.Top - $origin.Y - 2)),
            [Math]::Min($image.Width, [int]($bounds.Right - $origin.X + 4)), [Math]::Min($image.Height, [int]($bounds.Bottom - $origin.Y + 3)))
        $crop = $image.Clone($area, $image.PixelFormat)
        try { $crop.Save((Join-Path $Work 'offline.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $crop.Dispose() }
    } finally { $image.Dispose() }
}

function Choose-RelocatedData {
    $paths = Get-Content -LiteralPath (Join-Path $Work 'locate.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    Pick-ExistingFolder ''
    Confirm-Offline
    if (Named $restartAction) { throw 'Cancelling the picker scheduled a folder change' }
    Pick-ExistingFolder $paths.wrong
    $null = Wait-Until 'the unrelated piece was rejected by its hash' {
        (Named 'No se ha encontrado ninguna pieza completa que coincida con este torrent.') -and (Named 'Cerrar')
    }
    if (Named $restartAction) { throw 'The unrelated folder was accepted' }
    Invoke-Button 'Cerrar'
    Confirm-Offline
    [IO.File]::WriteAllText((Join-Path $Work 'rejected'), '')
    $null = Wait-Until 'old path and unrelated content checked' { Test-Path -LiteralPath (Join-Path $Work 'checked') }

    Pick-ExistingFolder $paths.choice
    $null = Wait-Until 'valid existing folder scheduled' { (Named $restartAction) -and (Named $cancelAction) }
    Invoke-Button 'Trackers'
    $null = Wait-Until 'pending recovery actions on the tracker tab' { (Named $restartAction) -and (Named $cancelAction) }
    Invoke-Button $cancelAction
    $null = Wait-Until 'the pending changed folder was cleared' { (Named $locateAction) -and -not (Named $restartAction) }
    Confirm-Offline
    Pick-ExistingFolder $paths.choice
    $null = Wait-Until 'the selected folder is ready to apply at restart' { (Named $restartAction).Current.IsEnabled }
    if ($Capture) { Save-PendingActions }
    [IO.File]::WriteAllText((Join-Path $Work 'scheduled'), '')
    $null = Wait-Until 'candidate and original path still intact before restart' { Test-Path -LiteralPath (Join-Path $Work 'ready') }
    Invoke-Button $restartAction
    if (-not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'The expected restart failed' }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $script:windowHandle = [SmokeWindow]::FindTitle(0, 'RustTorrent')
        if ($windowHandle -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 120
    } while ($timer.Elapsed.TotalSeconds -lt 35)
    if ($windowHandle -eq [IntPtr]::Zero) { throw 'RustTorrent did not reopen on the private desktop' }
    $owner = 0
    [void][SmokeWindow]::GetWindowThreadProcessId($windowHandle, [ref]$owner)
    $restarted = [Diagnostics.Process]::GetProcessById($owner)
    if ($restarted.MainModule.FileName -ine $Application) { throw 'Unexpected owner of the restarted window' }
    $script:app = $restarted
    $script:restartHandle = $app.Handle
    $null = Wait-Until 'independent transfer restored in the restarted library' { Named 'Cuaderno del puerto.txt' } 30
    if (Named 'Cerrar detalle') { Invoke-Button 'Cerrar detalle' }
    Invoke-Button 'Atlas de costa' 35
}
