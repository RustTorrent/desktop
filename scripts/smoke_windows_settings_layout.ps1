# Measure and photograph the actual detached editor on an isolated Windows desktop.
param([string]$Application, [string]$Work, [string]$Language, [string]$Theme, [switch]$DisposableClipboard,
      [switch]$ConnectionOnly, [switch]$Quick, [switch]$Alignment)
$ErrorActionPreference = 'Stop'
$layoutName = 'startup'
function Write-SettingsStep([string]$description) {
    $line = [DateTime]::UtcNow.ToString('o') + [char]9 + "$layoutName / $description" + [Environment]::NewLine
    [IO.File]::AppendAllText((Join-Path $Work 'progress.log'), $line)
}
Write-SettingsStep 'Load Windows UI Automation'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$labels = Get-Content -LiteralPath (Join-Path $Work 'labels.json') -Raw -Encoding UTF8 | ConvertFrom-Json

# UI Automation exposes the entire clickable row. Read the painted caption and
# trailing switch or external-link icon from that same row in the native frame.
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
public static class SettingsInk {
    static bool Visible(Color pixel, Color background) {
        return Math.Abs(pixel.R - background.R) >= 48 || Math.Abs(pixel.G - background.G) >= 48 ||
               Math.Abs(pixel.B - background.B) >= 48;
    }

    public static int[][] Columns(Bitmap image, int left, int right, int top, int bottom) {
        Color background = image.GetPixel((left + right) / 2, top);
        int[] low = new int[right - left], high = new int[right - left];
        for (int x = left; x < right; x++) {
            int i = x - left;
            low[i] = bottom;
            for (int y = top; y < bottom; y++) {
                Color p = image.GetPixel(x, y);
                if (!Visible(p, background)) continue;
                low[i] = Math.Min(low[i], y);
                high[i] = y + 1;
            }
        }
        return new int[][] {low, high};
    }

    public static Rectangle[] TextLines(Bitmap image, int left, int right, int top, int bottom, Color background) {
        var lines = new List<Rectangle>();
        int start = -1, lastInk = -1;
        for (int y = top; y < bottom; y++) {
            int pixels = 0;
            for (int x = left; x < right && pixels < 2; x++)
                if (Visible(image.GetPixel(x, y), background)) pixels++;
            if (pixels < 2) continue;
            // A one-pixel break can belong to an accent or a dotted letter.
            if (start < 0 || y - lastInk > 2) {
                if (start >= 0) lines.Add(Rectangle.FromLTRB(left, start, right, lastInk + 1));
                start = y;
            }
            lastInk = y;
        }
        if (start >= 0) lines.Add(Rectangle.FromLTRB(left, start, right, lastInk + 1));
        return lines.ToArray();
    }

    // The gutter between a definition and its value is wider than a word space.
    public static Rectangle[] TextRuns(Bitmap image, Rectangle line, Color background) {
        var runs = new List<Rectangle>();
        int first = -1, last = -1;
        for (int x = line.Left; x < line.Right; x++) {
            bool ink = false;
            for (int y = line.Top; y < line.Bottom && !ink; y++)
                ink = Visible(image.GetPixel(x, y), background);
            if (!ink) continue;
            if (first < 0 || x - last > 8) {
                if (first >= 0) runs.Add(Rectangle.FromLTRB(first, line.Top, last + 1, line.Bottom));
                first = x;
            }
            last = x;
        }
        if (first >= 0) runs.Add(Rectangle.FromLTRB(first, line.Top, last + 1, line.Bottom));
        return runs.ToArray();
    }

    public static bool Matches(Bitmap a, Bitmap b, int left, int right, int top, int bottom) {
        for (int y = top; y < bottom; y++)
            for (int x = left; x < right; x++)
                if (a.GetPixel(x, y).ToArgb() != b.GetPixel(x, y).ToArgb()) return false;
        return true;
    }

    public static bool Solid(Bitmap image, int left, int right, int top, int bottom, int color) {
        if (left < 0 || top < 0 || right > image.Width || bottom > image.Height ||
            left >= right || top >= bottom) return false;
        for (int y = top; y < bottom; y++)
            for (int x = left; x < right; x++)
                if (image.GetPixel(x, y).ToArgb() != color) return false;
        return true;
    }
}
'@

function Test-RowGutters($image, $row, [int]$page) {
    # Check all eight pixels on both sides. Different fill colours alone
    # cannot tell whether a highlight touches the sidebar or the scroll track.
    return [SettingsInk]::Solid($image, $row.left - 8, $row.left, $row.top, $row.bottom, $page) -and
           [SettingsInk]::Solid($image, $row.right, $row.right + 8, $row.top, $row.bottom, $page)
}

function Measure-RowInk($image, $row, [switch]$WithTextGap) {
    # Leave the rounded focus outline out of the ink profile.
    $left = [int]$row.left + 4
    $right = [int]$row.right - 4
    $top = [int]$row.top + 2
    $bottom = [int]$row.bottom - 2
    $low, $high = [SettingsInk]::Columns($image, $left, $right, $top, $bottom)
    # Starting with the rightmost mark, a column gap separates the glyph from the caption.
    $ink = @(for ($i = 0; $i -lt $high.Length; $i++) { if ($high[$i]) { $i } })
    $split = $ink.Count - 1
    while ($split -gt 0 -and ($ink[$split] - $ink[$split - 1]) -le 4) { $split-- }
    if ($split -eq 0 -or $ink.Count -lt 2) { return @{} }
    $parts = @{}
    foreach ($key in 'caption', 'mark') {
        $start, $end = if ($key -eq 'caption') { 0, ($split - 1) } else { $split, ($ink.Count - 1) }
        $upper = $bottom
        $lower = $top
        for ($j = $start; $j -le $end; $j++) {
            $upper = [Math]::Min($upper, $low[$ink[$j]])
            $lower = [Math]::Max($lower, $high[$ink[$j]])
        }
        $parts[$key] = @{left=$left + $ink[$start]; right=$left + $ink[$end] + 1; top=$upper; bottom=$lower}
    }
    if ($WithTextGap) {
        $caption = $parts.caption
        $bg = $image.GetPixel([int][Math]::Floor(($left + $right) / 2), $top)
        $caption.lines = @([SettingsInk]::TextLines($image, $caption.left, $caption.right, $caption.top, $caption.bottom, $bg) |
            ForEach-Object { @{top=$_.Top; bottom=$_.Bottom} })
        $caption.lineGap = if ($caption.lines.Count -ge 2) { $caption.lines[1].top - $caption.lines[0].bottom } else { 0 }
    }
    return $parts
}

function Measure-ScheduleHeaderInk($image, $row) {
    # Measure the 20 px track beside the title first. Scan the full width
    # below it so a note accidentally extending into its column is detected.
    $heading = $row.Clone()
    $heading.bottom = [Math]::Min($row.bottom, $row.top + 32)
    $ink = Measure-RowInk $image $heading -WithTextGap
    if (-not $ink.caption -or -not $ink.mark) { throw 'Missing painted schedule heading or switch' }
    if ($ink.caption.lines.Count -ne 1) { throw 'Missing schedule title beside its switch' }
    $caption = $ink.caption
    $caption.lines[0].left = $caption.left
    $caption.lines[0].right = $caption.right
    $bg = $image.GetPixel([int]$row.left + 6, [int]$row.top + 6)
    $lines = [SettingsInk]::TextLines($image, [int]$row.left + 5, [int]$row.right - 5,
                                      [int]$ink.mark.bottom + 1, [int]$row.bottom - 2, $bg)
    if (-not $lines.Length) { throw 'The schedule switch has no visible explanation below the title' }
    foreach ($line in $lines) {
        $runs = [SettingsInk]::TextRuns($image, $line, $bg)
        $caption.lines += @{left=$runs[0].Left; right=$runs[-1].Right; top=$line.Top; bottom=$line.Bottom}
        $caption.right = [Math]::Max($caption.right, $runs[-1].Right)
        $caption.bottom = $line.Bottom
    }
    $caption.lineGap = $caption.lines[1].top - $caption.lines[0].bottom
    return $ink
}

function Measure-ScheduleInk($image, $row, $dividers) {
    $ink = Measure-ScheduleHeaderInk $image $row
    $ink.preview = @{lines=@()}
    $right = [int]$row.right - 5
    $background = $image.GetPixel([int]$row.left + 5, [int]$row.bottom + 2)
    # Read both columns from the same leading edge as the schedule title.
    $details = [SettingsInk]::TextLines($image, [int]$row.left + 3, $right, [int]$row.bottom + 1,
                                       [int]$dividers.bottom - 1, $background)
    foreach ($line in $details) {
        $runs = [SettingsInk]::TextRuns($image, $line, $background)
        $paint = @{top=$line.Top; bottom=$line.Bottom; left=$runs[0].Left; right=$runs[-1].Right}
        if ($runs.Length -ge 2) {
            $paint.labelRight = $runs[0].Right
            $paint.valueLeft = $runs[1].Left
        }
        $ink.preview.lines += $paint
    }
    if ($details.Length -ge 2) {
        # A continuous line here is the obsolete vertical accent.
        $first = $details[0].Top + [int]($details[0].Height / 2)
        $last = $details[-1].Top + [int]($details[-1].Height / 2) + 1
        $rule = @(for ($x = $ink.caption.left - 3; $x -le $ink.caption.left + 3; $x++) {
            for ($y = $first; $y -lt $last; $y++) {
                if ($image.GetPixel($x, $y).ToArgb() -eq $background.ToArgb()) { break }
            }
            if ($y -eq $last) { $x }
        })
        if ($rule.Count) { $ink.preview.rule = @{left=$rule[0]; right=$rule[-1] + 1} }
    }
    return $ink
}

function Find-Separator($image, [int]$left, [int]$right, $background, [int]$start, [int]$direction, [int]$distanceLimit = 48, $border = $null) {
    $middle = [int](($left + $right) / 2)
    for ($distance = 0; $distance -lt $distanceLimit; $distance++) {
        $y = $start + $distance * $direction
        if ($y -lt 0 -or $y -ge $image.Height) { break }
        $a = $image.GetPixel($left, $y)
        if ($null -ne $border -and $a.ToArgb() -ne $border) { continue }
        if ([Math]::Abs([int]$a.R - $background.R) -lt 16) { continue }
        $b = $image.GetPixel($middle, $y)
        $c = $image.GetPixel($right, $y)
        if ($a.ToArgb() -eq $b.ToArgb() -and $a.ToArgb() -eq $c.ToArgb()) { return $y }
    }
    throw "Could not find a painted divider from y=$start in direction $direction"
}

function Measure-WindowsViewport($image, $items) {
    # The solid scrollbar spans the viewport. Find its edges independently
    # of the dividers so a gap between the page and footer is not usable space.
    $section = $items.section
    $left = [int]$section.left + 4
    $right = [int]$items.search.right - 4
    $bg = $image.GetPixel([int]$section.left - 3, [int]$section.top + 2)
    $header = Find-Separator $image $left $right $bg ([int]$section.bottom) 1
    $footer = Find-Separator $image $left $right $bg ([int]$items.save.top - 1) -1
    $top = $footer
    $bottom = $header
    for ($x = [int]$items.close.right + 2; $x -lt $items.save.right; $x++) {
        for ($y = $header + 1; $y -lt $footer; $y++) {
            if ($image.GetPixel($x, $y).ToArgb() -eq $bg.ToArgb()) { continue }
            $top = [Math]::Min($top, $y)
            $bottom = [Math]::Max($bottom, $y + 1)
        }
    }
    if ($top -ge $bottom) { throw 'Cannot locate the Windows settings scroll track' }
    $ink = @{}
    foreach ($key in 'close', 'startup', 'alerts', 'names', 'manage', 'defaults') {
        $row = $items.$key
        if (-not $row) { throw "Missing Windows setting '$key'" }
        $first = [Math]::Max($header + 1, [int]$row.top + 2)
        $end = [Math]::Min($footer, [int]$row.bottom - 2)
        # Even one scanline of a rounded switch can show below the track.
        # Skip the focus border, but include the entire caption and switch.
        :scan for ($y = $first; $y -lt $end; $y++) {
            for ($x = [int]$row.left + 4; $x -lt $row.right - 4; $x++) {
                $pixel = $image.GetPixel($x, $y)
                if ([Math]::Abs($pixel.R - $bg.R) -ge 48 -or [Math]::Abs($pixel.G - $bg.G) -ge 48 -or
                    [Math]::Abs($pixel.B - $bg.B) -ge 48) {
                    $ink[$key] = @($x, $y)
                    break scan
                }
            }
        }
    }
    # At 96 dpi and default zoom, egui's clip_rect_margin extends the page by
    # three pixels at either end. A row entirely within that clip is valid.
    return @{header=$header; trackTop=$top; trackBottom=$bottom; footer=$footer; ink=$ink
             top=[Math]::Max($header + 1, $top - 3); bottom=[Math]::Min($footer, $bottom + 3)}
}

