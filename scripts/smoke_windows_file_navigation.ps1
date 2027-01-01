# Native UI Automation worker for smoke_windows_file_navigation.py.
param([string]$Application, [string]$Work, [int]$Width, [int]$Height, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
Add-Type -AssemblyName System.Windows.Forms
$app = $null
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$labels = $case.labels
$column = $labels.sort -f $labels.filename
if ($case.sort) { . (Join-Path $PSScriptRoot 'smoke_windows_transfer_view.ps1') }

# A private desktop has no physical pointer over this window. Dispatch one
# movement and its action together so a native mouse-leave notification cannot
# separate individual PowerShell calls. Never repeat a failed click.
if ($case.active -or $case.sort) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class FileTablePointer {
    [DllImport("user32.dll", SetLastError = true)]
    static extern bool PostMessage(IntPtr window, int message, IntPtr parameter, IntPtr point);
    static void Post(IntPtr window, int message, int parameter, int point) {
        if (!PostMessage(window, message, (IntPtr)parameter, (IntPtr)point)) throw new Win32Exception();
    }
    public static void Send(IntPtr window, int client, int wheelScreen) {
        Post(window, 0x200, 0, client + 1);
        Post(window, 0x200, 0, client);
        if (wheelScreen != 0) {
            Post(window, 0x20A, -720 << 16, wheelScreen);
        } else {
            Post(window, 0x201, 1, client);
            Post(window, 0x202, 0, client);
        }
    }
}
'@
}

function Set-ClientSize([int]$targetWidth = $Width, [int]$targetHeight = $Height) {
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Missing library bounds' }
    $w = $targetWidth + $outer.Right - $outer.Left - $client.Right
    $h = $targetHeight + $outer.Bottom - $outer.Top - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 10, 10, $w, $h, $true)) { throw 'Resize failed' }
    $null = Wait-Until "$targetWidth x $targetHeight client" {
        [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -and
            $client.Right -eq $targetWidth -and $client.Bottom -eq $targetHeight
    }
}

function Save-FileFrame([string]$stage) {
    if (-not $Capture) { return }
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $Work "files-$stage.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Assert-FileVisible([int]$index, [string]$stage) {
    $name = 'Mapa {0:D2}.txt' -f $index
    $row = (Named $name -Actionable).Current.BoundingRectangle
    $header = (Named $column -Actionable).Current.BoundingRectangle
    $status = (Named $labels.profile).Current.BoundingRectangle
    if (-not $row -or -not $header -or -not $status -or $row.Height -lt 31 -or
        $row.Top -lt $header.Bottom -or $row.Bottom -gt $status.Top) {
        throw "$stage clipped $name at $row, column header $header and status $status"
    }
    # UI Automation keeps reporting the whole row when its parent clips the
    # pixels. Inspect actual filename strokes on both sides of the centre.
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'No client origin' }
    $x = [int]($row.Left - $origin.X + 29)
    $y = [int]($row.Top - $origin.Y + $row.Height / 2)
    $frame = Get-WindowBitmap
    try {
        $background = $frame.GetPixel($x + 90, $y)
        $text = [Drawing.Rectangle]::new($x, $y - 10, 80, 20)
        $baseline = Get-TextBaseline $frame $text $background
        if ($baseline -lt $y + 1 -or $baseline -gt $y + 7) { throw "$name baseline outside $text in $stage" }
        foreach ($offset in -2, 2) {
            $ink = 0
            for ($i = 0; $i -lt 80; $i++) {
                $pixel = $frame.GetPixel($x + $i, $y + $offset)
                if ([Math]::Abs([int]$pixel.G - $background.G) -ge 48) { $ink++ }
            }
            if ($ink -lt 5) { throw "$stage clipped the text of $name at line $offset" }
        }
    } finally { $frame.Dispose() }
}

