# Shared controls and decoded-frame checks for the native Windows video tests.
function Green-FrameMarker($image) {
    $ownImage = $null -eq $image
    if ($ownImage) { $image = Get-WindowBitmap }
    try {
        # The moving green mark is inside the chart, clear of both player bars.
        $sum = $count = 0
        for ($y = [int](.40 * $image.Height); $y -lt .60 * $image.Height; $y += 4) {
            for ($x = [int](.52 * $image.Width); $x -lt .90 * $image.Width; $x += 3) {
                $pixel = $image.GetPixel($x, $y)
                if ($pixel.G -gt 160 -and $pixel.G - $pixel.R -gt 60 -and $pixel.G - $pixel.B -gt 60) {
                    $sum += $x
                    $count++
                }
            }
        }
        if ($count -ge 3) { return [int]($sum / $count) }
    } finally { if ($ownImage) { $image.Dispose() } }
}

function Clock-Control([string]$pattern = '^Ir a un momento \(Ctrl\+G\) · \d+:\d\d$') {
    foreach ($node in (Controls)) {
        if ($node.Current.Name -match $pattern) { return $node }
    }
}

function Playback-Time([string]$pattern) {
    $clock = if ($pattern) { Clock-Control $pattern } else { Clock-Control }
    if ($clock -and $clock.Current.Name -match '(\d+):(\d\d)$') {
        return (60 * [int]$matches[1]) + [int]$matches[2]
    }
    return -1
}

function Seek-Timeline([int]$seconds, [ref]$fromSeconds, [string]$label = 'Posición de reproducción') {
    $targetMillis = $seconds * 1000
    $null = Wait-Until "seek to $seconds s using the playback slider" {
        $slider = Named $label
        if (-not $slider -or -not $slider.Current.IsEnabled) { return $false }
        if (-not $slider.Current.HasKeyboardFocus) {
            $slider.SetFocus()
            return $false
        }
        $range = $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
        if ($range.Current.IsReadOnly -or $range.Current.Maximum -lt $targetMillis) {
            throw "The playback slider does not offer the requested $targetMillis ms seek target."
        }
        if ($null -ne $fromSeconds) { $fromSeconds.Value = [int][Math]::Floor($range.Current.Value / 1000.0) }
        $range.SetValue($targetMillis)
        return $true
    }
}

function Frame-Colour([string]$saveAs, [switch]$Marker, [ref]$GreenMarker) {
    $image = Get-WindowBitmap
    try {
        if ($saveAs) { $image.Save($saveAs, [Drawing.Imaging.ImageFormat]::Png) }
        if ($Marker) {
            # The blue scene includes one bright moving marker, at a different
            # horizontal position on each frame. Its position identifies the
            # frame even when the displayed clock has only second precision.
            $sum = $samples = 0
            for ($y = [int](.61 * $image.Height); $y -lt .81 * $image.Height; $y += 4) {
                for ($x = [int](.07 * $image.Width); $x -lt .93 * $image.Width; $x += 2) {
                    $pixel = $image.GetPixel($x, $y)
                    if ($pixel.R -gt 165 -and $pixel.G -gt 165 -and $pixel.B -gt 190) {
                        $sum += $x
                        $samples++
                    }
                }
            }
            if ($samples -lt 3) { throw 'The target frame marker is missing' }
            return [int]($sum / $samples)
        }
        $red = $blue = $green = 0
        foreach ($x in .25, .32, .40, .60, .70, .74) {
            foreach ($y in .31, .35, .40, .47, .54, .60) {
                $pixel = $image.GetPixel([int]($x * $image.Width), [int]($y * $image.Height))
                if ($pixel.R -gt 145 -and $pixel.G -lt 95 -and $pixel.B -lt 90) { $red++ }
                if ($pixel.B -gt 145 -and $pixel.G -lt 105 -and $pixel.R -lt 95) { $blue++ }
                if ($pixel.G -gt 145 -and $pixel.R -lt 95 -and $pixel.B -lt 95) { $green++ }
            }
        }
        if ($blue -gt 15) {
            if ($null -ne $GreenMarker) { $GreenMarker.Value = Green-FrameMarker $image }
            return 'blue'
        }
        if ($red -gt 15) { return 'red' }
        if ($green -gt 15) { return 'green' }
        return 'other'
    } finally { $image.Dispose() }
}