function Measure-Divider($image, [int]$x, [int]$y, [int]$page) {
    $fill = $image.GetPixel($x, $y).ToArgb()
    $left = $x
    $right = $x
    while ($left -gt 0 -and $image.GetPixel($left - 1, $y).ToArgb() -eq $fill) { $left-- }
    while ($right -lt $image.Width -and $image.GetPixel($right, $y).ToArgb() -eq $fill) { $right++ }
    $single = [SettingsInk]::Solid($image, $left, $right, $y - 1, $y, $page) -and
              [SettingsInk]::Solid($image, $left, $right, $y + 1, $y + 2, $page)
    return @{left=$left; right=$right; y=$y; single=$single}
}

function Measure-ScheduleDividers($image, $row) {
    $a = [int]$row.left + 24
    $b = [int]$row.right - 24
    $middle = [int](($a + $b) / 2)
    $background = $image.GetPixel([int]$row.left - 4, [int]$row.top + 6)
    $page = $background.ToArgb()
    $top = Find-Separator $image $a $b $background ([int]$row.top - 1) -1 24
    $color = $image.GetPixel($middle, $top).ToArgb()
    $last = Find-Separator $image $a $b $background ([int]$row.bottom) 1 ($image.Height - $row.bottom) $color
    $group = @{left=$row.left; right=$row.right; top=$top; bottom=$last + 1}
    # No enclosing box or tinted background. Check both strips between the
    # dividers and the header and saved values, including the final seven pixels.
    $plain = [SettingsInk]::Solid($image, $row.left, $row.right, $top + 1, $row.top, $page) -and
             [SettingsInk]::Solid($image, $row.left, $row.right, $last - 7, $last, $page)
    return @{top=$top; bottom=$last + 1; page=$page; plain=$plain; gutters=(Test-RowGutters $image $group $page)
             first=(Measure-Divider $image $middle $top $page); last=(Measure-Divider $image $middle $last $page)}
}

function Get-StableFrame($anchorName, [int]$position = 0x0005000a, $Resting, $Region, $PendingName) {
    Write-SettingsStep "Capture settled frame at '$anchorName'"
    # UIA can advance a frame ahead of the compositor during a scroll or a popup
    # transition. Require two matching native images and matching control bounds.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $lastStamp = ''
    $pending = $null
    $hash = [Security.Cryptography.SHA256]::Create()
    try {
        while ($timer.Elapsed.TotalSeconds -lt 8) {
            $position = $position -bxor 1
            [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]$position)
            Start-Sleep -Milliseconds 140
            $anchor = Field $anchorName
            if (-not $anchor) { $lastStamp = ''; continue }
            $bounds = $anchor.Current.BoundingRectangle
            $bitmap = Get-WindowBitmap -IncludeCaption
            # A busy compositor can repeat the old hover frame. Only start
            # counting stable frames once the entire row has returned to idle.
            if ($Resting -and -not [SettingsInk]::Matches($Resting, $bitmap, $Region.left, $Region.right,
                                                         $Region.top, $Region.bottom)) {
                if ($pending) { $pending.Dispose() }
                $pending = $bitmap
                $lastStamp = ''
                continue
            }
            $bytes = [IO.MemoryStream]::new()
            try {
                $bitmap.Save($bytes, [Drawing.Imaging.ImageFormat]::Bmp)
                $digest = $hash.ComputeHash($bytes.GetBuffer(), 0, [int]$bytes.Length)
                $stamp = $bounds.ToString() + [Convert]::ToBase64String($digest)
            } finally { $bytes.Dispose() }
            if ($stamp -ceq $lastStamp) { return $bitmap }
            $bitmap.Dispose()
            $lastStamp = $stamp
        }
        if ($pending) {
            $pending.Save((Join-Path $Work "$PendingName.png"), [Drawing.Imaging.ImageFormat]::Png)
            throw "The row '$anchorName' did not return to its resting appearance within 8 seconds"
        }
        throw "The settings page did not settle around '$anchorName'"
    } finally {
        if ($pending) { $pending.Dispose() }
        $hash.Dispose()
    }
}

function Measure-Page($name) {
    Write-SettingsStep "Measure page '$name'"
    $anchor = if ($name -like '*-playback') { $labels.seek } else { $labels.startup }
    $picture = Get-StableFrame $anchor
    $frame = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Settings window is unavailable' }
    $items = @{}
    foreach ($node in (Controls)) {
        $label = Label $node
        foreach ($key in $labels.psobject.Properties) {
            if ($key.Value -cne $label) { continue }
            $r = $node.Current.BoundingRectangle
            if ($r.IsEmpty) { continue }
            $id = $key.Name
            if ($id -in 'section', 'seek', 'reopen', 'framing' -and -not $node.Current.IsKeyboardFocusable) {
                $id += '-label'
            }
            $items[$id] = [ordered]@{
                left = $r.Left - $frame.Left
                top = $r.Top - $frame.Top
                right = $r.Right - $frame.Left
                bottom = $r.Bottom - $frame.Top
                focusable = $node.Current.IsKeyboardFocusable
            }
        }
    }
    $paint = @{}
    $navigation = $null
    $viewport = $null
    try {
        $picture.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        if ($name -in 'minimum-top', 'minimum-step', 'minimum-notifications') {
            $viewport = Measure-WindowsViewport $picture $items
        }
        if ($items.section -and $name -like '*-top') {
            $combo = $items.section
            $left = [int]$combo.left + 4
            # The divider spans both controls. A focused selector has its own
            # painted lower edge, one pixel beyond its UI Automation bounds.
            $right = [int]$items.search.right - 4
            $background = $picture.GetPixel([int]$combo.left - 3, [int]$combo.top + 2)
            $navigation = @{
                separatorBelow = Find-Separator $picture $left $right $background ([int]$combo.bottom) 1
                ink = Measure-RowInk $picture $combo
            }
        }
        if ($name -notlike '*-playback' -and $name -notlike '*-keyboard') {
            $viewportTop = if ($items.section) { $items.section.bottom } else { $items.settings.bottom }
            foreach ($key in 'close', 'startup', 'alerts', 'names', 'manage', 'defaults') {
                $row = $items[$key]
                # A clipped row may still fit between the header and Save. Its
                # pixels are checked separately from the full row's spacing.
                if ($viewport -and ($row.top -lt $viewport.top -or $row.bottom -gt $viewport.bottom)) { continue }
                if ($row -and $row.top -ge $viewportTop + 4 -and $row.bottom -le $items.save.top - 8) {
                    $paint[$key] = Measure-RowInk $picture $row -WithTextGap:($key -eq 'startup')
                }
            }
        } elseif ($name -like '*-playback') {
            foreach ($key in 'seek', 'reopen', 'framing') {
                $paint[$key] = Measure-RowInk $picture $items[$key]
            }
        }
    }
    finally { $picture.Dispose() }
    return [ordered]@{
        width=$frame.Right - $frame.Left; height=$frame.Bottom - $frame.Top; viewport=$viewport
        items=$items; paint=$paint; navigation=$navigation
    }
}

function Field($name) {
    foreach ($node in (Controls)) {
        if ($node.Current.IsKeyboardFocusable -and (Label $node) -ceq $name) { return $node }
    }
}

function Measure-RateSurface($image, $field) {
    # The unbroken band just above the input belongs to the surface around its
    # label and value, including when narrow translations put them on two lines.
    $x = [int](($field.left + $field.right) / 2)
    $y = [int]$field.top - 3
    $fill = $image.GetPixel($x, $y).ToArgb()
    $left = $right = $x
    while ($left -gt 0 -and $image.GetPixel($left - 1, $y).ToArgb() -eq $fill) { $left-- }
    while ($right -lt $image.Width -and $image.GetPixel($right, $y).ToArgb() -eq $fill) { $right++ }
    $top = $bottom = $y
    $gutter = $left + 5
    while ($top -gt 0 -and $image.GetPixel($gutter, $top - 1).ToArgb() -eq $fill) { $top-- }
    while ($bottom -lt $image.Height -and $image.GetPixel($gutter, $bottom).ToArgb() -eq $fill) { $bottom++ }
    return @{left=$left; right=$right; top=$top; bottom=$bottom; fill=$fill
             inputFill=$image.GetPixel(([int]$field.right - 8), ([int]$field.top + 6)).ToArgb()}
}

function Get-SpeedFieldPaintTop($image, $field, $panelFill) {
    # UI Automation rounds the accessible rectangle independently of egui.
    # Look for a solid strip of field fill or outline, away from its corners.
    $width = $field.right - $field.left
    for ($y = [int]$field.top - 2; $y -le [int]$field.top + 2; $y++) {
        $strip = $true
        foreach ($fraction in 0.25, 0.5, 0.75) {
            if ($image.GetPixel([int]($field.left + $width * $fraction), $y).ToArgb() -eq $panelFill) {
                $strip = $false
                break
            }
        }
        if ($strip) { return $y }
    }
    throw "Missing painted field edge near its accessible top at $($field.top)"
}

