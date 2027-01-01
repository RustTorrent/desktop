# Loaded only by the optional layout smoke on the private Windows desktop.
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
public static class PickerCaption {
    static bool[,] Glyphs(Bitmap image, Rectangle row) {
        int width = row.Width - 64, height = row.Height / 2 - 3;
        var mask = new bool[width, height];
        for (int y = 0; y < height; y++) {
            int sy = row.Top + row.Height / 2 + y;
            Color bg = image.GetPixel(row.Left + 6, sy);
            for (int x = 0; x < width; x++) {
                Color ink = image.GetPixel(row.Left + 44 + x, sy);
                mask[x,y] = Math.Abs(ink.R-bg.R) + Math.Abs(ink.G-bg.G) + Math.Abs(ink.B-bg.B) > 156;
            }
        }
        return mask;
    }
    public static int Difference(Bitmap image, Rectangle first, Rectangle second) {
        var a = Glyphs(image, first);
        var b = Glyphs(image, second);
        int best = int.MaxValue;
        int w = Math.Min(a.GetLength(0), b.GetLength(0)), h = Math.Min(a.GetLength(1), b.GetLength(1));
        // Fractional row heights may shift the baseline by one device pixel.
        for (int dy = -1; dy <= 1; dy++) {
            int diff = 0;
            for (int y = 1; y < h-1; y++)
                for (int x = 0; x < w; x++)
                    if (a[x,y] != b[x,y+dy]) diff++;
            best = Math.Min(best, diff);
        }
        return best;
    }
}
'@

function Picker-Key([int]$key) {
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16)
    if ($key -ge 0x21 -and $key -le 0x28) { $bits = $bits -bor (1 -shl 24) }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)
    Start-Sleep -Milliseconds 70
    [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000))
}

function Focus-ByKey([int]$key, [string]$name) {
    Picker-Key $key
    $null = Wait-Until "keyboard focus on '$name'" { (Named $name -Actionable).Current.HasKeyboardFocus }
}

function Focus-PickerSearch {
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    $null = Wait-Until 'keyboard focus in the media search field' {
        $field = Named $labels.search
        if ($field.Current.HasKeyboardFocus) { return $true }
        if ($field) { $field.SetFocus() }
        return $false
    }
}

function Resize-Picker([int]$width, [int]$height) {
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 20, 28, $width, $height, $true)) { throw 'Could not resize the picker' }
    $null = Wait-Until "native frame at $width x $height" {
        $rect = [SmokeWindow+Rect]::new()
        [SmokeWindow]::GetWindowRect($windowHandle, [ref]$rect) -and
            ($rect.Right - $rect.Left -eq $width) -and ($rect.Bottom - $rect.Top -eq $height)
    }
    Start-Sleep -Milliseconds 160
}

function Relative-Rect($node, $outer) {
    $r = $node.Current.BoundingRectangle
    if ($r.IsEmpty) { return }
    [Drawing.Rectangle]::FromLTRB([int]($r.Left - $outer.Left), [int]($r.Top - $outer.Top),
        [int]($r.Right - $outer.Left), [int]($r.Bottom - $outer.Top))
}

function Painted-Focus($frame, $rect) {
    $hits = 0
    foreach ($step in 1..7) {
        $y = $rect.Top + [int]($rect.Height * $step / 8)
        foreach ($x in $rect.Left..($rect.Left + 2)) {
            $pixel = $frame.GetPixel($x, $y)
            if ($pixel.R -gt $pixel.G + 40 -and $pixel.R -gt $pixel.B + 50) { $hits++; break }
        }
    }
    return $hits -ge 5
}

function List-Borders($frame, [int]$left, [int]$right, [int]$afterSearch, [int]$beforeClose) {
    $a = $left + 7
    $b = [int](($left + $right) / 2)
    $top = 0
    for ($y = $afterSearch + 1; $y -lt $beforeClose; $y++) {
        $ink = $frame.GetPixel($a, $y).ToArgb()
        if ($ink -eq $frame.GetPixel($a, $y - 1).ToArgb() -or
            $ink -eq $frame.GetPixel($a, $y + 1).ToArgb() -or
            $ink -ne $frame.GetPixel($b, $y).ToArgb() -or
            $ink -ne $frame.GetPixel($right - 12, $y).ToArgb()) { continue }
        if (-not $top) { $top = $y; $line = $ink; continue }
        if ($ink -eq $line -and $y -gt $top + 24) {
            return @{upperBorder=$top; lowerBorder=$y; borderColour=$line}
        }
    }
    throw 'Could not locate the painted list borders between the search and footer'
}

