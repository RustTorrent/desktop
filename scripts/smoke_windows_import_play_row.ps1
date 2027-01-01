# Exercise the import-row action without changing the torrent's checked files.
param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$labels = Get-Content -LiteralPath (Join-Path $Work 'labels.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$search = $labels.search
$playCommand = $labels.action
$count = $labels.count -f 23,24
$path = 'Costa/Lote 24/Entrada.avi'

function Find-Lot([int]$lot) {
    if (Named $labels.clear) { Invoke-Button $labels.clear }
    Enter-SearchText $search "lote $lot"
    $null = Wait-Until "the requested duplicate in lot $lot" { Named ($labels.check -f "Costa/Lote $lot/Entrada.avi") }
}

function Assert-Unavailable([string]$label) {
    Open-RowContextMenuAtRight $label
    # Give the native event and the subsequent popup frame a chance to render.
    Start-Sleep -Milliseconds 300
    $command = Named $playCommand
    if (($command -and $command.Current.IsEnabled) -or -not (Named $count)) {
        throw "An ineligible file offered playback or changed the selection: $label"
    }
    if (Named $labels.onlyVideo) {
        [TrackerText]::Press($windowHandle, 0x1b)
        $null = Wait-Until 'dismiss the selection-only menu' { -not (Named $labels.onlyVideo) }
    }
}

function Save-Menu([string]$name) {
    $command = Wait-Until 'an enabled action bound to the exact original path' {
        $row = Named $playCommand
        if ($row -and $row.Current.IsEnabled -and (Get-UiDescription $windowHandle $playCommand) -ceq $path -and (Named $path)) { $row }
    }
    $frame = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle,[ref]$frame)) { throw 'Missing native menu window' }
    # The popup action can still work with the underlying pause checkbox
    # partly covered by the playback menu. Inspect both native targets.
    $pause = (Named $labels.paused).Current.BoundingRectangle
    $play = (Named $labels.playMenu).Current.BoundingRectangle
    foreach ($part in $pause,$play) {
        if (-not $part -or $part.IsEmpty -or $part.Left -lt $frame.Left -or $part.Right -gt $frame.Right -or
            $part.Top -lt $frame.Top -or $part.Bottom -gt $frame.Bottom) {
            throw "$name is missing an import footer control"
        }
    }
    $distance = [Math]::Max([Math]::Max($play.Left - $pause.Right, $pause.Left - $play.Right),
                            [Math]::Max($play.Top - $pause.Bottom, $pause.Top - $play.Bottom))
    if ($distance -lt 3 -or $play.Height -lt 31) {
        throw "$name footer collision. Pause $pause, playback $play"
    }
    if (-not $Capture) {return}
    $r = $command.Current.BoundingRectangle
    $caption = (Named $path).Current.BoundingRectangle
    foreach ($part in $r,$caption) {
        if ($part.IsEmpty -or $part.Left -lt $frame.Left -or $part.Right -gt $frame.Right -or $part.Top -lt $frame.Top -or $part.Bottom -gt $frame.Bottom) {
            throw 'The playback menu is clipped by the native window'
        }
    }
    if ($caption.Bottom -gt $r.Top + 1) { throw 'The file path overlaps its playback action' }
    $image = Get-WindowBitmap -IncludeCaption
    try {
        $image.Save((Join-Path $Work "$name.png"),[Drawing.Imaging.ImageFormat]::Png)
        $area = [Drawing.Rectangle]::FromLTRB(
            [Math]::Max(0, [int]([Math]::Min($r.Left,$caption.Left) - $frame.Left) - 16),
            [Math]::Max(0, [int]($caption.Top - $frame.Top) - 16),
            [Math]::Min($image.Width, [int]([Math]::Max($r.Right,$caption.Right) - $frame.Left) + 16),
            [Math]::Min($image.Height, [int]($r.Bottom - $frame.Top) + 16))
        $detail = $image.Clone($area,$image.PixelFormat)
        try { $detail.Save((Join-Path $Work "$name-detail.png"),[Drawing.Imaging.ImageFormat]::Png) }
        finally { $detail.Dispose() }
    } finally { $image.Dispose() }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"'
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'the native import' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 25
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 30, 30, 1030, 770, $true)
    Find-Lot 20
    $skipped = $labels.check -f 'Costa/Lote 20/Entrada.avi'
    Invoke-Button $skipped
    $null = Wait-Until 'one file excluded' { Named $count }
    Assert-Unavailable $skipped
    Find-Lot 21
    Invoke-Button ($labels.normal + ' · Costa/Lote 21/Entrada.avi')
    Invoke-Button $labels.highChoice
    $null = Wait-Until 'another file keeps a high priority' { Named ($labels.high + ' · Costa/Lote 21/Entrada.avi') }
    Find-Lot 24
    $checked = $labels.check -f $path
    Invoke-Button $labels.paused
    $null = Wait-Until 'paused draft' { -not (Named $labels.playMenu).Current.IsEnabled }
    Assert-Unavailable $checked
    Invoke-Button $labels.paused
    $null = Wait-Until 'active draft again' { (Named $labels.playMenu).Current.IsEnabled }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    (Named $search).SetFocus()
    $null = Wait-Until 'search has focus before navigating to its first result' { (Named $search).Current.HasKeyboardFocus }
    [TrackerText]::Press($windowHandle, 0x28)
    $null = Wait-Until 'the selected episode has keyboard focus' { (Named $checked).Current.HasKeyboardFocus }
    Invoke-Modified 16 {
        [TrackerText]::Press($windowHandle, 121)
        $null = Wait-Until 'Shift+F10 opens the direct playback action' { Named $playCommand }
    }
    $null = Wait-Until 'keyboard focus on the playback action' { (Named $playCommand).Current.HasKeyboardFocus }
    Save-Menu 'attached'
    [TrackerText]::Press($windowHandle, 0x1b)
    $null = Wait-Until 'Escape returns to the same checkbox without starting playback' {
        (Named $checked).Current.HasKeyboardFocus -and -not (Named $playCommand) -and (Named $count)
    }
    Invoke-Button $labels.detach
    $windowHandle = Wait-Until 'detached import window' {
        $handle = [SmokeWindow]::FindTitle($app.Id, ($labels.title + ' · Cuadernos de viaje · RustTorrent'))
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 30, 30, 520, 480, $true)
    $null = Wait-Until 'same checked episode in the compact import' { Named $checked }
    Open-RowContextMenuAtRight $checked
    Save-Menu 'detached'
    Invoke-Button $playCommand
    $windowHandle = $manager
    $clock = '^' + [Regex]::Escape(($labels.clock -f 'TIME')).Replace('TIME','0:(?!00)\d\d') + '$'
    $null = Wait-Until 'the player clock advances on the green episode' {
        if (-not (@((Controls) | Where-Object { (Label $_) -match $clock }).Count)) { return $false }
        $image = Get-WindowBitmap
        try {
            $pixel = $image.GetPixel([int]($image.Width * .30), [int]($image.Height * .49))
            $pixel.G -gt 135 -and $pixel.R -lt 110 -and $pixel.B -lt 110
        } finally { $image.Dispose() }
    } 35
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'RustTorrent did not close cleanly' }
} catch {
    $info = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $info += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
            if ($Capture) {
                $image = Get-WindowBitmap -IncludeCaption
                try { $image.Save((Join-Path $Work 'failure.png'),[Drawing.Imaging.ImageFormat]::Png) }
                finally { $image.Dispose() }
            }
        } catch {}
    }
    $info | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