function Measure-SpeedProfile($size) {
    $picture = Get-StableFrame $labels.speedProfile
    try {
        $picture.Save((Join-Path $Work "$size-speed-profile.png"), [Drawing.Imaging.ImageFormat]::Png)
        $frame = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Missing speed profile window' }
        $items = @{}
        $units = @()
        foreach ($node in (Controls)) {
            $label = Label $node
            $key = @('section', 'speedProfile', 'profileScope', 'download', 'upload', 'save') | Where-Object { $label -ceq $labels.$_ } | Select-Object -First 1
            if (-not $key -and $label -cne $labels.unit.Trim()) { continue }
            $r = $node.Current.BoundingRectangle
            if ($r.IsEmpty) { continue }
            $rect = @{left=$r.Left - $frame.Left; right=$r.Right - $frame.Left
                      top=$r.Top - $frame.Top; bottom=$r.Bottom - $frame.Top}
            if ($label -ceq $labels.unit.Trim()) {
                $units += $rect
            } else {
                if (-not $node.Current.IsKeyboardFocusable -and $key -ne 'save') { $key += '-label' }
                $items[$key] = $rect
            }
        }
        $threeColumns = [Math]::Abs($items.speedProfile.top - $items.download.top) -le 1
        $cards = @{}
        $fieldInk = @{}
        foreach ($key in 'download', 'upload') {
            if ((Get-UiDescription $windowHandle $labels.$key -Focusable) -cne $labels.rateHelp) {
                throw "Missing unit and unlimited-value instructions on the $key field"
            }
            if ($threeColumns) {
                $field = $items[$key]
                $background = $picture.GetPixel([int]$field.left + 5, [int]$field.top + 5)
                $lines = [SettingsInk]::TextLines($picture, [int]$field.left + 3, [int]$field.right - 3,
                                                  [int]$field.top + 3, [int]$field.bottom - 3, $background)
                if ($lines.Length -ne 1) { throw "Expected one painted value in the $key speed field" }
                $runs = [SettingsInk]::TextRuns($picture, $lines[0], $background)
                $fieldInk[$key] = @{left=$runs[0].Left; right=$runs[-1].Right; top=$lines[0].Top; bottom=$lines[0].Bottom}
            } else {
                $cards[$key] = Measure-RateSurface $picture $items[$key]
            }
        }
        if ($threeColumns) {
            $fieldInk.speedProfile = Measure-RowInk $picture $items.speedProfile
            $span = @{left=$items.speedProfile.left; right=$items.upload.right; top=$items['speedProfile-label'].top; bottom=$items.upload.bottom}
            $lastContent = $items['profileScope-label']
        } else {
            $span = @{left=$cards.download.left; right=$cards.upload.right; top=$cards.download.top; bottom=$cards.upload.bottom}
            $lastContent = $cards.upload
        }
        # The speed fields and the schedule share the same page background.
        $x = [int]$span.left - 6
        $y = [int](($items.speedProfile.top + $items.speedProfile.bottom) / 2)
        $color = $picture.GetPixel($x, $y).ToArgb()
        for ($px = [int]$span.left - 15; $px -le $x; $px++) {
            if ($picture.GetPixel($px, $y).ToArgb() -ne $color) { throw 'The speed profile is enclosed by an extra panel' }
        }
        $labelInk = @{}
        if ($threeColumns) {
            foreach ($key in 'speedProfile', 'download', 'upload') {
                $label = $items["$key-label"]
                $field = $items[$key]
                $fieldInk[$key].surfaceTop = Get-SpeedFieldPaintTop $picture $field $color
                $fieldInk[$key].fill = $picture.GetPixel([int]$field.left + 5, [int]$field.top + 6).ToArgb()
                $lines = [SettingsInk]::TextLines($picture, [int]$label.left, [int]$field.right,
                                                  [int]$label.top, $fieldInk[$key].surfaceTop, $picture.GetPixel($x, $y))
                if ($lines.Length -ne 1) { throw "Expected one painted label above the $key field" }
                $runs = [SettingsInk]::TextRuns($picture, $lines[0], $picture.GetPixel($x, $y))
                $labelInk[$key] = @{left=$runs[0].Left; right=$runs[-1].Right; top=$lines[0].Top; bottom=$lines[0].Bottom}
            }
        }
        $crop = [Drawing.Rectangle]::FromLTRB([int]$span.left - 8, [int]$items['speedProfile-label'].top - 5,
                                             [int]$span.right + 8, [int]$lastContent.bottom + 6)
        $crop.Intersect([Drawing.Rectangle]::new(0, 0, $picture.Width, $picture.Height))
        $detail = $picture.Clone($crop, $picture.PixelFormat)
        try { $detail.Save((Join-Path $Work "$size-speed-profile-detail.png"), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $detail.Dispose() }
        $a = [int]$span.left + 3
        $b = [int]$span.right - 3
        $dividerTop = Find-Separator $picture $a $b ($picture.GetPixel($x, $y)) ([int]$lastContent.bottom + 1) 1
        return @{items=$items; threeColumns=$threeColumns; cards=$cards; fieldInk=$fieldInk; labelInk=$labelInk
                 span=$span; fill=$color; dividerGap=$dividerTop - $lastContent.bottom; dividerTop=$dividerTop
                 units=@($units | Sort-Object { $_.left })}
    } finally { $picture.Dispose() }
}

function Measure-RowChange($before, $after, $row) {
    $left = $after.Width
    $top = $after.Height
    $right = $bottom = $count = 0
    for ($y = [int]$row.top - 2; $y -lt $row.bottom + 2; $y++) {
        for ($x = [int]$row.left - 2; $x -lt $row.right + 2; $x++) {
            if ($before.GetPixel($x, $y).ToArgb() -eq $after.GetPixel($x, $y).ToArgb()) { continue }
            $left = [Math]::Min($left, $x)
            $top = [Math]::Min($top, $y)
            $right = [Math]::Max($right, $x + 1)
            $bottom = [Math]::Max($bottom, $y + 1)
            $count++
        }
    }
    if (-not $count) { throw 'The settings row has no painted state change' }
    return @{ left=$left; right=$right; top=$top; bottom=$bottom; pixels=$count }
}

function Test-RateFocus($profile) {
    foreach ($key in 'download', 'upload') {
        $field = $profile.items[$key]
        $x = [int](($field.left + $field.right) / 2)
        $idle = Get-StableFrame $labels.speedProfile
        try {
            $outside = $idle.GetPixel($x, [int]$field.top - 3).ToArgb()
            $inside = $idle.GetPixel($x, [int]$field.top + 4).ToArgb()
            $edge = @(for ($y = [int]$field.top - 1; $y -le [int]$field.top + 2; $y++) {
                $pixel = $idle.GetPixel($x, $y).ToArgb()
                if ($pixel -ne $outside -and $pixel -ne $inside) { $pixel }
            })
            if (-not $edge) { throw "The idle $key input has no outline against its rate panel" }
            $control = Field $labels.$key
            $control.SetFocus()
            $null = Wait-Until "keyboard focus on the $key rate" { (Field $labels.$key).Current.HasKeyboardFocus }
            $null = Wait-Until "a visible focus outline around the $key rate" {
                $image = Get-WindowBitmap -IncludeCaption
                try {
                    # A caret or selected value inside a field cannot satisfy a sample on its edge.
                    for ($y = [int]$field.top - 1; $y -le [int]$field.top + 2; $y++) {
                        $colour = $image.GetPixel($x, $y)
                        if ($colour.R - $colour.G -gt 24 -and $colour.ToArgb() -ne $idle.GetPixel($x, $y).ToArgb()) {
                            $image.Save((Join-Path $Work "compact-short-$key-focus.png"), [Drawing.Imaging.ImageFormat]::Png)
                            $span = $profile.span
                            $crop = [Drawing.Rectangle]::FromLTRB($span.left - 4, $span.top - 4, $span.right + 4, $span.bottom + 4)
                            $detail = $image.Clone($crop, $image.PixelFormat)
                            try { $detail.Save((Join-Path $Work "compact-short-$key-focus-detail.png"), [Drawing.Imaging.ImageFormat]::Png) }
                            finally { $detail.Dispose() }
                            return $true
                        }
                    }
                } finally { $image.Dispose() }
            }
        } finally { $idle.Dispose() }
    }
}

function Get-ConnectionStateFrame($idle, $row, [int]$position, [switch]$Focus) {
    # An unshown desktop has no hardware pointer. WM_MOUSELEAVE and native
    # deactivation can race PrintWindow. Capture the requested painted state.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $middle = [int](($row.left + $row.right) / 2)
    $inner = [int]$row.top + 6
    $baseline = $idle.GetPixel($middle, $inner).ToArgb()
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    while ($timer.Elapsed.TotalSeconds -lt 10) {
        $position = $position -bxor 1
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]$position)
        # Repeated focus messages can clear a pending pointer move. Sample in the
        # next paint cycle, before Windows reports its real pointer outside this desktop.
        Start-Sleep -Milliseconds 12
        $bitmap = Get-WindowBitmap -IncludeCaption
        $filled = $bitmap.GetPixel($middle, $inner).ToArgb() -ne $baseline
        if ($Focus) {
            for ($y = [int]$row.top; -not $filled -and $y -lt $row.top + 3; $y++) {
                if ($bitmap.GetPixel($middle, $y).ToArgb() -ne $idle.GetPixel($middle, $y).ToArgb()) {
                    return $bitmap
                }
            }
        } elseif ($filled) { return $bitmap }
        if ($timer.Elapsed.TotalSeconds -ge 10) {
            $bitmap.Save((Join-Path $Work 'unsettled-connection.png'), [Drawing.Imaging.ImageFormat]::Png)
        }
        $bitmap.Dispose()
    }
    throw "The connection switch did not paint its requested state (keyboard focus: $Focus)"
}

function Set-ScheduleTime($name, $value) {
    Write-SettingsStep "Edit time field '$name'"
    $field = Field $name
    $field.SetFocus()
    $null = Wait-Until "keyboard focus on '$name'" { (Field $name).Current.HasKeyboardFocus }
    $textPattern = [Windows.Automation.TextPattern]::Pattern
    $previous = $field.GetCurrentPattern($textPattern).DocumentRange.GetText(-1)
    $field.GetCurrentPattern($textPattern).DocumentRange.Select()
    $null = Wait-Until "existing time selected in '$name'" {
        (Field $name).GetCurrentPattern($textPattern).GetSelection()[0].GetText(-1) -ceq $previous
    }
    [TrackerText]::Type($windowHandle, $value)
    $null = Wait-Until "new time in '$name'" { (Field $name).GetCurrentPattern($textPattern).DocumentRange.GetText(-1) -ceq $value }
}

function Set-ScheduleRate($name, [int]$value) {
    Write-SettingsStep "Edit rate field '$name'"
    $pattern = [Windows.Automation.RangeValuePattern]::Pattern
    (Field $name).GetCurrentPattern($pattern).SetValue($value)
    $null = Wait-Until "alternative $name limit of $value KiB/s" {
        (Field $name).GetCurrentPattern($pattern).Current.Value -eq $value
    }
}

function Measure-DayMarker($image, $button) {
    $x = [int](($button.left + $button.right) / 2)
    for ($y = [int]$button.bottom - 7; $y -le $button.bottom - 3; $y++) {
        $colour = $image.GetPixel($x, $y).ToArgb()
        if ($colour -eq $image.GetPixel([int]$button.left + 4, $y).ToArgb()) { continue }
        $left = $right = $x
        while ($left -gt $button.left -and $image.GetPixel($left - 1, $y).ToArgb() -eq $colour) { $left-- }
        while ($right -lt $button.right -and $image.GetPixel($right, $y).ToArgb() -eq $colour) { $right++ }
        $bottom = $y
        while ($bottom -lt $button.bottom -and $image.GetPixel($x, $bottom).ToArgb() -eq $colour) { $bottom++ }
        return @{left=$left; right=$right; top=$y; bottom=$bottom; colour=$colour}
    }
}