function Save-PickerState([string]$name) {
    $outer = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer)) { throw 'Picker disappeared' }
    $nodes = @(Wait-Until "visible media rows in $name" {
        $allNodes = @(Controls)
        if ($allNodes | Where-Object { $_.Current.Name -and $_.Current.Name.StartsWith($playPrefix) -and
            $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
            -not $_.Current.BoundingRectangle.IsEmpty }) { return $allNodes }
    } 25)
    $rows = @(
        foreach ($node in $nodes) {
            if ($node.Current.Name -and $node.Current.Name.StartsWith($playPrefix) -and
                $node.Current.ControlType -eq [Windows.Automation.ControlType]::Button) {
                $rect = Relative-Rect $node $outer
                if ($rect -and $rect.Width -gt 0 -and $rect.Height -gt 0) {
                    [pscustomobject]@{name=$node.Current.Name; rect=$rect; focused=$node.Current.HasKeyboardFocus}
                }
            }
        }
    )
    if (-not $rows.Count) { throw "No actionable rows in $name" }
    $search = Relative-Rect (Named $labels.search) $outer
    $close = Relative-Rect (Named $labels.close -Actionable) $outer
    $frame = Get-WindowBitmap -IncludeCaption
    try {
        if ($name -in 'end-focus','minimum-focus') {
            # Windows can expose the new accessible focus just before the next
            # paint. Require the orange outline on that same row without
            # sending another input event to force it to appear.
            $active = $rows | Where-Object focused
            $timer = [Diagnostics.Stopwatch]::StartNew()
            $stable = 0
            if ($Capture) { $frame.Save((Join-Path $Work "$name-first.png"), [Drawing.Imaging.ImageFormat]::Png) }
            while ($active -and $timer.Elapsed.TotalSeconds -lt 3) {
                if (Painted-Focus $frame $active.rect) { $stable++ } else { $stable = 0 }
                if ($stable -ge 2) { break }
                $frame.Dispose()
                Start-Sleep -Milliseconds 100
                $frame = Get-WindowBitmap -IncludeCaption
            }
            if ($stable -lt 2) { $issues.Add("$name paints focus on a different file") }
        }
        if ($Capture) { $frame.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
        $left = $rows[0].rect.Left
        $right = $rows[0].rect.Right
        $sampleX = $left + 7
        $mid = [int](($left + $right) / 2)
        $reference = switch ($name) {
            'wheel' { $geometry.compact }
            'end-focus' { $geometry.compact }
            'minimum-focus' { $geometry.minimum }
        }
        # Scroll or focus can overpaint an edge. Use the resting box at this
        # exact native size so a damaged edge cannot move the measurement.
        if (-not $reference) { $reference = List-Borders $frame $left $right $search.Bottom $close.Top }
        $top = $reference.upperBorder
        $bottom = $reference.lowerBorder
        $line = $reference.borderColour
        $covered = 0
        foreach ($y in $top,$bottom) {
            foreach ($x in $sampleX,$mid,($right - 12)) {
                if ($frame.GetPixel($x, $y).ToArgb() -ne $line) { $covered++ }
            }
        }
        if ($covered) { $issues.Add("$name covers $covered samples of the painted border") }
        $overflow = 0
        # Between the list and its neighbours all pixels belong to the dialog background.
        # Exclude the horizontal footer divider and the antialiased corners of the field.
        foreach ($band in @(@([Math]::Max($search.Bottom + 2, $top - 7), ($top - 1)),
                              @(($bottom + 1), [Math]::Min($close.Top - 2, $bottom + 7)))) {
            for ($y = $band[0]; $y -le $band[1]; $y++) {
                $bg = $frame.GetPixel($sampleX, $y).ToArgb()
                for ($x = $left + 16; $x -lt $right - 14; $x++) {
                    if ($frame.GetPixel($x, $y).ToArgb() -ne $bg) { $overflow++ }
                }
            }
        }
        $visible = @($rows | Where-Object { $_.rect.Bottom -gt $top + 1 -and $_.rect.Top -lt $bottom })
        $focused = @($visible | Where-Object focused)
        if ($overflow) { $issues.Add("$name has $overflow pixels outside the list") }
        foreach ($row in $visible) {
            if ($row.rect.Top -lt $top -or $row.rect.Bottom -gt $bottom + 1) {
                $issues.Add("$name exposes a button beyond the painted list: $($row.rect.Top)..$($row.rect.Bottom)")
            }
        }
        if ($name -in 'end-focus','minimum-focus' -and
            ($focused.Count -ne 1 -or $focused[0].rect.Height -lt 44 -or
             $focused[0].rect.Top -lt $top -or $focused[0].rect.Bottom -gt $bottom + 1)) {
            $issues.Add("$name must show the entire keyboard-focused row")
        }
        if ($close.Width -le 0 -or $close.Bottom -gt $frame.Height -or
            -not (Named $labels.close -Actionable).GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)) {
            $issues.Add("$name lacks an accessible footer action")
        }
        $geometry[$name] = @{width=$frame.Width; height=$frame.Height; left=$left; right=$right; upperBorder=$top; lowerBorder=$bottom
            borderColour=$line; coveredBorderSamples=$covered; overflowPixels=$overflow; rows=@($visible | ForEach-Object {
                @{action=$_.name; top=$_.rect.Top; bottom=$_.rect.Bottom; focused=$_.focused}
            })}
        if ($name -in 'attached','compact') {
            $a = $visible | Where-Object name -CEQ $episodeOne
            $b = $visible | Where-Object name -CEQ $episodeTwo
            if (-not $a -or -not $b) { throw "Both folder labels must be visible in $name" }
            $difference = [PickerCaption]::Difference($frame, $a.rect, $b.rect)
            $geometry[$name].captionDifferencePixels = $difference
            if ($difference -lt 5) { $issues.Add("The two painted folder captions in $name are identical") }
        }
        if ($name -eq 'compact') {
            $heights = @($visible | ForEach-Object { $_.rect.Height })
            if ($visible.Count -ne 3) { $issues.Add("Expected three complete compact rows, found $($visible.Count)") }
            foreach ($row in $visible) {
                if ($row.rect.Top -lt $top -or $row.rect.Bottom -gt $bottom + 1 -or
                    [Math]::Abs($row.rect.Height - $heights[0]) -gt 1) { $issues.Add("Partial opening row in $name") }
            }
        } elseif ($name -eq 'minimum' -and ($visible.Count -ne 1 -or $visible[0].rect.Height -lt 44)) {
            $issues.Add('Expected one complete resting file row at the native minimum')
        }
        if ($Capture) {
            $crop = $frame.Clone([Drawing.Rectangle]::FromLTRB($left - 1, $top - 4, $right + 1, $bottom + 7), $frame.PixelFormat)
            try {
                $zoom = [Drawing.Bitmap]::new($crop.Width * 2, $crop.Height * 2)
                try {
                    $g = [Drawing.Graphics]::FromImage($zoom)
                    try {
                        $g.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
                        $g.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::Half
                        $g.DrawImage($crop, 0, 0, $zoom.Width, $zoom.Height)
                    } finally { $g.Dispose() }
                    $zoom.Save((Join-Path $Work "$name-rows.png"), [Drawing.Imaging.ImageFormat]::Png)
                } finally { $zoom.Dispose() }
            } finally { $crop.Dispose() }
        }
        $geometry | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $Work 'geometry.json') -Encoding UTF8
        return $visible
    } finally { $frame.Dispose() }
}