function Assert-FileFocus([int]$index, [int]$count, [string]$stage) {
    $name = 'Mapa {0:D2}.txt' -f $index
    # Read a fresh UIA element after each scroll. A row leaving the rendered
    # range is removed from AccessKit and its original handle becomes invalid.
    $null = Wait-Until "$stage to focus a fully visible $name" {
        $row = Named $name -Actionable
        if (-not $row -or -not $row.Current.HasKeyboardFocus) { return $false }
        $bounds = $row.Current.BoundingRectangle
        $header = (Named $column).Current.BoundingRectangle
        $status = (Named $labels.profile).Current.BoundingRectangle
        $bounds.Height -gt 0 -and $bounds.Top -ge $header.Bottom -and $bounds.Bottom -le $status.Top
    } 7
    $expected = if ($count -eq 1) { $labels.single } else { $labels.group -f $count }
    $null = Wait-Until "$stage to announce '$expected'" {
        (Get-UiDescription $windowHandle $labels.selection -Focusable) -ceq $expected
    } 5
    Save-FileFrame $stage
    if ($case.active) { Assert-FileVisible $index $stage }
}

function Move-FileFocus([string]$stage, [Windows.Forms.Keys]$virtualKey, [int]$target,
                        [Windows.Forms.Keys]$modifier = 'None', [int]$count = 1) {
    try {
        Invoke-Modified $modifier -Activate {
            [TrackerText]::Press($windowHandle, $virtualKey)
            Assert-FileFocus $target $count $stage
        }
    } catch {
        if ($app.HasExited) { throw "RustTorrent exited during $stage while moving focus to row $target" }
        throw
    }
}

function Click-Item([string]$name, [switch]$FileName) {
    $item = Wait-Until $name { Named $name -Actionable }
    $rect = $item.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if ($rect.IsEmpty -or -not $item.Current.IsEnabled -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw "Not clickable $name" }
    $offset = if ($FileName) { 64 } else { $rect.Width / 2 }
    $x = [int]($rect.Left + $offset - $origin.X)
    $y = [int]($rect.Top + $rect.Height / 2 - $origin.Y)
    if ($x -le 0 -or $x -ge $client.Right -or $y -le 0 -or $y -ge $client.Bottom) { throw "Outside window $name" }
    $point = ($y -shl 16) -bor $x
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    [FileTablePointer]::Send($windowHandle, $point, 0)
    Start-Sleep -Milliseconds 280
}

function Scroll-FileTable([double]$expectedTop) {
    $rect = (Named 'Mapa 01.txt' -Actionable).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing window' }
    $x = [int]($rect.Left + $rect.Width / 2)
    $y = [int]($rect.Top + $rect.Height / 2)
    $client = (($y - $origin.Y) -shl 16) -bor ($x - $origin.X)
    $screen = ($y -shl 16) -bor ($x -band 65535)
    # Keep the pointer over the file table until the last row scrolls into
    # view. Wheel messages take screen coordinates. Motion uses client ones.
    foreach ($step in 1..18) {
        [FileTablePointer]::Send($windowHandle, $client, $screen)
        Start-Sleep -Milliseconds 105
        $last = Named 'Mapa 41.txt' -Actionable
        if ($last -and [Math]::Abs($last.Current.BoundingRectangle.Top - $expectedTop) -le 1) { break }
    }
    Start-Sleep -Milliseconds 700
    $settled = (Named 'Mapa 41.txt' -Actionable).Current.BoundingRectangle
    if (-not $settled -or [Math]::Abs($settled.Top - $expectedTop) -gt 1) {
        throw "Wheel stopped at $settled instead of the End key position $expectedTop"
    }
}

function Click-File([int]$index) {
    $name = 'Mapa {0:D2}.txt' -f $index
    Click-Item $name -FileName
    Assert-FileFocus $index 1 "click-$index"
    if (-not (Get-UiDescription $windowHandle $name -Focusable).StartsWith($labels.selected)) {
        throw "The native click did not select $name"
    }
}