function Test-ExpandedSchedule($frame, $size) {
    Write-SettingsStep 'Open schedule and check its day and time fields'
    if ((Get-UiDescription $windowHandle $labels.schedule -Focusable) -cne $labels.scheduleSummary) {
        throw 'The closed schedule must show its start days, hours and alternative download/upload limits'
    }
    [TrackerText]::Press($windowHandle, 0x20)
    $null = Wait-Until 'Space opens the schedule' { (Field $labels.monday) -and (Named $labels.save).Current.IsEnabled }
    if ((Get-UiDescription $windowHandle $labels.schedule -Focusable) -cne $labels.scheduleHelp) {
        throw 'The open schedule is missing its editing instructions'
    }
    $picture = Get-StableFrame $labels.monday
    try {
        $picture.Save((Join-Path $Work "$size-connection-expanded.png"), [Drawing.Imaging.ImageFormat]::Png)
        $items = @{}
        foreach ($key in 'schedule', 'monday', 'tuesday', 'wednesday', 'thursday', 'friday', 'saturday', 'sunday', 'startTime', 'endTime', 'save') {
            $node = if ($key -eq 'save') { Named $labels.save } else { Field $labels.$key }
            if (-not $node) { throw "Missing expanded schedule control: $key" }
            $r = $node.Current.BoundingRectangle
            $items[$key] = @{left=$r.Left - $frame.Left; right=$r.Right - $frame.Left
                             top=$r.Top - $frame.Top; bottom=$r.Bottom - $frame.Top}
        }
        foreach ($key in 'startTime', 'endTime') {
            $field = $items[$key]
            $field.fill = $picture.GetPixel(([int]$field.right - 12), ([int]$field.top + 6)).ToArgb()
        }
        foreach ($key in 'monday', 'tuesday', 'wednesday', 'thursday', 'friday', 'saturday', 'sunday') {
            $items[$key].marker = Measure-DayMarker $picture $items[$key]
        }
        $middle = [int](($items.startTime.right + $items.endTime.left) / 2)
        $items.clockGutter = $picture.GetPixel($middle, ([int]$items.startTime.top + 6)).ToArgb()
    } finally { $picture.Dispose() }
    if (-not (Field $labels.schedule).Current.HasKeyboardFocus) {
        $current = (Controls) | Where-Object { $_.Current.HasKeyboardFocus } | Select-Object -First 1
        throw "Opening the schedule moved keyboard focus from its switch to '$($current.Current.Name)'"
    }
    [TrackerText]::Press($windowHandle, 9)
    try {
        $null = Wait-Until 'Tab enters the first day of the open schedule' { (Field $labels.monday).Current.HasKeyboardFocus }
    } catch {
        $current = (Controls) | Where-Object { $_.Current.HasKeyboardFocus } | Select-Object -First 1
        throw "Tab from the open schedule focused '$($current.Current.Name)' instead of its first day"
    }
    $idle = Get-StableFrame $labels.schedule
    try {
        $bounds = (Field $labels.schedule).Current.BoundingRectangle
        $row = @{left=$bounds.Left - $frame.Left; right=$bounds.Right - $frame.Left
                 top=$bounds.Top - $frame.Top; bottom=$bounds.Bottom - $frame.Top}
        $items.headerRow = $row
        $items.headerInk = Measure-ScheduleHeaderInk $idle $row
        $note = $items.headerInk.caption.lines[1]
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing schedule window origin' }
        $x = [int]($frame.Left - $origin.X + $note.left + 3)
        $y = [int]($frame.Top - $origin.Y + ($note.top + $note.bottom) / 2)
        $hover = Get-ConnectionStateFrame $idle $row (($y -shl 16) -bor $x)
        try {
            $items.headerHoverEdge = Measure-RowChange $idle $hover $row
            $items.headerHoverInk = Measure-ScheduleHeaderInk $hover $row
            $page = $idle.GetPixel([int]$row.left - 4, [int]$row.top + 6).ToArgb()
            $items.headerHoverGutters = Test-RowGutters $hover $row $page
            $hover.Save((Join-Path $Work "$size-connection-expanded-hover.png"), [Drawing.Imaging.ImageFormat]::Png)
        } finally { $hover.Dispose() }
        Invoke-Modified 16 {
            [SelectionModifier]::ModifierEvent($windowHandle, 9, $true)
            [SelectionModifier]::ModifierEvent($windowHandle, 9, $false)
            $null = Wait-Until 'Shift+Tab returns from Monday to the schedule' { (Field $labels.schedule).Current.HasKeyboardFocus }
        }
        $focus = Get-ConnectionStateFrame $idle $row 0x0005000a -Focus
        try {
            $items.headerFocusEdge = Measure-RowChange $idle $focus $row
            $items.headerFocusInk = Measure-ScheduleHeaderInk $focus $row
            $items.headerFocusGutters = Test-RowGutters $focus $row $page
            $focus.Save((Join-Path $Work "$size-connection-expanded-focus.png"), [Drawing.Imaging.ImageFormat]::Png)
        } finally { $focus.Dispose() }
    } finally { $idle.Dispose() }
    [TrackerText]::Press($windowHandle, 0x20)
    $null = Wait-Until 'Space closes the schedule and restores the draft' {
        -not (Field $labels.monday) -and -not (Named $labels.save).Current.IsEnabled
    }
    if ($size -eq 'normal') { return $items }
    # The explanation is part of the control. Unlike the saved values below
    # it, clicking its painted text should open the editor.
    $closed = Get-StableFrame $labels.schedule
    try {
        $bounds = (Field $labels.schedule).Current.BoundingRectangle
        $row = @{left=$bounds.Left - $frame.Left; right=$bounds.Right - $frame.Left
                 top=$bounds.Top - $frame.Top; bottom=$bounds.Bottom - $frame.Top}
        $note = (Measure-ScheduleHeaderInk $closed $row).caption.lines[1]
        $x = [int]($frame.Left - $origin.X + $note.left + 3)
        $y = [int]($frame.Top - $origin.Y + ($note.top + $note.bottom) / 2)
        $point = [IntPtr](($y -shl 16) -bor $x)
        foreach ($event in 0x0200, 0x0201, 0x0202) {
            $pressed = [IntPtr][int]($event -eq 0x0201)
            if (-not [SmokeWindow]::PostMessage($windowHandle, $event, $pressed, $point)) { throw 'Missing schedule note click' }
        }
    } finally { $closed.Dispose() }
    $null = Wait-Until 'clicking the schedule explanation opens its editor' { Field $labels.monday }
    Invoke-Button $labels.monday
    Set-ScheduleTime $labels.startTime '22:15'
    Set-ScheduleTime $labels.endTime '06:30'
    Scroll-Page 1
    Set-ScheduleRate $labels.download 976562
    Set-ScheduleRate $labels.upload 976562
    Invoke-Button $labels.schedule
    $null = Wait-Until 'overnight schedule shows the start days, following morning and alternative limits' {
        -not (Field $labels.monday) -and (Named $labels.save).Current.IsEnabled -and
            (Get-UiDescription $windowHandle $labels.schedule -Focusable) -ceq $labels.overnight
    }
    $picture = Get-StableFrame $labels.schedule
    try {
        $picture.Save((Join-Path $Work 'compact-connection-overnight.png'), [Drawing.Imaging.ImageFormat]::Png)
        $bounds = (Field $labels.schedule).Current.BoundingRectangle
        $row = @{left=$bounds.Left - $frame.Left; right=$bounds.Right - $frame.Left
                 top=$bounds.Top - $frame.Top; bottom=$bounds.Bottom - $frame.Top}
        $dividers = Measure-ScheduleDividers $picture $row
        $items.overnight = @{row=$row; ink=(Measure-ScheduleInk $picture $row $dividers); dividers=$dividers}
        $crop = [Drawing.Rectangle]::FromLTRB($row.left - 8, $dividers.top - 2, $row.right + 8, $dividers.bottom + 2)
        $detail = $picture.Clone($crop, $picture.PixelFormat)
        try { $detail.Save((Join-Path $Work 'compact-connection-overnight-detail.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $detail.Dispose() }
    } finally { $picture.Dispose() }
    Invoke-Button $labels.schedule
    $null = Wait-Until 'schedule reopened for restoring the test draft' { Field $labels.monday }
    Scroll-Page 1
    Set-ScheduleRate $labels.download 1024
    Set-ScheduleRate $labels.upload 128
    Invoke-Button $labels.monday
    Set-ScheduleTime $labels.startTime '09:00'
    Set-ScheduleTime $labels.endTime '18:00'
    Invoke-Button $labels.schedule
    $null = Wait-Until 'draft restored after editing days and times' { -not (Named $labels.save).Current.IsEnabled }
    return $items
}

function Test-ConnectionHighlight($size) {
    Open-Section $labels.connection
    $null = Wait-Until 'connection schedule switch' { Field $labels.schedule }
    Scroll-Page 1
    $profile = Measure-SpeedProfile $size
    $peer = (Field $labels.incoming).Current.BoundingRectangle
    if ($size -in 'compact', 'compact-short' -and $peer.Bottom -gt (Named $labels.save).Current.BoundingRectangle.Top - 8) {
        throw 'Incoming connection details are clipped by the footer on first opening Connection'
    }
    if ($size -eq 'minimum' -or $peer.Bottom -gt (Named $labels.save).Current.BoundingRectangle.Top - 8) {
        Scroll-Page -1
    }
    $idle = Get-StableFrame $labels.schedule
    $hover = $focus = $null
    try {
        $frame = [SmokeWindow+Rect]::new()
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
            -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing settings position' }
        $bounds = (Field $labels.schedule).Current.BoundingRectangle
        $row = @{left=$bounds.Left - $frame.Left; right=$bounds.Right - $frame.Left;
                 top=$bounds.Top - $frame.Top; bottom=$bounds.Bottom - $frame.Top}
        $idle.Save((Join-Path $Work "$size-connection-rest.png"), [Drawing.Imaging.ImageFormat]::Png)
        $background = $idle.GetPixel([int]$row.left + 7, [int]$row.top + 6)
        $left = [int]$row.left + 28
        $right = [int]$row.right - 28
        $peer = (Field $labels.incoming).Current.BoundingRectangle
        $peerRow = @{left=$peer.Left - $frame.Left; right=$peer.Right - $frame.Left
                     top=$peer.Top - $frame.Top; bottom=$peer.Bottom - $frame.Top}
        $peerInk = Measure-RowInk $idle $peerRow -WithTextGap
        $peerX = [int]($peer.Left + $peer.Width / 2 - $origin.X)
        $peerY = [int]($peer.Top + $peer.Height / 2 - $origin.Y)
        $peerHover = Get-ConnectionStateFrame $idle $peerRow (($peerY -shl 16) -bor $peerX)
        try {
            $peerEdge = Measure-RowChange $idle $peerHover $peerRow
            $peerGutters = Test-RowGutters $peerHover $peerRow $profile.fill
        }
        finally { $peerHover.Dispose() }
        if ($size -in 'compact-short', 'minimum') {
            (Field $labels.incoming).SetFocus()
            $null = Wait-Until 'focus on the whole incoming connection row' { (Field $labels.incoming).Current.HasKeyboardFocus }
            $peerFocus = Get-ConnectionStateFrame $idle $peerRow 0x0005000a -Focus
            try {
                $peerFocus.Save((Join-Path $Work "$size-incoming-focus.png"), [Drawing.Imaging.ImageFormat]::Png)
                $middle = [int](($peerRow.left + $peerRow.right) / 2)
                $top = $peerRow.top
                $outline = @(for ($y = [int]$top - 1; $y -le $top + 1; $y++) {
                    $paint = $peerFocus.GetPixel($middle, $y).ToArgb()
                    if ($paint -ne $idle.GetPixel($middle,$y).ToArgb()) { $paint }
                })
                $bottom = [int]$peerRow.bottom
                $closed = @($bottom - 1; $bottom; $bottom + 1) | Where-Object {
                    $peerFocus.GetPixel($middle, $_).ToArgb() -in $outline
                }
                if (-not $closed) { throw 'Bottom of the incoming connections focus outline is clipped by the footer' }
            } finally { $peerFocus.Dispose() }
        }
        $middle = [int](($row.left + $row.right) / 2)
        $dividers = Measure-ScheduleDividers $idle $row
        $cropTop = [Math]::Max(0, $dividers.top - 3)
        $pageColor = $dividers.page
        $groupGap = 0
        for ($y = [int]$peerRow.top - 1; $y -ge $row.bottom; $y--) {
            if ($idle.GetPixel($middle, $y).ToArgb() -ne $pageColor) { break }
            $groupGap++
        }
        $restInk = Measure-ScheduleInk $idle $row $dividers
        $note = $restInk.caption.lines[1]
        $x = [int]($frame.Left - $origin.X + $note.left + 3)
        $y = [int]($frame.Top - $origin.Y + ($note.top + $note.bottom) / 2)
        $hover = Get-ConnectionStateFrame $idle $row (($y -shl 16) -bor $x)
        $hover.Save((Join-Path $Work "$size-connection-hover.png"), [Drawing.Imaging.ImageFormat]::Png)
        $crop = [Drawing.Rectangle]::FromLTRB([int]$row.left - 8, $cropTop, [int]$row.right + 8, [int]$peerRow.top + 2)
        $detail = $hover.Clone($crop, $hover.PixelFormat)
        try { $detail.Save((Join-Path $Work "$size-connection-detail.png"), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $detail.Dispose() }
        $highlight = Measure-RowChange $idle $hover $row
        $ink = Measure-ScheduleInk $hover $row $dividers
        # Click the actual painted value on each line. The header should lose
        # hover on the way there; neither click should open the schedule editor.
        foreach ($line in $restInk.preview.lines) {
            if (-not $line.ContainsKey('valueLeft')) { continue }
            $x = [int]($frame.Left - $origin.X + $line.valueLeft + 3)
            $y = [int]($frame.Top - $origin.Y + ($line.top + $line.bottom) / 2)
            $position = ($y -shl 16) -bor ($x -band 65535)
            $outside = Get-StableFrame $labels.schedule $position -Resting $idle -Region $row -PendingName "$size-saved-value-hover"
            try {
                if (-not [SettingsInk]::Matches($idle, $outside, $row.left, $row.right, $row.top, $dividers.bottom)) {
                    $outside.Save((Join-Path $Work "$size-saved-value-hover.png"), [Drawing.Imaging.ImageFormat]::Png)
                    throw "Hovering a saved value at ($x,$y) changed the schedule (row $($row.top) to end of schedule $($dividers.bottom))"
                }
            } finally { $outside.Dispose() }
            if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0201, [IntPtr]1, [IntPtr]$position) -or
                -not [SmokeWindow]::PostMessage($windowHandle, 0x0202, [IntPtr]::Zero, [IntPtr]$position)) {
                throw 'Windows did not receive the click on the saved schedule value'
            }
            $afterClick = Get-StableFrame $labels.schedule $position
            try {
                if ((Field $labels.monday) -or (Named $labels.save).Current.IsEnabled -or
                    (Get-UiDescription $windowHandle $labels.schedule -Focusable) -cne $labels.scheduleSummary) {
                    throw 'Clicking a saved schedule value changed the setting'
                }
            } finally { $afterClick.Dispose() }
        }
        if ($size -eq 'minimum') {
            # Giving the row keyboard focus directly preserves this scroll position.
            (Field $labels.schedule).SetFocus()
        } else {
            (Field $labels.upload).SetFocus()
            $null = Wait-Until 'upload field focused' { (Field $labels.upload).Current.HasKeyboardFocus }
            [TrackerText]::Press($windowHandle, 0x09)
        }
        $null = Wait-Until 'keyboard focus on the connection schedule switch' { (Field $labels.schedule).Current.HasKeyboardFocus }
        $focus = Get-ConnectionStateFrame $idle $row 0x0005000a -Focus
        $focus.Save((Join-Path $Work "$size-connection-focus.png"), [Drawing.Imaging.ImageFormat]::Png)
        if ((Field $labels.schedule).Current.BoundingRectangle -ne $bounds) { throw 'The switch moved when focused' }
        if ((Named $labels.save).Current.IsEnabled) { throw 'Hover or focus changed the schedule setting' }
        foreach ($state in $hover, $focus) {
            if (-not [SettingsInk]::Matches($idle, $state, $row.left, $row.right, ($row.bottom + 2), $dividers.bottom)) {
                throw 'The saved schedule preview changed when the header was hovered or focused'
            }
        }
        $result = @{ row=$row; ink=$ink; profile=$profile; hover=$highlight; focus=(Measure-RowChange $idle $focus $row)
                     restInk=$restInk; focusInk=(Measure-ScheduleInk $focus $row $dividers)
                     groupGap=$groupGap; peerRow=$peerRow; peerEdge=$peerEdge
                     peerInk=$peerInk; dividers=$dividers; peerGutters=$peerGutters
                     hoverGutters=(Test-RowGutters $hover $row $pageColor); focusGutters=(Test-RowGutters $focus $row $pageColor)
                     fill=$background.ToArgb() }
        if ($size -in 'compact', 'compact-short', 'minimum') {
            $saveTop = (Named $labels.save).Current.BoundingRectangle.Top - $frame.Top
            $gutter = $idle.GetPixel([int]$row.left - 3, [int]$peerRow.top + 2)
            $result.footerDivider = Find-Separator $idle $left $right $gutter ([int]$saveTop - 1) -1
            if ($result.footerDivider - $peerInk.caption.bottom -lt 10) {
                throw 'The incoming-connections description needs 10 px of clear space above the footer divider'
            }
        }
        if ($size -in 'compact', 'normal') { $result.expanded = Test-ExpandedSchedule $frame $size }
        return $result
    } finally {
        if ($focus) { $focus.Dispose() }
        if ($hover) { $hover.Dispose() }
        $idle.Dispose()
    }
}

function Measure-ConnectionSurface($name, [switch]$Restart, [switch]$CompactHeader) {
    $anchor = if ($CompactHeader) { $labels.section } else { $labels.schedule }
    $picture = Get-StableFrame $anchor
    try {
        $picture.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        $frame = [SmokeWindow+Rect]::new()
        $client = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
            -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'No settings frame' }
        $result = @{width=$picture.Width; height=$picture.Height; client=@($client.Right, $client.Bottom)}
        $keys = @('download', 'upload', 'incoming', 'cancel', 'save')
        if ($CompactHeader) { $keys = 'section', 'search', 'cancel', 'save' }
        if ($Restart) { $keys += 'saveRestart' }
        foreach ($key in $keys) {
            $node = if ($key -in 'cancel', 'save', 'saveRestart') { Named $labels.$key -Actionable }
                    else { Field $labels.$key }
            if (-not $node) { throw "Missing $key in $name" }
            $r = $node.Current.BoundingRectangle
            $result[$key] = @{left=$r.Left - $frame.Left; right=$r.Right - $frame.Left
                              top=$r.Top - $frame.Top; bottom=$r.Bottom - $frame.Top}
        }
        if ($CompactHeader) {
            $origin = [SmokeWindow+Point]::new()
            if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client area' }
            $result.clientLeft = $origin.X - $frame.Left
            $result.clientTop = $origin.Y - $frame.Top
            return $result
        }
        $peer = $result.incoming
        $save = $result.save
        $gutter = $picture.GetPixel([int]$save.left - 3, [int]$save.top + 6)
        $result.divider = Find-Separator $picture ($peer.left + 28) ($peer.right - 28) $gutter ($save.top - 1) -1 16
        if ($peer.bottom -le $result.divider) {
            $result.ink = Measure-RowInk $picture $peer -WithTextGap
        }
        if ($Restart) {
            # Read the actual glyphs inside the native button, excluding its rounded corners.
            $button = $result.saveRestart
            $background = $picture.GetPixel([int](($button.left + $button.right) / 2), [int]$button.top + 4)
            $lines = [SettingsInk]::TextLines($picture, ($button.left + 3), ($button.right - 3),
                                              ($button.top + 4), ($button.bottom - 4), $background)
            if ($lines.Count -ne 1) { throw "Expected a single painted restart line in $name" }
            $runs = [SettingsInk]::TextRuns($picture, $lines[0], $background)
            if (-not $runs) { throw "No painted restart text in $name" }
            $result.restartInk = @{left=$runs[0].Left; right=$runs[-1].Right; top=$lines[0].Top; bottom=$lines[0].Bottom}
        }
        return $result
    } finally { $picture.Dispose() }
}

function Test-SectionChoices($size) {
    Write-SettingsStep "Open $size selector and click the final Diagnostics entry"
    Invoke-Button $labels.section
    $null = Wait-Until 'section list' { Named $labels.diagnostics -Actionable }
    $image = Get-StableFrame $labels.section
    try {
        $image.Save((Join-Path $Work "$size-sections.png"), [Drawing.Imaging.ImageFormat]::Png)
        $client = [SmokeWindow+Rect]::new()
        $frame = [SmokeWindow+Rect]::new()
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
            -not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
            -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'No settings client area' }
        $rows = @{}
        foreach ($key in 'appearance', 'library', 'downloads', 'connection', 'playback', 'Windows', 'updates', 'diagnostics') {
            $label = if ($key -eq 'Windows') { 'Windows' } else { $labels.$key }
            $node = Named $label -Actionable
            if (-not $node) { throw "Missing $key in the section list" }
            $r = $node.Current.BoundingRectangle
            $rows[$key] = @{left=$r.Left - $origin.X; right=$r.Right - $origin.X
                            top=$r.Top - $origin.Y; bottom=$r.Bottom - $origin.Y}
            $left = [int]($r.Left - $frame.Left)
            $top = [int]($r.Top - $frame.Top)
            if ($top -ge 0 -and $top + $r.Height -le $image.Height) {
                $background = $image.GetPixel($left + 3, $top + 5)
                $lines = [SettingsInk]::TextLines($image, ($left + 4), ($left + $r.Width - 4),
                                                  ($top + 4), ($top + $r.Height - 4), $background)
                $rows[$key].inkHeight = if ($lines.Count -eq 1) { $lines[0].Height } else { 0 }
            }
        }
    } finally { $image.Dispose() }
    # UIA can still invoke entries that egui clips. Use the native pointer
    # coordinates, without scrolling or moving the real desktop's cursor.
    $last = $rows.diagnostics
    $x = [int](($last.left + $last.right) / 2)
    $y = [int](($last.top + $last.bottom) / 2)
    if ($x -le 0 -or $x -ge $client.Right -or $y -le 0 -or $y -ge $client.Bottom) {
        throw "$size Diagnostics is outside the client area at ($x, $y)"
    }
    $point = ($y -shl 16) -bor $x
    [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]($point + 1))
    foreach ($event in 0x0200, 0x0201, 0x0202) {
        $pressed = [IntPtr][int]($event -eq 0x0201)
        if (-not [SmokeWindow]::PostMessage($windowHandle, $event, $pressed, [IntPtr]$point)) {
            throw 'Missing Diagnostics click'
        }
    }
    $null = Wait-Until "$size Diagnostics page after clicking ($x, $y)" {
        -not (Named $labels.updates -Actionable) -and (Named $labels.logs -Actionable)
    } 6
    Open-Section $labels.connection
    $null = Wait-Until 'return to Connection' { Field $labels.schedule }
    return @{client=@($client.Right, $client.Bottom); rows=$rows}
}