function Detach-Picker {
    Invoke-Button $labels.detach
    Wait-Until 'the detached picker' {
        $h = [SmokeWindow]::FindTitle($app.Id, "$($labels.title) · Estudio de cine · RustTorrent")
        if ($h -ne [IntPtr]::Zero) { $h }
    }
}

function Test-PickerClose {
    Open-Transfer 'Estudio de cine'
    $manager = $windowHandle
    $script:windowHandle = Detach-Picker
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    Resize-Picker $minimum.X $minimum.Y
    Invoke-Button $labels.close
    $script:windowHandle = $manager
    $null = Wait-Until 'the detached picker has closed and the library is active' {
        [SmokeWindow]::FindTitle($app.Id, "$($labels.title) · Estudio de cine · RustTorrent") -eq [IntPtr]::Zero -and
        (Transfer-Row 'Estudio de cine').Current.IsEnabled -and -not (Named $labels.back)
    }
}

function Check-FilteredFooter {
    $outer = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer)) { throw 'Attached window is unavailable' }
    $action = (Named $labels.close -Actionable).Current.BoundingRectangle
    $last = $labels.play -f 'Plano 08.avi'
    Enter-SearchText $labels.search '08'
    $null = Wait-Until 'one matching file' { (Named $last) -and -not (Named $episodeOne) }
    foreach ($state in 'one-match','no-matches') {
        if ($state -eq 'no-matches') {
            Picker-Key 0x5a
            $null = Wait-Until 'no matching files' { (Named $labels.none) -and -not (Named $last) }
        }
        $current = (Named $labels.close -Actionable).Current.BoundingRectangle
        $geometry[$state] = @{footerTop=$current.Top; originalTop=$action.Top}
        if ([Math]::Abs($current.Top - $action.Top) -gt 1 -or [Math]::Abs($current.Left - $action.Left) -gt 1) {
            $issues.Add("Attached footer moved after filtering to $state")
        }
        $frame = Get-WindowBitmap -IncludeCaption
        try {
            if ($Capture) { $frame.Save((Join-Path $Work "$state.png"), [Drawing.Imaging.ImageFormat]::Png) }
            $field = Relative-Rect (Named $labels.search) $outer
            $bounds = List-Borders $frame $geometry.attached.left $geometry.attached.right $field.Bottom ($current.Top - $outer.Top)
            $geometry[$state].upperBorder = $bounds.upperBorder
            $geometry[$state].lowerBorder = $bounds.lowerBorder
            if ($bounds.upperBorder -ne $geometry.attached.upperBorder -or $bounds.lowerBorder -ne $geometry.attached.lowerBorder) {
                $issues.Add("The painted list changed height after filtering to $state")
            }
        } finally { $frame.Dispose() }
    }
    foreach ($letter in 1..3) { Picker-Key 8 }
    $null = Wait-Until 'restored file list' { (Named $episodeOne) -and (Named $episodeTwo) }
}