function Check-TrackerAction {
    $notice = (Named $labels.add -Actionable).Current.BoundingRectangle
    $files = (Named $labels.files -Actionable).Current.BoundingRectangle
    $description = Get-UiDescription $windowHandle $labels.add -Focusable
    if (-not $files -or $notice.Left -le $files.Right -or [Math]::Abs($notice.Height - 32) -gt 1 -or
        [Math]::Abs($files.Top + $files.Height / 2 - $notice.Top - $notice.Height / 2) -gt 1 -or
        -not $description.Contains($labels.title) -or -not $description.Contains($labels.help)) {
        throw "Unexpected tracker action $notice next to $files with description '$description'"
    }
    Click-Item $labels.add
    $null = Wait-Until 'single click opens tracker editor' {
        (Named $labels.addresses).Current.IsEnabled -and (Named $labels.cancel -Actionable).Current.IsEnabled
    }
    Save-FileFrame 'tracker-editor'
    Click-Item $labels.cancel
    $null = Wait-Until 'return to the same inspector' {
        -not (Named $labels.addresses) -and (Named $labels.add -Actionable).Current.IsEnabled
    }
    Assert-FileVisible 2 'after closing tracker editor'
}

function Measure-CellInk($frame, $origin, $header, $row) {
    # UIA supplies geometry only. Compare vertical strips of painted ink,
    # normalised for the different foreground colours of Name and Status.
    $left = [int]($header.Left - $origin.X + 4)
    $top = [int]($row.Top + $row.Height / 2 - $origin.Y - 10)
    $background = $frame.GetPixel($left, $top).G
    $ink = [double[]]::new(160)
    $edge = 0
    $peak = 0
    for ($x = 0; $x -lt $ink.Length -and $x -lt $header.Width - 8; $x++) {
        for ($y = $top; $y -lt $top + 20; $y++) {
            $contrast = [Math]::Abs([int]$frame.GetPixel($left + $x, $y).G - $background)
            $ink[$x] += $contrast
            if ($contrast -gt $peak) { $peak = $contrast }
            if ($contrast -ge 48) { $edge = $x }
        }
    }
    if ($peak -lt 64 -or $edge -lt 25) { throw "No readable ink in column $header at row $row" }
    for ($x = 0; $x -lt $ink.Length; $x++) { $ink[$x] /= $peak }
    [pscustomobject]@{ Ink = $ink; Edge = $edge }
}

function Read-Status([int]$targetWidth, [int]$targetHeight = $Height) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing window' }
    $row = Wait-Until "library rendered at $targetWidth x $targetHeight" {
        $r = (Transfer-Row 'Mapas de prueba').Current.BoundingRectangle
        $bar = (Named $labels.profile).Current.BoundingRectangle
        if ($r -and $bar -and [Math]::Abs($r.Right - $origin.X - $targetWidth) -lt 40 -and
            [Math]::Abs($bar.Bottom - $origin.Y - $targetHeight) -lt 20) { $r }
    }
    $reference = (Transfer-Row $labels.waiting).Current.BoundingRectangle
    $name = (Named $labels.filename -Actionable).Current.BoundingRectangle
    $status = (Named $labels.status -Actionable).Current.BoundingRectangle
    $minimum = if ($targetWidth -eq 1120) { 160 } else { 120 }
    if (-not $reference -or $reference.Top -eq $row.Top -or $name.Width -lt $minimum -or
        -not $status -or $name.Right -gt $status.Left + 1) {
        throw "Invalid columns at $targetWidth x $targetHeight. Name $($name.Width) px (minimum $minimum), Status $($status.Width) px, reference row $reference"
    }
    # The compositor can still be stretching the old bitmap when AccessKit
    # first publishes the resized rows. Let that frame reach PrintWindow.
    if ($targetWidth -ne $Width) { Start-Sleep -Milliseconds 350 }
    $frame = Get-WindowBitmap
    try {
        if ($frame.Width -ne $targetWidth -or $frame.Height -ne $targetHeight) {
            throw "Expected $targetWidth x $targetHeight, got $($frame.Width) x $($frame.Height)"
        }
        if ($Capture) {
            $size = if ($targetHeight -eq $Height) { "$targetWidth" } else { "${targetWidth}x$targetHeight" }
            $frame.Save((Join-Path $Work "files-status-$size.png"), [Drawing.Imaging.ImageFormat]::Png)
        }
        [pscustomobject]@{
            NameWidth = $name.Width
            Name = Measure-CellInk $frame $origin $name $reference
            Waiting = Measure-CellInk $frame $origin $status $row
            Paused = Measure-CellInk $frame $origin $status $reference
        }
    } finally { $frame.Dispose() }
}