function Test-CompactAttached($normal) {
    Write-SettingsStep 'Check compact header and footer at 680 by 470 client pixels'
    $before = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$before)) { throw 'No manager frame' }
    $width = 680 + $normal.width - $normal.client[0]
    $height = 470 + $normal.height - $normal.client[1]
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, $width, $height, $true)) { throw 'Resize failed' }
    $null = Wait-Until 'compact section selector' { Field $labels.section }
    $compact = Measure-ConnectionSurface 'attached-compact' -CompactHeader
    $compact.choices = Test-SectionChoices 'attached-compact'
    if (-not [SmokeWindow]::MoveWindow($windowHandle, $before.Left, $before.Top,
            $normal.width, $normal.height, $true)) { throw 'Cannot restore the manager size' }
    $null = Wait-Until 'full settings navigation' { (Named $labels.updates) -and -not (Field $labels.section) }
    return $compact
}

function Test-ConnectionFit($size) {
    # Leave the body at the same scroll offset. Opening the schedule must
    # expose all fields and the final incoming-connection help on a normal desktop.
    $samples = @{off=(Measure-ConnectionSurface "$size-schedule-off")}
    if ($size -eq 'attached') {
        Invoke-Button $labels.schedule
        $null = Wait-Until 'expanded schedule' { (Field $labels.monday) -and (Named $labels.save).Current.IsEnabled }
        $samples.on = Measure-ConnectionSurface "$size-schedule-on"
    }
    Invoke-Button $labels.incoming
    $null = Wait-Until 'pending incoming mode explains when peers can connect' {
        (Get-UiDescription $windowHandle $labels.incoming -Focusable) -ceq $labels.incomingRestart -and
            (Named $labels.save).Current.IsEnabled -and (Named $labels.saveRestart).Current.IsEnabled
    }
    $samples.pending = Measure-ConnectionSurface "$size-incoming-restart" -Restart
    Invoke-Button $labels.incoming
    $null = Wait-Until 'return to outgoing connections' {
        (Get-UiDescription $windowHandle $labels.incoming -Focusable) -ceq $labels.outgoing -and
            -not (Named $labels.saveRestart)
    }
    if ($size -eq 'attached') { Invoke-Button $labels.schedule }
    $null = Wait-Until 'original schedule and inactive save button' {
        -not (Field $labels.monday) -and -not (Named $labels.save).Current.IsEnabled
    }
    $samples.restored = Measure-ConnectionSurface "$size-schedule-restored"
    return $samples
}

function Get-LeadingInk($picture, $box, [bool]$wholeRow) {
    # Sample the left of each rendered line, well away from the switch and
    # any focus outline. Include two pixels of the text's leading gutter.
    $left = [int]$box.left + $(if ($wholeRow) { 4 } else { -2 })
    $right = [Math]::Min([int]$box.right - $(if ($wholeRow) { 52 } else { 0 }), $left + 180)
    $padding = if ($wholeRow) { 3 } else { 0 }
    $top = [int]$box.top + $padding
    $bottom = [int]$box.bottom - $padding
    if ($top -lt 0 -or $bottom -gt $picture.Height -or $left -lt 0 -or $right -gt $picture.Width -or
        $right -le $left -or $bottom -le $top) { return }
    $background = $picture.GetPixel($left, $top)
    $lines = [SettingsInk]::TextLines($picture, $left, $right, $top, $bottom, $background)
    foreach ($line in $lines) {
        if ($line.Height -lt 4) { continue }
        $runs = [SettingsInk]::TextRuns($picture, $line, $background)
        if ($runs.Length) { $runs[0].Left }
    }
}

function Measure-Sidebar($picture, $frame) {
    # The accessible row ends inside the sidebar. Scan the painted background
    # outside the row, independently of the section title and all page fields.
    $samples = @()
    foreach ($key in 'appearance','connection','updates') {
        $row = (Field $labels.$key).Current.BoundingRectangle
        if (-not $row -or $row.IsEmpty) { throw "Missing sidebar row '$key'" }
        $right = [int]($row.Right - $frame.Left)
        $middle = [int](($row.Top + $row.Bottom) / 2 - $frame.Top)
        $x = $right + 2
        $fill = $picture.GetPixel($x, $middle).ToArgb()
        while ($x -lt $right + 24 -and $picture.GetPixel($x, $middle).ToArgb() -eq $fill) { $x++ }
        if ($x -ge $right + 24) { throw "Cannot locate the painted sidebar edge at '$key'" }
        $samples += @{row=$key; hitRight=$right; right=$x; fill=$fill}
    }
    return $samples
}

function Measure-RowHover($idle, $frame, $row, $boundary, $name, $label) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing settings origin' }
    $middle = [int](($row.top + $row.bottom) / 2)
    $x = [int]($frame.Left - $origin.X + ($row.left + $row.right) / 2)
    $y = [int]($frame.Top - $origin.Y + $middle)
    $page = $idle.GetPixel($boundary, $middle).ToArgb()
    $hover = Get-ConnectionStateFrame $idle $row (($y -shl 16) -bor $x)
    try {
        $hover.Save((Join-Path $Work "$name-hover.png"), [Drawing.Imaging.ImageFormat]::Png)
        # The gutter itself must not keep a row highlighted.
        $outside = [int]($frame.Left - $origin.X + $boundary + 1)
        $restored = Get-StableFrame $label (($y -shl 16) -bor $outside) -Resting $idle -Region $row -PendingName "$name-restored"
        try {
            $restored.Save((Join-Path $Work "$name-restored.png"), [Drawing.Imaging.ImageFormat]::Png)
            $states = @(foreach ($bitmap in $idle, $hover, $restored) {
                @{sidebar=$bitmap.GetPixel($boundary - 2, $middle).ToArgb()
                  row=$bitmap.GetPixel([int]$row.left + 4, $middle).ToArgb()
                  gutters=(Test-RowGutters $bitmap $row $page)}
            })
            return @{states=$states; page=$page; edge=(Measure-RowChange $idle $hover $row)}
        } finally { $restored.Dispose() }
    } finally { $hover.Dispose() }
}