function Test-PickerLayout {
    $issues = [Collections.Generic.List[string]]::new()
    $geometry = [ordered]@{}
    $paths = Get-Content -Raw -LiteralPath (Join-Path $Work 'episodes.json') -Encoding utf8 | ConvertFrom-Json
    $episodeOne = $labels.play -f $paths[0]
    $episodeTwo = $labels.play -f $paths[1]
    $playPrefix = $labels.play -f ''
    $manager = $windowHandle
    Open-Transfer 'Estudio de cine'
    $null = Wait-Until 'both seasons in the attached picker' { (Named $episodeOne) -and (Named $episodeTwo) }
    $null = Save-PickerState 'attached'
    Check-FilteredFooter
    $picker = Detach-Picker
    $script:windowHandle = $picker
    Resize-Picker 490 350
    # The review image includes the native title bar. Repaint it as active on
    # this private desktop, keeping the pointer away from the file rows.
    [void][SmokeWindow]::PostMessage($picker, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($picker, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($picker, 0x200, [IntPtr]::Zero, [IntPtr](0x00070007))
    Start-Sleep -Milliseconds 200
    $null = Save-PickerState 'compact'
    $last = $labels.play -f 'Plano 08.avi'
    Focus-PickerSearch
    Focus-ByKey 0x28 $episodeOne
    Focus-ByKey 0x23 $last
    $null = Save-PickerState 'end-focus'
    Focus-ByKey 0x24 $episodeOne
    $row = (Named $episodeOne).Current.BoundingRectangle
    $point = [IntPtr](([int]($row.Top + 24) -shl 16) -bor [int]($row.Left + 40))
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($picker, [ref]$origin)) { throw 'Unknown picker origin' }
    $clientPoint = [IntPtr](([int]($row.Top + 24 - $origin.Y) -shl 16) -bor [int]($row.Left + 40 - $origin.X))
    foreach ($step in 1..3) {
        [void][SmokeWindow]::PostMessage($picker, 0x200, [IntPtr]::Zero, [IntPtr]($clientPoint.ToInt64() + $step % 2))
        [void][SmokeWindow]::PostMessage($picker, 0x20a, [IntPtr](-120 -shl 16), $point)
        Start-Sleep -Milliseconds 40
    }
    Start-Sleep -Milliseconds 650
    [void][SmokeWindow]::PostMessage($picker, 0x200, [IntPtr]::Zero, [IntPtr](0x00070007))
    Start-Sleep -Milliseconds 100
    $null = Save-PickerState 'wheel'
    if ($geometry.wheel.rows[0].action -ceq $geometry.compact.rows[0].action -and
        $geometry.wheel.rows[0].top -eq $geometry.compact.rows[0].top -and
        $geometry.wheel.rows[0].bottom -eq $geometry.compact.rows[0].bottom) { $issues.Add('Wheel did not scroll the list') }
    $minimum = [SmokeWindow]::MinimumTrackSize($picker)
    Resize-Picker $minimum.X $minimum.Y
    Focus-PickerSearch
    # Restore the start of the filtered list before measuring this native size.
    Enter-SearchText $labels.search '0'
    Picker-Key 8
    $null = Wait-Until 'original list after resizing' { Named $episodeOne }
    $null = Save-PickerState 'minimum'
    Focus-ByKey 0x28 $episodeOne
    Focus-ByKey 0x28 $episodeTwo
    $null = Save-PickerState 'minimum-focus'
    Picker-Key 13
    $script:windowHandle = $manager
    Confirm-Frame $paths[1] @(45, 60, 205) 'keyboard-frame'
    if ($issues.Count) { throw ($issues -join [Environment]::NewLine) }
}