function Assert-SameInk($reference, $actual, [string]$description) {
    # UIA rounds the cell origin independently of the painted glyphs.
    $difference = 100.
    foreach ($shift in -1, 0, 1) {
        $errorSum = $total = 0.
        for ($x = 1; $x -lt $reference.Ink.Length - 1; $x++) {
            $errorSum += [Math]::Abs($reference.Ink[$x] - $actual.Ink[$x + $shift])
            $total += $reference.Ink[$x]
        }
        $difference = [Math]::Min($difference, [Math]::Round(100 * $errorSum / $total, 1))
    }
    if ([Math]::Abs($reference.Edge - $actual.Edge) -gt 2 -or $difference -gt 12) {
        throw "$description differs from full text, ink ends at $($actual.Edge) vs $($reference.Edge) px ($difference % difference)"
    }
}

function Check-Status {
    $compact = Read-Status $Width
    Set-ClientSize 1120
    $wide = Read-Status 1120
    Set-ClientSize 1120 720
    $standard = Read-Status 1120 720
    # Ink starts measuring four pixels into the cell. Edge is the zero-based
    # last stroke. Keep the full eight-pixel inset on its right.
    $needed = 4 + $wide.Name.Edge + 1 + 8
    if ($compact.NameWidth -lt $needed -or $wide.NameWidth -lt $needed -or $standard.NameWidth -lt $needed) {
        throw "Full reference needs $needed px. Name widths at 680x470, 1120x470 and 1120x720 were $($compact.NameWidth), $($wide.NameWidth) and $($standard.NameWidth) px"
    }
    Assert-SameInk $wide.Name $compact.Name 'Reference text across widths'
    Assert-SameInk $wide.Name $compact.Waiting "680 px '$($labels.waiting)'"
    Assert-SameInk $wide.Name $wide.Waiting "1120 px '$($labels.waiting)'"
    Assert-SameInk $wide.Waiting $compact.Waiting 'Waiting status across widths'
    Assert-SameInk $wide.Paused $compact.Paused 'Paused status across widths'
    Assert-SameInk $wide.Name $standard.Name 'Reference text across heights'
    Assert-SameInk $standard.Name $standard.Waiting "1120x720 '$($labels.waiting)'"
    Assert-SameInk $wide.Waiting $standard.Waiting 'Waiting status across heights'
    Assert-SameInk $wide.Paused $standard.Paused 'Paused status across heights'
}

function Measure-PeerGlyph($frame, [int]$x, [int]$y, [int]$span) {
    # The right-aligned counter and the sort chevron are painted, not UIA
    # elements. Measure the widest stroke on each side of the vertical centre.
    $background = $frame.GetPixel($x, $y - 9).G
    $height = $above = $below = 0
    for ($dy = -8; $dy -lt 8; $dy++) {
        $first = $span
        $last = -1
        for ($dx = 0; $dx -lt $span; $dx++) {
            if ([Math]::Abs([int]$frame.GetPixel($x + $dx, $y + $dy).G - $background) -ge 42) {
                $first = [Math]::Min($first, $dx)
                $last = $dx
            }
        }
        if ($last -lt $first) { continue }
        $height++
        if ($dy -lt 0) { $above = [Math]::Max($above, $last - $first + 1) }
        else { $below = [Math]::Max($below, $last - $first + 1) }
    }
    [pscustomobject]@{ Height = $height; Width = [Math]::Max($above, $below); Above = $above; Below = $below }
}