function Measure-AlignmentPage([string]$page, [string]$layout) {
    $keys = $labels.pages.$page
    $name = "$layout-$page"
    $compact = $layout.EndsWith('-compact')
    $null = Wait-Until "content of $name" { Named $labels.($keys[0]) }
    $picture = Get-StableFrame $labels.cancel
    try {
        $picture.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        $frame = [SmokeWindow+Rect]::new()
        $client = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
            -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Missing settings frame' }
        $footer = (Named $labels.cancel -Actionable).Current.BoundingRectangle.Top - $frame.Top
        $items = @{}
        $wanted = @{}
        foreach ($key in $keys) { $wanted[$labels.$key] = $key }
        if ($compact) {
            $caption = if ($layout -eq 'attached-compact') { $labels.settings } else { $labels.section }
            $wanted[$caption] = 'toolbar'
        } else { $wanted[$labels.$page] = 'heading' }
        foreach ($node in (Controls)) {
            $text = Label $node
            if (-not $text -or -not $wanted.ContainsKey($text)) { continue }
            $key = $wanted[$text]
            $wholeRow = $key -in $labels.wholeRows
            $box = $node.Current.BoundingRectangle
            if ($box.IsEmpty -or $box.Width -le 0 -or $box.Height -le 0) { continue }
            # Labels and selectors share a name. Read the label, never the
            # right-hand field or the matching button in the navigation rail.
            if (-not $wholeRow -and -not ($key -eq 'toolbar' -and $layout -eq 'detached-compact') -and
                $node.Current.IsKeyboardFocusable) { continue }
            $bounds = @{left=$box.Left - $frame.Left; right=$box.Right - $frame.Left
                        top=$box.Top - $frame.Top; bottom=$box.Bottom - $frame.Top}
            if ($wholeRow -and $box.Width -lt 260) { continue }
            if ($key -eq 'heading' -and $items.heading -and $bounds.left -lt $items.heading.left) { continue }
            if ($key -ne 'toolbar') { $bounds.ink = @(Get-LeadingInk $picture $bounds $wholeRow) }
            $items[$key] = $bounds
        }
        $sample = @{width=$picture.Width; height=$picture.Height; client=@($client.Right, $client.Bottom)
                    footer=$footer; items=$items}
        if (-not $compact) { $sample.sidebar = @(Measure-Sidebar $picture $frame) }
        if (-not $compact -and $page -in 'Windows', 'connection') {
            $key = if ($page -eq 'Windows') { 'close' } else { 'schedule' }
            $sample.hover = Measure-RowHover $picture $frame $items.$key $sample.sidebar[0].right $name $labels.$key
        }
        if ($page -eq 'connection' -and $items.schedule -and
            (-not $compact -or $items.schedule.bottom + 64 -lt $footer - 8)) {
            $sample.dividers = Measure-ScheduleDividers $picture $items.schedule
            $sample.scheduleInk = Measure-ScheduleInk $picture $items.schedule $sample.dividers
        }
        return $sample
    } finally { $picture.Dispose() }
}

function Test-PageAlignment($measurements) {
    $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($Application).ProductVersion
    $labels | Add-Member -NotePropertyName runningVersion -NotePropertyValue "RustTorrent $version"
    foreach ($layout in 'attached', 'attached-compact', 'detached', 'detached-compact') {
        $script:layoutName = $layout
        Write-SettingsStep "Prepare alignment for $layout"
        if ($layout -eq 'detached') {
            Invoke-Button $labels.detach
            $script:windowHandle = Wait-Until 'detached settings' {
                $h = [SmokeWindow]::FindTitle($app.Id, ($labels.settings + ' · RustTorrent'))
                if ($h -ne [IntPtr]::Zero) { $h }
            }
        }
        $frame = [SmokeWindow+Rect]::new()
        $client = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
            -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'No editor to resize' }
        $width, $height = switch ($layout) {
            'attached' { 1120,720 }
            'attached-compact' { 680,470 }
            'detached' { 796,560 }
            'detached-compact' { 510,470 }
        }
        $outerWidth = $width + $frame.Right - $frame.Left - $client.Right
        $outerHeight = $height + $frame.Bottom - $frame.Top - $client.Bottom
        if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, $outerWidth, $outerHeight, $true)) {
            throw "Cannot resize $layout editor"
        }
        $null = Wait-Until "navigation at $layout size" {
            if ($layout.EndsWith('-compact')) { Field $labels.section } else { Named $labels.updates -Actionable }
        }
        $measurements[$layout] = @{}
        foreach ($page in $labels.pages.psobject.Properties.Name) {
            Open-Section $labels.$page
            $measurements[$layout][$page] = Measure-AlignmentPage $page $layout
        }
    }
    Invoke-Button $labels.cancel
}

function Open-Section($name) {
    Write-SettingsStep "Open settings section '$name'"
    $compact = Field $labels.section
    if ($compact) {
        Invoke-Button $labels.section
    }
    Invoke-Button $name
    if ($compact) {
        $null = Wait-Until 'settings section list closed' { -not (Named $labels.updates) }
    }
}

function Test-ConnectionSearch {
    Enter-SearchText $labels.search 'dht'
    $label = "$($labels.incoming) · $($labels.connection)"
    $hit = Wait-Until 'incoming connection setting in the search results' { Field $label }
    $hit.SetFocus()
    $null = Wait-Until 'search result focused' { (Field $label).Current.HasKeyboardFocus }
    $picture = Get-StableFrame $label
    try {
        $frame = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Missing settings window' }
        $r = (Field $label).Current.BoundingRectangle
        $row = @{left=$r.Left - $frame.Left; right=$r.Right - $frame.Left; top=$r.Top - $frame.Top; bottom=$r.Bottom - $frame.Top}
        $ink = Measure-RowInk $picture $row
        $page = $picture.GetPixel([int]$row.left - 4, [int]$row.top + 6).ToArgb()
        $gutters = Test-RowGutters $picture $row $page
        $picture.Save((Join-Path $Work 'compact-connection-search.png'), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $picture.Dispose() }
    Test-SearchReturn 'dht' $label $labels.incoming
    return @{row=$row; ink=$ink; gutters=$gutters}
}

function Test-SearchReturn($query, $result, $setting) {
    Write-SettingsStep "Return to search and reopen '$setting'"
    Invoke-Button $result
    $null = Wait-Until "search opens '$setting'" { (Field $setting).Current.HasKeyboardFocus -and -not (Field $result) }
    Invoke-Modified 18 {
        # Extended Left (the unextended scan code belongs to the numeric keypad).
        $bits = 0x01000001 -bor ([SmokeWindow]::MapVirtualKey(0x25, 0) -shl 16)
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]0x25, [IntPtr]$bits)
        try {
            $null = Wait-Until 'Alt+Left restores the search and its focus' {
                $edit = Field $labels.search
                $edit.Current.HasKeyboardFocus -and (Field $result) -and
                    $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq $query
            }
        } finally {
            [void][SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]0x25, [IntPtr]($bits -bor 0xc0000000))
        }
    }
    [TrackerText]::Press($windowHandle, 0x0d)
    $null = Wait-Until "Enter reopens '$setting'" { (Field $setting).Current.HasKeyboardFocus }
}

function Test-NotificationSearch {
    Open-Section 'Windows'
    Invoke-Button $labels.alerts
    $null = Wait-Until 'transfer names unavailable when notifications are off' {
        $names = Named $labels.names -Actionable
        $names -and -not $names.Current.IsEnabled
    }
    $query = if ($Language -eq 'es') { 'avisos' } else { 'notifications' }
    $hit = $labels.names + ' · Windows'
    foreach ($state in 'off', 'on') {
        Write-SettingsStep "Open notification search result with alerts $state"
        Enter-SearchText $labels.search $query
        Invoke-Button $hit
        $expected = if ($state -eq 'off') { $labels.alerts } else { $labels.names }
        $null = Wait-Until "focus returns to '$expected'" { (Field $expected).Current.HasKeyboardFocus }
        if ($state -eq 'on') { break }
        $names = Named $labels.names -Actionable
        if ($names.Current.IsEnabled -or (Get-UiDescription $windowHandle $labels.alerts -Focusable) -cne $labels.namesHelp) {
            throw 'Opening the result must explain the prerequisite and keep the dependent switch disabled'
        }
        $originalNames = $names.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
        $frame = Get-StableFrame $labels.alerts
        try {
            $parent = (Field $labels.alerts).Current.BoundingRectangle
            $child = (Named $labels.names -Actionable).Current.BoundingRectangle
            $section = (Field $labels.section).Current.BoundingRectangle
            $footer = (Named $labels.save -Actionable).Current.BoundingRectangle
            if ($parent.Top -le $section.Bottom -or $child.Bottom -gt $footer.Top - 6) {
                throw "The searched notification settings do not fit between the section and footer: $parent, $child"
            }
            $frame.Save((Join-Path $Work 'minimum-notification-prerequisite.png'), [Drawing.Imaging.ImageFormat]::Png)
        } finally { $frame.Dispose() }
        [TrackerText]::Press($windowHandle, 0x20)
        $null = Wait-Until 'Space on the focused prerequisite enables transfer names' { (Field $labels.names).Current.IsEnabled }
        [TrackerText]::Press($windowHandle, 0x09)
        $null = Wait-Until 'Tab moves directly to transfer names' { (Field $labels.names).Current.HasKeyboardFocus }
        if ((Field $labels.names).GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -ne $originalNames) {
            throw 'Enabling notifications changed whether they include transfer names'
        }
    }
}

function Test-QueueEditOrder($focusedText, $writer, $rangeWriter) {
    Write-SettingsStep 'Mix an edited digit and a spinner step before the field repaints'
    # Each pair uses the same starting selection. An arrow after the digit
    # steps the newly typed value. An arrow before it steps the old one.
    $cases = @(
        @{ start='17'; from=0; digit='2'; key=0x26; arrowFirst=$false; expected='3' },
        @{ start='17'; from=0; digit='2'; key=0x26; arrowFirst=$true;  expected='2' },
        @{ start='17'; from=0; digit='2'; key=0x28; arrowFirst=$false; expected='1' },
        @{ start='17'; from=0; digit='2'; key=0x28; arrowFirst=$true;  expected='2' },
        @{ start='17'; from=1; digit='2'; key=0x26; arrowFirst=$true;  expected='12' },
        # Leave the result of this pair in the field for Save and reopen below.
        @{ start='12'; from=1; digit='6'; key=0x26; arrowFirst=$false; expected='17' }
    )
    foreach ($c in $cases) {
        $writer.SetValue($c.start)
        $null = Wait-Until 'queue limit is ready for the paired key events' {
            (& $focusedText).DocumentRange.GetText(-1) -ceq $c.start
        }
        $selection = (& $focusedText).DocumentRange
        [void]$selection.MoveEndpointByUnit([Windows.Automation.Text.TextPatternRangeEndpoint]::Start,
                                            [Windows.Automation.Text.TextUnit]::Character, $c.from)
        $selection.Select()
        $null = Wait-Until 'Windows selected the digits to replace' {
            (& $focusedText).GetSelection()[0].GetText(-1) -ceq $c.start.Substring($c.from)
        }
        if ($c.arrowFirst) { [TrackerText]::Press($windowHandle, $c.key) }
        [TrackerText]::Type($windowHandle, $c.digit)
        if (-not $c.arrowFirst) { [TrackerText]::Press($windowHandle, $c.key) }
        try {
            $null = Wait-Until "paired events leave $($c.expected) in the focused queue limit" {
                $edit = & $focusedText
                $edit -and $edit.DocumentRange.GetText(-1) -ceq $c.expected -and
                    $rangeWriter.Current.Value -eq [int]$c.expected
            }
        } catch {
            $frame = Get-StableFrame $labels.queueLimit
            try { $frame.Save((Join-Path $Work 'queue-limit-step-failed.png'),[Drawing.Imaging.ImageFormat]::Png) }
            finally { $frame.Dispose() }
            $value = $rangeWriter.Current.Value
            throw "Started at $($c.start), selection from $($c.from), digit $($c.digit), key $($c.key), arrow first=$($c.arrowFirst). Expected $($c.expected), got $value."
        }
    }
}

