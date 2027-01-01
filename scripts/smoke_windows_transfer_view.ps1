# Loaded by the isolated --sort worker after the last peer sort (ascending).
function Open-TransferSort([string]$criterion, [string]$nextDirection, [string]$stage) {
    Click-Item $labels.view
    $field = Wait-Until "sort field in $stage" { Named $labels.sort_by -Actionable }
    $value = $field.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
    $box = $field.Current.BoundingRectangle
    $button = (Named $nextDirection -Actionable).Current.BoundingRectangle
    $gap = $box.Left - $button.Right
    if ($value -cne $criterion -or -not $button -or $box.Height -notin 31..33 -or
        $button.Height -notin 31..33 -or $button.Width -notin 31..33 -or $gap -lt 4 -or
        [Math]::Abs($box.Top + $box.Bottom - $button.Top - $button.Bottom) -gt 2) {
        throw "$stage expected '$criterion' with '$nextDirection' on its left, got '$value' at $box next to $button"
    }
    Save-FileFrame $stage
    $box
}

function Assert-UploadOrder([int]$targetWidth, [string]$direction, [string]$stage = "sort-upload-$direction-$targetWidth") {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing library origin' }
    $head = Wait-Until "upload column after $stage" {
        $row = (Transfer-Row 'Mapas de prueba').Current.BoundingRectangle
        if ($row -and [Math]::Abs($row.Right - $origin.X - $targetWidth) -lt 40 -and
            -not (Named $labels.sort_by -Actionable)) {
            (Named $labels.upload -Actionable).Current.BoundingRectangle
        }
    }
    if ([bool](Named $labels.size -Actionable) -ne ($targetWidth -eq 1120)) {
        throw "$stage should replace Size only in the compact window"
    }
    Start-Sleep -Milliseconds 250
    Save-FileFrame $stage
    $order = Read-TransferOrder $head $stage
    if ($order -cne 'Delta, Mapas de prueba, Litoral') { throw "$stage changed the order of tied rates: $order" }
    # The three rates tie at zero. Only the painted arrow proves an inversion.
    # Find its first stroke before the right-aligned, translated heading.
    $frame = Get-WindowBitmap
    try {
        $y = $head.Top + $head.Height / 2 - $origin.Y
        $x = $head.Left - $origin.X + 1
        while ($x -lt $head.Right - $origin.X - 10 -and (Measure-PeerGlyph $frame $x $y 1).Height -eq 0) { $x++ }
        $arrow = Measure-PeerGlyph $frame ($x - 1) $y 9
        if ($arrow.Height -notin 3..6 -or $arrow.Width -lt 5 -or $arrow.Above -eq $arrow.Below -or
            ($arrow.Above -gt $arrow.Below) -ne ($direction -eq 'desc')) { throw "$stage invalid arrow $arrow" }
    } finally { $frame.Dispose() }
}

function Assert-TransferSortChoices($field) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing menu origin' }
    $frame = Get-WindowBitmap
    try {
        # Include both popup frames. UIA only reports the full-height buttons,
        # several of which share their name with a shorter column header.
        $margin = 7
        $items = Controls
        $previous = $null
        foreach ($name in $labels.filename, $labels.status, $labels.seeders, $labels.leechers,
            $labels.size, $labels.download, $labels.upload, $labels.remaining) {
            $box = ($items | Where-Object {
                $_.Current.Name -ceq $name -and $_.Current.BoundingRectangle.Height -in 31..33
            } | Select-Object -First 1).Current.BoundingRectangle
            if (-not $box -or ($previous -and ($box.Top -lt $previous.Bottom - 1 -or
                [Math]::Abs($box.Left - $previous.Left) -gt 1 -or [Math]::Abs($box.Right - $previous.Right) -gt 1))) {
                throw "Misaligned sort option '$name' at $box"
            }
            if ($box.Left - $margin -lt $field.Right + $margin - 1 -or
                $box.Left - $origin.X -lt $margin -or $box.Top - $origin.Y -lt $margin -or
                $box.Right + $margin -gt $origin.X + $frame.Width -or $box.Bottom + $margin -gt $origin.Y + $frame.Height) {
                throw "Sort option '$name' at $box overlaps View $field or leaves the client area"
            }
            if ($name -ceq $labels.leechers) {
                # Find the first stroke against the selected row's own fill.
                $x = $box.Left - $origin.X
                $y = $box.Top + $box.Height / 2 - $origin.Y
                $pad = 0
                while ($pad -lt 24 -and (Measure-PeerGlyph $frame ($x + $pad) $y 1).Height -eq 0) { $pad++ }
                if ($pad -lt 9 -or $pad -eq 24) { throw "Unexpected selected '$name' text inset: $pad px" }
            }
            $previous = $box
        }
    } finally { $frame.Dispose() }
}

function Check-TransferViewSort {
    Set-ClientSize 680 470
    $null = Wait-Until 'compact library with Size and no Upload column' {
        (Named $labels.size -Actionable) -and -not (Named $labels.upload -Actionable) -and
            -not (Named $labels.download -Actionable)
    }
    $before = Open-TransferSort $labels.leechers $labels.descending 'sort-view-peers'
    Click-Item $labels.sort_by
    $null = Wait-Until 'upload choice' { Named $labels.upload -Actionable }
    Save-FileFrame 'sort-view-choices'
    Assert-TransferSortChoices $before
    Click-Item $labels.upload
    Assert-UploadOrder 680 'desc'
    $after = Open-TransferSort $labels.upload $labels.ascending 'sort-view-upload'
    foreach ($edge in 'Left', 'Right', 'Top', 'Bottom') {
        if ([Math]::Abs($before.$edge - $after.$edge) -gt 1) { throw "Sort field moved at $edge from $before to $after" }
    }
    Click-Item $labels.ascending
    Assert-UploadOrder 680 'asc'
    Set-ClientSize 1120 720
    Assert-UploadOrder 1120 'asc'
}

function Check-RestoredSort([string]$direction) {
    $stage = "sort-reopened-$direction"
    $null = Wait-Until "all three transfers restored for $stage" {
        (Named $labels.files -Actionable) -and
            (Get-UiDescription $windowHandle 'Mapas de prueba' -Focusable) -ceq $labels.waiting -and
            (Get-UiDescription $windowHandle 'Litoral' -Focusable) -ceq $labels.waiting -and
            (Get-UiDescription $windowHandle 'Delta' -Focusable) -ceq $labels.paused
    }
    # Session restoration may finish in any order. Once settled the equal
    # upload rates must tie by saved ID (Delta, Mapas de prueba, Litoral).
    if (-not (Named $labels.upload -Actionable)) {
        Save-FileFrame $stage
        $name = (Named $labels.filename -Actionable).Current.BoundingRectangle
        $actual = Read-TransferOrder $name $stage
        throw "$stage lost the Upload column. Restored order [$actual]"
    }
    if ($direction -eq 'asc') {
        Assert-UploadOrder 680 'asc' $stage
        Click-Item $labels.upload
        Assert-UploadOrder 680 'desc' 'sort-header-desc'
    } else {
        Assert-UploadOrder 1120 'desc' $stage
    }
}