function Read-TransferOrder($head, [string]$stage, $peerFrame, $origin) {
    $tabs = (Named $labels.files -Actionable).Current.BoundingRectangle
    $rows = foreach ($name in 'Mapas de prueba', 'Litoral', 'Delta') {
        $item = Transfer-Row $name
        if (-not $item) { throw "$stage lost $name" }
        $row = $item.Current.BoundingRectangle
        $toggle = $item.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty)
        if (($toggle -eq [Windows.Automation.ToggleState]::On) -ne ($name -eq 'Mapas de prueba')) {
            throw "$stage changed the selection of $name"
        }
        if ($row.Top -lt $head.Bottom -or $row.Bottom -gt $tabs.Top -or $row.Height -lt 20) {
            throw "$stage clipped $name at $row"
        }
        if ($peerFrame) {
            $mark = Measure-PeerGlyph $peerFrame ($head.Right - $origin.X - 24) ($row.Top + $row.Height / 2 - $origin.Y) 21
            if ($name -eq 'Delta') {
                if ($mark.Height -notin 1..3 -or $mark.Width -lt 9) { throw "$stage expected a dash on $name, saw $mark" }
            } elseif ($mark.Height -lt 7 -or $mark.Width -notin 4..8) {
                throw "$stage expected zero on $name, saw $mark"
            }
        }
        [pscustomobject]@{ Name = $name; Top = $row.Top; Bottom = $row.Bottom }
    }
    $rows = $rows | Sort-Object Top
    if ($rows[0].Bottom -gt $rows[1].Top -or $rows[1].Bottom -gt $rows[2].Top) {
        throw "Overlapping library rows in $stage"
    }
    $rows.Name -join ', '
}

function Read-PeerOrder([string]$key, [string]$direction, [int]$targetWidth) {
    $stage = "sort-$key-$direction-$targetWidth"
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing library origin' }
    $null = Wait-Until "rows after $stage" {
        $bounds = (Transfer-Row 'Mapas de prueba').Current.BoundingRectangle
        $bounds -and [Math]::Abs($bounds.Right - $origin.X - $targetWidth) -lt 40
    }
    Start-Sleep -Milliseconds 250
    Save-FileFrame $stage
    $head = (Named $labels.$key -Actionable).Current.BoundingRectangle
    $frame = Get-WindowBitmap
    try {
        # With all live counts tied, an ignored click would leave the order
        # unchanged. The painted arrow must point down first, then up.
        $arrow = Measure-PeerGlyph $frame ($head.Left - $origin.X + 1) ($head.Top + $head.Height / 2 - $origin.Y) 10
        $down = $arrow.Above -gt $arrow.Below
        if ($arrow.Height -lt 3 -or $arrow.Width -lt 5 -or $arrow.Above -eq $arrow.Below -or
            $down -ne ($direction -eq 'desc')) { throw "Wrong sort arrow in $stage $arrow" }
        Read-TransferOrder $head $stage $frame $origin
    } finally { $frame.Dispose() }
}

function Check-PeerSort {
    $null = Wait-Until 'two active transfers and a paused transfer' {
        (Get-UiDescription $windowHandle 'Litoral' -Focusable) -ceq $labels.waiting -and
            (Get-UiDescription $windowHandle 'Delta' -Focusable) -ceq $labels.paused
    }
    Save-FileFrame 'sort-initial'
    $expected = 'Mapas de prueba, Litoral, Delta'
    $current = $Width
    $failures = foreach ($key in 'seeders', 'leechers') {
        foreach ($direction in 'desc', 'asc') {
            Click-Item $labels.$key
            $next = if ($current -eq 1120) { 680 } else { 1120 }
            foreach ($size in $current, $next) {
                if ($current -ne $size) {
                    if ($size -eq 680) { Set-ClientSize 680 470 } else { Set-ClientSize 1120 720 }
                    $current = $size
                }
                $actual = Read-PeerOrder $key $direction $size
                if ($actual -cne $expected) { "$key $direction at $size px [$actual]" }
            }
        }
    }
    if ($failures) { throw "Expected zeroes before dashes [$expected]. Got $($failures -join ', ')" }
    Check-TransferViewSort
}