function Test-QueueLimit {
    Open-Section $labels.downloads
    Write-SettingsStep 'Tab to the queue limit and check numeric typing'
    $previous = Wait-Until 'download destination button before the queue limit' { Field $labels.changeFolder }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    $previous.SetFocus()
    $null = Wait-Until 'download destination button has keyboard focus' { (Field $labels.changeFolder).Current.HasKeyboardFocus }
    [TrackerText]::Press($windowHandle, 9)
    $focusedText = {
        $edit = Field $labels.queueLimit
        $text = $null
        if ($edit -and $edit.Current.HasKeyboardFocus -and
            $edit.TryGetCurrentPattern([Windows.Automation.TextPattern]::Pattern, [ref]$text)) {
            return $text
        }
    }
    $editor = Wait-Until 'Tab enters the editable queue limit' $focusedText
    $original = $editor.DocumentRange.GetText(-1)
    Write-SettingsStep 'Set the queue limit through the Windows text and numeric patterns'
    $field = Field $labels.queueLimit
    $writer = $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
    $rangeWriter = $field.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
    $writer.SetValue('00017')
    $null = Wait-Until 'ValuePattern keeps the entered digits and RangeValue reports seventeen' {
        (& $focusedText).DocumentRange.GetText(-1) -ceq '00017' -and $rangeWriter.Current.Value -eq 17
    }
    (& $focusedText).DocumentRange.Select()
    foreach ($invalid in '2x3', '65536') {
        $writer.SetValue($invalid)
        $frame = Get-StableFrame $labels.queueLimit
        try {
            $text = & $focusedText
            if ($text.DocumentRange.GetText(-1) -cne '00017' -or
                $text.GetSelection()[0].GetText(-1) -cne '00017' -or $rangeWriter.Current.Value -ne 17) {
                throw "ValuePattern changed the queue limit or its selection for '$invalid'"
            }
        } finally { $frame.Dispose() }
    }
    $writer.SetValue('')
    $null = Wait-Until 'clearing the accessible draft preserves the queue limit' {
        (& $focusedText).DocumentRange.GetText(-1) -ceq '' -and $rangeWriter.Current.Value -eq 17
    }
    $rangeWriter.SetValue([double]::Parse($original))
    $null = Wait-Until 'RangeValue restores the number in the editable field' {
        (& $focusedText).DocumentRange.GetText(-1) -ceq $original
    }
    [TrackerText]::Type($windowHandle, 'abc')
    $frame = Get-StableFrame $labels.queueLimit
    try {
        if ((& $focusedText).DocumentRange.GetText(-1) -cne $original) {
            throw 'The queue limit displayed letters typed into its number field'
        }
    } finally { $frame.Dispose() }
    (& $focusedText).DocumentRange.Select()
    [TrackerText]::Type($windowHandle, '17')
    $null = Wait-Until 'typing a valid queue limit replaces the selected text' {
        (& $focusedText).DocumentRange.GetText(-1) -ceq '17'
    }
    (& $focusedText).DocumentRange.Select()
    [TrackerText]::Type($windowHandle, '00017')
    $null = Wait-Until 'the five-digit draft retains its spelling' {
        (& $focusedText).DocumentRange.GetText(-1) -ceq '00017'
    }
    [TrackerText]::Type($windowHandle, '8')
    $frame = Get-StableFrame $labels.queueLimit
    try {
        if ((& $focusedText).DocumentRange.GetText(-1) -cne '00017') {
            throw 'Typing a sixth digit changed the five-digit queue draft'
        }
    } finally { $frame.Dispose() }
    Write-SettingsStep 'Replace the final digit at the queue limit with two consecutive keystrokes'
    foreach ($keys in '94', '49') {
        (& $focusedText).DocumentRange.Select()
        [TrackerText]::Type($windowHandle, '65535')
        $null = Wait-Until 'maximum queue limit is ready to edit' {
            (& $focusedText).DocumentRange.GetText(-1) -ceq '65535'
        }
        $last = (& $focusedText).DocumentRange
        [void]$last.MoveEndpointByUnit([Windows.Automation.Text.TextPatternRangeEndpoint]::Start,
                                       [Windows.Automation.Text.TextUnit]::Character, 4)
        $last.Select()
        $null = Wait-Until 'only the final five is selected' {
            (& $focusedText).GetSelection()[0].GetText(-1) -ceq '5'
        }
        # Winit treats WM_CHARs under one keydown as one insertion. Queue two
        # separate key events without waiting for a repaint between them.
        foreach ($key in $keys.ToCharArray()) { [TrackerText]::Type($windowHandle, [string]$key) }
        $settled = Get-StableFrame $labels.queueLimit
        try {
            $actual = (& $focusedText).DocumentRange.GetText(-1)
            if ($actual -cne '65534') {
                $settled.Save((Join-Path $Work "queue-limit-$keys-failed.png"), [Drawing.Imaging.ImageFormat]::Png)
                throw "Replacing the final digit of 65535 with consecutive keys $keys left '$actual', expected '65534'"
            }
            if ($keys -ceq '94') {
                $settled.Save((Join-Path $Work 'queue-limit-correction.png'), [Drawing.Imaging.ImageFormat]::Png)
            }
        } finally { $settled.Dispose() }
    }
    (& $focusedText).DocumentRange.Select()
    [TrackerText]::Type($windowHandle, '17')
    $null = Wait-Until 'the queue draft can be replaced after a rejected digit' {
        (& $focusedText).DocumentRange.GetText(-1) -ceq '17'
    }
    if ($DisposableClipboard) {
        Write-SettingsStep 'Check valid and rejected clipboard entries in the queue limit'
        # Desktops in the same Windows station share a clipboard. Run this
        # branch only on a runner whose clipboard belongs to the test.
        Add-Type -AssemblyName System.Windows.Forms
        (& $focusedText).DocumentRange.Select()
        foreach ($sample in 'palabra', '2x3', (('0' * 4096) + '1'), '23') {
            [Windows.Forms.Clipboard]::SetText($sample)
            Invoke-Modified 17 {
                [SelectionModifier]::ModifierEvent($windowHandle, 0x56, $true)
                [SelectionModifier]::ModifierEvent($windowHandle, 0x56, $false)
                Start-Sleep -Milliseconds 220
            }
            $expected = if ($sample -eq '23') { '23' } else { '17' }
            $null = Wait-Until "native paste leaves the queue limit at $expected" {
                (& $focusedText).DocumentRange.GetText(-1) -ceq $expected
            }
            if ($sample -ne '23' -and (& $focusedText).GetSelection()[0].GetText(-1) -cne '17') {
                throw 'Rejected clipboard text discarded the selected number'
            }
        }
        (& $focusedText).DocumentRange.Select()
        [TrackerText]::Type($windowHandle, '17')
        $null = Wait-Until 'queue limit restored after a valid paste' { (& $focusedText).DocumentRange.GetText(-1) -ceq '17' }
    }
    Test-QueueEditOrder $focusedText $writer $rangeWriter
    $picture = Get-StableFrame $labels.queueLimit
    try {
        $picture.Save((Join-Path $Work 'queue-limit-17.png'), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $picture.Dispose() }
    Write-SettingsStep 'Commit the queue limit of 17 and verify it on disk'
    [TrackerText]::Press($windowHandle, 9)
    $null = Wait-Until 'Tab commits the queue limit and moves on' {
        (Field $labels.defaultPaused).Current.HasKeyboardFocus -and (Named $labels.save).Current.IsEnabled
    }
    Invoke-Button $labels.save
    if ($windowHandle -eq $manager) {
        $null = Wait-Until 'queue setting saved and editor closed' { -not (Field $labels.queueLimit) }
    } else {
        $null = Wait-Until 'detached editor closed after saving the queue limit' { -not [SmokeWindow]::IsWindowVisible($windowHandle) }
        $windowHandle = $manager
    }
    $policy = Join-Path $Work 'profile/session/download-queue.json'
    $null = Wait-Until 'the private session persisted the queue limit on disk' {
        (Test-Path -LiteralPath $policy) -and (Get-Content -Raw -LiteralPath $policy | ConvertFrom-Json).limit -eq 17
    }
    Write-SettingsStep 'Reopen the saved queue limit and restore unlimited downloads'
    Invoke-Button $labels.settings
    if (-not (Field $labels.queueLimit)) { Open-Section $labels.downloads }
    $range = [Windows.Automation.RangeValuePattern]::Pattern
    $null = Wait-Until 'saved number of simultaneous downloads reopens as seventeen' {
        $field = Field $labels.queueLimit
        $value = $null
        $field -and $field.TryGetCurrentPattern($range, [ref]$value) -and $value.Current.Value -eq 17
    }
    Write-SettingsStep 'Edit the restored queue limit in compact detached Settings'
    Invoke-Button $labels.detach
    $windowHandle = Wait-Until 'separate Settings window for the saved queue limit' {
        $handle = [SmokeWindow]::FindTitle($app.Id, ($labels.settings + ' · RustTorrent'))
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, 520, 450, $true)) { throw 'Resize failed' }
    $null = Wait-Until 'compact Downloads section and folder control' {
        (Named $labels.section) -and (Field $labels.changeFolder)
    }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    (Field $labels.changeFolder).SetFocus()
    $null = Wait-Until 'destination button focused in the reopened editor' { (Field $labels.changeFolder).Current.HasKeyboardFocus }
    [TrackerText]::Press($windowHandle, 9)
    $null = Wait-Until 'queue limit can be edited again' $focusedText
    $picture = Get-StableFrame $labels.queueLimit
    try {
        if ((& $focusedText).DocumentRange.GetText(-1) -cne '17') {
            throw 'The detached queue editor lost the saved value'
        }
        $picture.Save((Join-Path $Work 'queue-limit-17-detached.png'), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $picture.Dispose() }
    Write-SettingsStep 'Check the six key pairs in detached Settings'
    $field = Field $labels.queueLimit
    $writer = $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
    $rangeWriter = $field.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
    Test-QueueEditOrder $focusedText $writer $rangeWriter
    (& $focusedText).DocumentRange.Select()
    [TrackerText]::Type($windowHandle, '0')
    $null = Wait-Until 'zero replaces the previous queue limit' { (& $focusedText).DocumentRange.GetText(-1) -ceq '0' }
    [TrackerText]::Press($windowHandle, 9)
    $null = Wait-Until 'zero removes the simultaneous download limit' {
        $field = Field $labels.queueLimit
        $value = $null
        $field -and $field.TryGetCurrentPattern($range, [ref]$value) -and $value.Current.Value -eq 0 -and (Named $labels.save).Current.IsEnabled
    }
    Invoke-Button $labels.save
    $null = Wait-Until 'unlimited downloads persisted on disk' {
        (Get-Content -Raw -LiteralPath $policy | ConvertFrom-Json).limit -eq 0
    }
}

function Test-Playback($size) {
    $control = Wait-Until 'playback seek selector' { Field $labels.seek }
    if ((Get-UiDescription $windowHandle $labels.seek -Focusable) -cne $labels.seekHelp) {
        throw 'Missing accessible seek interval description'
    }
    $control.SetFocus()
    $null = Wait-Until 'keyboard focus on seek selector' { (Field $labels.seek).Current.HasKeyboardFocus }
    [TrackerText]::Press($windowHandle, 0x0d)
    $null = Wait-Until 'keyboard opened seek interval choices' { Named '15 s' }
    $picture = Get-StableFrame '15 s'
    try {
        $field = $control.Current.BoundingRectangle
        $frame = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Missing settings window' }
        foreach ($name in '5 s', '10 s', '15 s', '30 s') {
            $option = (Field $name).Current.BoundingRectangle
            if (-not $option -or [Math]::Abs($option.Height - $field.Height) -gt 1 -or
                    $option.Width -lt $field.Width - 24) {
                throw "The '$name' option does not fill a complete selector row ($option, selector $field)"
            }
            $left = [int]($option.Left - $frame.Left + 4)
            $right = [int]($option.Right - $frame.Left - 4)
            $top = [int]($option.Top - $frame.Top + 4)
            $bottom = [int]($option.Bottom - $frame.Top - 4)
            $low, $high = [SettingsInk]::Columns($picture, $left, $right, $top, $bottom)
            $column = 0
            while ($column -lt $high.Length -and $high[$column] -eq 0) { $column++ }
            $inset = $left + $column + $frame.Left - $field.Left
            if ([Math]::Abs($inset - 16) -gt 3) { throw "The '$name' menu text starts $inset px from the selector edge" }
        }
        $picture.Save((Join-Path $Work "$size-playback-options.png"), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $picture.Dispose() }
    Invoke-Button '15 s'
    $null = Wait-Until 'edited playback draft' { (Named $labels.save).Current.IsEnabled }
    if (-not (Named '10 s')) { Invoke-Button $labels.seek }
    Invoke-Button '10 s'
    $null = Wait-Until 'restored playback draft' { -not (Named $labels.save).Current.IsEnabled }
    if (Named '15 s') {
        [TrackerText]::Press($windowHandle, 0x1b)
        $null = Wait-Until 'closed playback choices' { -not (Named '15 s') }
    }
}

function Test-FileSelectionHelp {
    Open-Section $labels.downloads
    $field = Wait-Until 'file selection preference' { Field $labels.initialFiles }
    $field.SetFocus()
    Invoke-Button $labels.initialFiles
    Invoke-Button $labels.audioFiles
    $null = Wait-Until 'file selection menu closes and exposes the new explanation' {
        -not (Named $labels.allFiles) -and
            (Get-UiDescription $windowHandle $labels.initialFiles -Focusable) -ceq $labels.fileFallback
    }
    $null = Wait-Until 'file selection and its full explanation clear the footer' {
        $help = (Named $labels.fileFallback).Current.BoundingRectangle
        $selector = (Field $labels.initialFiles).Current.BoundingRectangle
        $footer = (Named $labels.save).Current.BoundingRectangle
        $help -and $selector -and $footer -and -not $help.IsEmpty -and -not $selector.IsEmpty -and
            [Math]::Max($help.Bottom, $selector.Bottom) -le $footer.Top - 12
    }
    $picture = Get-StableFrame $labels.initialFiles
    try {
        $title = (Controls) | Where-Object { (Label $_) -ceq $labels.initialFiles -and -not $_.Current.IsKeyboardFocusable } | Select-Object -First 1
        $help = (Named $labels.fileFallback).Current.BoundingRectangle
        $caption = $title.Current.BoundingRectangle
        $navigation = (Field $labels.section).Current.BoundingRectangle
        if ($help.IsEmpty -or $caption.IsEmpty -or [Math]::Abs($help.Left - $caption.Left) -gt 2 -or
                $help.Top -lt $caption.Bottom -or $help.Top -gt $caption.Bottom + 6) {
            throw 'The file selection fallback is detached from its label'
        }
        if ($caption.Top -lt $navigation.Bottom + 8) { throw 'The file selection title is clipped above the viewport' }
        $picture.Save((Join-Path $Work 'compact-download-selection.png'), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $picture.Dispose() }
    Invoke-Button $labels.initialFiles
    Invoke-Button $labels.allFiles
    $null = Wait-Until 'default file selection closes the menu and clears its explanation' {
        -not (Named $labels.audioFiles) -and -not (Named $labels.fileFallback) -and -not (Named $labels.save).Current.IsEnabled
    }
}

function Scroll-Page([int]$direction, [int]$ticks = 8) {
    $client = [SmokeWindow+Rect]::new()
    $point = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Settings client is unavailable' }
    $point.X = [int]($client.Right * 0.72)
    $point.Y = [int]($client.Bottom * 0.62)
    $clientPosition = ($point.Y -shl 16) -bor ($point.X -band 65535)
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$point)) { throw 'Missing settings origin' }
    $screenPosition = ($point.Y -shl 16) -bor ($point.X -band 65535)
    # On the unshown desktop Windows never moves a physical pointer into the client.
    # Alternate coordinates so winit registers a fresh move before each wheel tick.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    if ($ticks -eq 1) {
        # Give winit a pointer location inside the viewport on the preceding
        # frame, as it would have before a physical mouse wheel event.
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]($clientPosition + 1))
        Start-Sleep -Milliseconds 100
    }
    for ($step = 0; $step -lt $ticks; $step++) {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]($clientPosition + $step % 2))
        [void][SmokeWindow]::PostMessage($windowHandle, 0x020A, [IntPtr](($direction * 120) -shl 16), [IntPtr]$screenPosition)
        Start-Sleep -Milliseconds 35
    }
    Start-Sleep -Milliseconds 650
}