function Check-Active {
    Invoke-Button $labels.resume
    $null = Wait-Until 'running private transfer without a tracker' {
        (Get-UiDescription $windowHandle 'Mapas de prueba' -Focusable) -ceq $labels.waiting -and
            (Named $labels.add -Actionable).Current.IsEnabled
    }
    Start-Sleep -Milliseconds 400
    if ($case.sort) { Check-PeerSort; return }
    if ($case.status) { Check-Status; return }
    Save-FileFrame 'initial'
    Assert-FileVisible 1 'initial'
    Assert-FileVisible 2 'initial'
    if ($case.transfers -eq 2) {
        $other = (Transfer-Row 'Reserva').Current.BoundingRectangle
        $tabs = (Named $labels.files -Actionable).Current.BoundingRectangle
        if (-not $other -or $other.Bottom -gt $tabs.Top) { throw 'Inspector displaced the second transfer' }
    }
    Click-File 2
    if ($case.count -eq 2) {
        Check-TrackerAction
        return
    }
    Move-FileFocus 'end' End 41
    $lastTop = (Named 'Mapa 41.txt' -Actionable).Current.BoundingRectangle.Top
    Move-FileFocus 'home' Home 1
    if (Named 'Mapa 41.txt' -Actionable) { throw 'Last file still rendered after Home' }
    Scroll-FileTable $lastTop
    Save-FileFrame 'wheel'
    Assert-FileVisible 41 'wheel'
    Click-File 41
}

function Check-Keyboard {
    $first = Wait-Until 'first file' { Named 'Mapa 01.txt' -Actionable }
    $first.SetFocus()
    Assert-FileFocus 1 1 'first'
    if (Named 'Mapa 41.txt' -Actionable) { throw 'Last file already rendered before End' }

    Move-FileFocus 'end' End 41
    if (Named 'Mapa 01.txt' -Actionable) { throw 'First file still rendered before Home' }
    Move-FileFocus 'home' Home 1
    # Shift extends selection. Ctrl moves focus without replacing the range.
    Move-FileFocus 'shift-end' End 41 ShiftKey 41
    Move-FileFocus 'ctrl-home' Home 1 ControlKey 41
    Move-FileFocus 'down' Down 2
    Move-FileFocus 'down-again' Down 3
    Move-FileFocus 'down-across-fold' Down 4
    Move-FileFocus 'last' End 41
    Move-FileFocus 'shift-home' Home 1 ShiftKey 41
    Move-FileFocus 'ctrl-end' End 41 ControlKey 41
    Move-FileFocus 'up' Up 40
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new($Application)
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    # Reuse only the private profile. Close each process normally to let the
    # application flush its own preferences and restore its own transfer IDs.
    $runs = if ($case.sort) { 'initial', 'asc', 'desc' } else { 'initial' }
    foreach ($run in $runs) {
        $app = [Diagnostics.Process]::Start($start)
        $windowHandle = Wait-Until 'isolated library' {
            $handle = [SmokeWindow]::Find($app.Id)
            if ($handle -ne [IntPtr]::Zero) { $handle }
        } 25
        if ($run -eq 'asc') { Set-ClientSize 680 470 } else { Set-ClientSize }
        Invoke-Control 'open the test transfer' { Transfer-Row 'Mapas de prueba' }
        if ($run -ne 'initial') { Check-RestoredSort $run }
        elseif ($case.active -or $case.status -or $case.sort) { Check-Active }
        else { Check-Keyboard }

        if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
            throw "Could not close the test library cleanly after $run"
        }
    }
} catch {
    $report = ($_ | Out-String) + $_.ScriptStackTrace
    try { Save-FileFrame 'failed' } catch {}
    try { $report += [Environment]::NewLine + ((Controls | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    if ($app -and $app.HasExited) { $report += " RustTorrent exited with code $($app.ExitCode)." }
    $report | Set-Content (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