function Tab-ToLastAction($measurements) {
    (Field $labels.close).SetFocus()
    $null = Wait-Until 'first Windows switch focused' { (Field $labels.close).Current.HasKeyboardFocus }
    foreach ($key in 'startup', 'alerts', 'names', 'manage', 'defaults') {
        [TrackerText]::Press($windowHandle, 9)
        $null = Wait-Until "tab focus on '$($labels.$key)'" { (Field $labels.$key).Current.HasKeyboardFocus }
        if ($key -eq 'names') {
            Start-Sleep -Milliseconds 650
            $measurements['minimum-notifications'] = Measure-Page 'minimum-notifications'
        }
    }
    Start-Sleep -Milliseconds 650
}

$result = 1
try {
    Write-SettingsStep 'Launch RustTorrent with a temporary profile'
    $profileDir = New-Item -ItemType Directory -Path (Join-Path $Work 'profile')
    [IO.File]::WriteAllText((Join-Path $profileDir 'language.json'), (ConvertTo-Json $Language))
    [IO.File]::WriteAllText((Join-Path $profileDir 'library-view.json'), (@{theme=$Theme} | ConvertTo-Json))
    [IO.File]::WriteAllText((Join-Path $profileDir 'native-updates.json'), '{"check":false,"install":false}')
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    if ($Alignment) {
        foreach ($name in @($start.EnvironmentVariables.Keys)) {
            if ($name -like 'RUSTTORRENT_*') { $start.EnvironmentVariables.Remove($name) }
        }
        $start.EnvironmentVariables['RUSTTORRENT_DISABLE_USAGE'] = '1'
        $start.EnvironmentVariables['RUSTTORRENT_QA'] = '1'
    }
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir.FullName
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'library' {
        $h = [SmokeWindow]::FindTitle($app.Id, 'RustTorrent')
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    $manager = $windowHandle
    $layoutName = 'attached'
    Write-SettingsStep 'Open settings from the manager'
    Invoke-Button $labels.settings
    $null = Wait-Until 'search in the attached settings dialog' { Field $labels.search }
    if ($Alignment) {
        $measurements = [ordered]@{}
        Test-PageAlignment $measurements
        exit 0
    }
    if (-not ($ConnectionOnly -or $Quick)) {
        # A delayed WM_CHAR burst can lose its prefix when winit finishes
        # the preceding keystroke. Verify each ordinary key as it arrives.
        $query = $labels.playback.ToLowerInvariant().Normalize([Text.NormalizationForm]::FormD) -replace '\p{Mn}', ''
        Enter-SearchText $labels.search $query
        Test-SearchReturn $query "$($labels.framing) · $($labels.playback)" $labels.framing
    }
    Open-Section $labels.connection
    $null = Wait-Until 'attached settings schedule' { Field $labels.schedule }
    $attached = Get-StableFrame $labels.schedule
    try { $attached.Save((Join-Path $Work 'attached-connection.png'), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $attached.Dispose() }
    $peerRow = (Field $labels.incoming).Current.BoundingRectangle
    $footer = (Named $labels.save).Current.BoundingRectangle
    if ($peerRow.IsEmpty -or $footer.IsEmpty -or $peerRow.Bottom -gt $footer.Top - 8) {
        throw 'The attached Connection dialog must show the entire peer setting above its footer at the default window size'
    }
    $measurements = [ordered]@{}
    $measurements['attached-fit'] = Test-ConnectionFit 'attached'
    if (-not ($ConnectionOnly -or $Quick)) {
        $measurements['attached-connection-highlight'] = Test-ConnectionHighlight 'attached'
    }
    $measurements['attached-compact'] = Test-CompactAttached $measurements['attached-fit'].off
    $layoutName = 'detached'
    Write-SettingsStep 'Open settings in its own window'
    Invoke-Button $labels.detach
    $windowHandle = Wait-Until 'detached settings' {
        $h = [SmokeWindow]::FindTitle($app.Id, ($labels.settings + ' · RustTorrent'))
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    $null = Wait-Until 'settings navigation' { (Named $labels.section) -or (Named $labels.updates) }
    if ($ConnectionOnly -or $Quick) {
        $layoutName = 'compact-short'
        if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, 520, 450, $true)) { throw 'Resize failed' }
        $null = Wait-Until 'compact connection' { (Field $labels.section) -and (Field $labels.incoming) }
        $measurements['compact-short-fit'] = Test-ConnectionFit $layoutName
        $layoutName = 'minimum'
        if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, 526, 359, $true)) { throw 'Resize failed' }
        $measurements['minimum-choices'] = Test-SectionChoices $layoutName
        if ($ConnectionOnly) { exit 0 }
    }
    Open-Section 'Windows'
    $null = Wait-Until 'Windows settings' { Named $labels.close }
    $descriptions = @{close=$labels.closeHelp; startup=$labels.startupHelp; manage=$labels.manageHelp; defaults=$labels.types}
    foreach ($setting in $descriptions.Keys) {
        $expected = $descriptions[$setting]
        $hint = Get-UiDescription $windowHandle $labels.$setting
        if ($hint -cne $expected) { throw "Missing accessible help for '$($labels.$setting)': $hint" }
    }
    $sizes = if ($Quick) { 'minimum' } else { 'normal', 'compact', 'compact-short', 'minimum' }
    foreach ($size in $sizes) {
        $layoutName = $size
        Write-SettingsStep 'Check detached editor at this size'
        if ($size -ne 'normal') {
            $width, $height = switch ($size) {
                'compact' { 520, 480 }
                'compact-short' { 520, 450 }
                'minimum' { 526, 359 }
            }
            if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, $width, $height, $true)) { throw 'Resize failed' }
            $null = Wait-Until 'compact navigation' { Named $labels.section }
            Scroll-Page 1
        }
        if ($size -eq 'compact-short') {
            $frame = [SmokeWindow+Rect]::new()
            if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
                ($frame.Right - $frame.Left) -ne $width -or ($frame.Bottom - $frame.Top) -ne $height) {
                throw 'The detached Connection sample needs an actual 520 by 450 Windows frame'
            }
            $measurements["$size-connection-highlight"] = Test-ConnectionHighlight $size
            Test-RateFocus $measurements["$size-connection-highlight"].profile
            $measurements["$size-fit"] = Test-ConnectionFit $size
            $divider = $measurements["$size-connection-highlight"].footerDivider
            if ($divider - $measurements["$size-fit"].pending.incoming.bottom -lt 7) {
                throw 'The pending connection help reaches the fixed footer'
            }
            Open-Section 'Windows'
            $null = Wait-Until 'return to Windows settings' { Named $labels.close }
            continue
        }
        if ($size -eq 'minimum') {
            # On an isolated desktop the resized window can still be inactive.
            # Establish keyboard focus before the reference capture. The check
            # then measures one wheel tick, independently of window activation.
            (Field $labels.close).SetFocus()
            $null = Wait-Until 'first Windows switch focused before wheel' {
                (Field $labels.close).Current.HasKeyboardFocus
            }
        }
        $measurements["$size-top"] = Measure-Page "$size-top"
        if ($size -eq 'minimum') {
            Scroll-Page -1 -ticks 1
            $measurements['minimum-step'] = Measure-Page 'minimum-step'
        }
        Scroll-Page -1
        if ($size -eq 'minimum') {
            # A wheel burst may stop short when the unshown desktop coalesces messages.
            # Finish the scroll before measuring the last shortcut against the pinned footer.
            $null = Wait-Until 'last Windows shortcut fully above the footer after scrolling' {
                $last = (Field $labels.defaults).Current.BoundingRectangle
                $footer = (Named $labels.save).Current.BoundingRectangle
                if (-not $last.IsEmpty -and $last.Bottom -le $footer.Top - 8) { return $true }
                Scroll-Page -1
                return $false
            }
        }
        $measurements["$size-bottom"] = Measure-Page "$size-bottom"
        if ($size -eq 'minimum') {
            Scroll-Page 1
            Tab-ToLastAction $measurements
            $measurements['minimum-keyboard'] = Measure-Page 'minimum-keyboard'
            if ($Quick) { exit 0 }
            $measurements["$size-connection-highlight"] = Test-ConnectionHighlight $size
            $measurements['minimum-choices'] = Test-SectionChoices $size
            Test-NotificationSearch
            break
        }
        Open-Section $labels.playback
        $null = Wait-Until 'playback settings' { Field $labels.seek }
        $measurements["$size-playback"] = Measure-Page "$size-playback"
        Test-Playback $size
        $measurements["$size-connection-highlight"] = Test-ConnectionHighlight $size
        if ($size -eq 'compact') {
            $measurements['compact-search'] = Test-ConnectionSearch
            Test-FileSelectionHelp
        }
        Open-Section 'Windows'
        $null = Wait-Until 'return to Windows settings' { Named $labels.close }
    }
    # Discard a real change in the separate window, then save it from the manager.
    $layoutName = 'speed limit persistence'
    Open-Section $labels.connection
    Scroll-Page 1
    $range = [Windows.Automation.RangeValuePattern]::Pattern
    $before = (Field $labels.download).GetCurrentPattern($range).Current.Value
    $changed = if ($before -eq 384) { 512 } else { 384 }
    Set-ScheduleRate $labels.download $changed
    Invoke-Button $labels.cancel
    $windowHandle = $manager
    foreach ($expected in $before, $changed) {
        Write-SettingsStep "Reopen the editor and check the speed limit of $expected KiB/s"
        Invoke-Button $labels.settings
        if (-not (Field $labels.schedule)) { Open-Section $labels.connection }
        $null = Wait-Until "reopened speed limit of $expected KiB/s" {
            $field = Field $labels.download
            $field -and $field.GetCurrentPattern($range).Current.Value -eq $expected
        }
        if ($expected -eq $before) {
            Set-ScheduleRate $labels.download $changed
            Invoke-Button $labels.save
            $null = Wait-Until 'saved settings close' { -not (Field $labels.schedule) }
        }
    }
    $layoutName = 'queue limit persistence'
    Test-QueueLimit
    Write-SettingsStep 'Verified unlimited downloads on disk'
    $result = 0
} catch {
    $report = Join-Path $Work 'error.txt'
    (($_ | Out-String) + $_.ScriptStackTrace) | Set-Content -LiteralPath $report -Encoding UTF8
    # Save the original assertion before asking the failing UIA provider for its tree.
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { (((Controls) | ForEach-Object { Label $_ }) -join ' | ') | Add-Content -LiteralPath $report -Encoding UTF8 } catch {}
    }
} finally {
    if ($measurements) {
        $measurements | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath (Join-Path $Work 'layout.json') -Encoding UTF8
    }
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
