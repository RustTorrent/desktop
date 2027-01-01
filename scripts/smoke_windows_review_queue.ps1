# Native queue checks loaded by the isolated shell handoff test.
function Assert-Waiting([int]$count) {
    $pattern = '^' + [regex]::Escape(($case.review.count -f '%')).Replace('%', '\d+') + '$'
    $null = Wait-Until "$count unopened documents in this review" {
        $buttons = @((Controls) | Where-Object {
            $_.Current.Name -cmatch $pattern -and $_.Current.ControlType -ne [Windows.Automation.ControlType]::Text
        })
        if ($count -eq 0) { return $buttons.Count -eq 0 -and -not (Named $case.review.waiting) }
        $buttons.Count -eq 1 -and $buttons[0].Current.Name -ceq ($case.review.count -f $count)
    }
}

function Open-Waiting([int]$count) {
    if (-not (Named $case.review.waiting)) { Open-FileView ($case.review.count -f $count) }
    $null = Wait-Until 'list of unopened documents' { Named $case.review.waiting }
}

function Check-QueueHeader([int]$count, [string]$neighbour) {
    $button = (Named ($case.review.count -f $count) -Actionable).Current.BoundingRectangle
    $other = (Named $neighbour -Actionable).Current.BoundingRectangle
    if ($button.Height -le 0 -or $other.Height -le 0 -or [Math]::Abs($button.Top - $other.Top) -gt 1 -or
        [Math]::Abs($button.Bottom - $other.Bottom) -gt 1 -or $button.Right + 3 -gt $other.Left) {
        throw "The queue and its adjacent window control are misaligned ($button, $other)"
    }
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Could not locate the review' }
    $scale = $other.Height / 32
    $left = $button.Left - $origin.X
    $right = $button.Right - $origin.X
    $top = $button.Top - $origin.Y
    $measure = Wait-Until 'the painted waiting count and arrow fill the button' {
        $frame = Get-WindowBitmap
        try {
            # UIA rounds its logical rectangle separately from the rendered pixels.
            # Sample the straight side of the fill, between the corner and the label.
            $inset = [int]($left + 6 * $scale)
            $fill = $frame.GetPixel($inset, [int]($top + $button.Height / 2))
            $paint = @(for ($y = [int]$top - 3; $y -lt $top + $button.Height + 3; $y++) {
                if ($frame.GetPixel($inset, $y).ToArgb() -eq $fill.ToArgb()) { $y }
            })
            if ($paint.Count -lt 2 -or [Math]::Abs(($paint[-1] - $paint[0] + 1) - $button.Height) -gt 2 * $scale) { return }
            $middle = ($paint[0] + $paint[-1]) / 2
            $centres = foreach ($band in @(@(($left + 4 * $scale), ($right - 22 * $scale)), @(($right - 20 * $scale), ($right - 4 * $scale)))) {
                $first = $null
                $last = $null
                for ($y = [int]($top + 3 * $scale); $y -lt $top + $button.Height - 3 * $scale; $y++) {
                    for ($x = [int]$band[0]; $x -lt $band[1]; $x++) {
                        $p = $frame.GetPixel($x, $y)
                        $contrast = [Math]::Abs([int]$p.R - $fill.R) + [Math]::Abs([int]$p.G - $fill.G) + [Math]::Abs([int]$p.B - $fill.B)
                        if ($contrast -gt 165) {
                            if ($null -eq $first) { $first = $y }
                            $last = $y
                            break
                        }
                    }
                }
                if ($null -ne $first) { ($first + $last) / 2 }
            }
            if (@($centres).Count -eq 2) {
                [PSCustomObject]@{count=$count; neighbour=$neighbour; scale=$scale; text=$centres[0]; arrow=$centres[1]; control=$middle}
            }
        } finally { $frame.Dispose() }
    }
    $measure | ConvertTo-Json -Compress | Add-Content -LiteralPath (Join-Path $Work 'review-alignment.jsonl') -Encoding UTF8
    if ([Math]::Abs($measure.text - $measure.control) -gt 1.5 * $scale -or [Math]::Abs($measure.arrow - $measure.control) -gt $scale) {
        throw "The waiting count is at y=$($measure.text), its arrow at y=$($measure.arrow), and its control at y=$($measure.control)"
    }
}

function Check-WaitingOrder([string[]]$names) {
    $null = Wait-Until 'all pending documents are displayed in opening order' {
        $rows = @((Controls) | Where-Object { $_.Current.Name -clike 'Omitir *' } |
            Sort-Object { $_.Current.BoundingRectangle.Top })
        if ($rows.Count -ne $names.Count) { return $false }
        for ($i = 0; $i -lt $rows.Count; $i++) {
            if ($rows[$i].Current.Name -cne "Omitir $($names[$i])") { return $false }
        }
        return $true
    }
}

function Check-MenuAnchor([int]$count, [string]$name) {
    $button = (Named ($case.review.count -f $count) -Actionable).Current.BoundingRectangle
    $skip = (Named ($case.review.skip -f $name) -Actionable).Current.BoundingRectangle
    $heading = (Named $case.review.waiting).Current.BoundingRectangle
    $scale = $button.Height / 32
    $gap = $button.Right - $skip.Right
    if ($heading.Top -lt $button.Bottom - $scale -or $gap -lt 2 * $scale -or $gap -gt 25 * $scale) {
        throw "The list does not open under the trailing edge of its button ($button, $heading, $skip)"
    }
}

function Check-CompactQueue([string]$name) {
    $rect = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$rect) -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'The detached editor closed' }
    foreach ($label in $case.review.waiting, ($case.review.skip -f $name)) {
        $bounds = (Named $label).Current.BoundingRectangle
        if ($bounds.Left -lt $origin.X -or $bounds.Top -lt $origin.Y -or $bounds.Height -lt 8 -or
            $bounds.Right -gt $origin.X + $rect.Right + 1 -or $bounds.Bottom -gt $origin.Y + $rect.Bottom + 1) {
            throw "Queue item '$label' does not fit inside the compact window"
        }
    }
}

function Detach-Magnet {
    Invoke-Button $case.review.detach
    Wait-Until 'detached magnet editor' {
        $handle = [SmokeWindow]::FindTitle($app.Id, "$($case.review.magnet) · RustTorrent")
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
}

function Use-MinimumSize {
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 40, 40, $minimum.X, $minimum.Y, $true)) {
        throw 'The detached review could not be resized to its minimum'
    }
}

function Save-QueueFrame([string]$name) {
    # AccessKit can publish the menu before Windows has painted its opening animation.
    Start-Sleep -Milliseconds 350
    $image = Get-WindowBitmap -IncludeCaption
    try { $image.Save((Join-Path $Work "review-$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Test-ReviewQueue {
    Step 'Keeping a magnet draft open as Explorer delivers a batch and a repeated file'
    Start-Manager ('--magnet "{0}"' -f $case.first)
    $null = Wait-Until 'single magnet ready' { (Edit-Value 'Enlace magnet') -ceq $case.first }
    Assert-Waiting 0
    Invoke-Button 'Añadir trackers'
    Enter-SearchText 'Trackers del magnet' 'borrador'
    Send-Open ('"{0}" "{1}" "{2}" "{0}"' -f $case.file, $case.nextFile, $case.second)
    Assert-Waiting 3
    Send-Open ('"{0}"' -f $case.file)
    Assert-Waiting 3
    $null = Wait-Until 'the incoming batch keeps the edited tracker and its focus' {
        (Edit-Value 'Trackers del magnet') -ceq 'borrador' -and (Named 'Trackers del magnet').Current.HasKeyboardFocus
    }
    Save-QueueFrame 'attached'
    Check-QueueHeader 3 'Separar diálogo en una ventana'
    Open-Waiting 3
    $firstFile = [IO.Path]::GetFileName($case.file)
    $secondFile = [IO.Path]::GetFileName($case.nextFile)
    Check-WaitingOrder @($firstFile, $secondFile, $case.name)
    $digest = [regex]::Match([uri]::UnescapeDataString($case.second), '(?i)urn:btih:([a-f0-9]{40})').Groups[1].Value
    $shortHash = $digest.Substring(0, 8) + '…' + $digest.Substring(34)
    foreach ($name in $firstFile, $secondFile, $case.name) {
        $expected = if ($name -ceq $case.name) { $shortHash } else { $Work }
        $description = Get-UiDescription $windowHandle "Omitir $name" -Focusable
        # A compact list preserves the distinguishing end of the folder even
        # when the full path must be shortened in the middle.
        $suffix = if ($name -ceq $case.name) { $shortHash } else { $Work.Substring($Work.Length - 10) }
        $line = (Controls) | Where-Object { (Label $_) -clike "*$suffix" } | Select-Object -First 1
        if ($description -cne $expected -or -not $line) {
            throw "Missing source detail for '$name' (accessible: '$description', visible: '$(if ($line) { Label $line })')"
        }
    }
    if ((Controls) | Where-Object { (Label $_) -like '*otra-fuente*' }) {
        throw 'The queue exposed a tracker from the unopened magnet'
    }
    Save-QueueFrame 'attached-list'
    Check-MenuAnchor 3 $firstFile
    Invoke-Button "Omitir $secondFile"
    Assert-Waiting 2
    $null = Wait-Until 'skipping one document closes the menu' { -not (Named 'Pendientes de revisión') }
    if ((Edit-Value 'Trackers del magnet') -cne 'borrador') { throw 'Skipping a queued file changed the active magnet draft' }
    Open-Waiting 2
    Check-WaitingOrder @($firstFile, $case.name)
    Close-Manager

    Step 'Reading the remaining queue in both windows after restarting and detaching the first magnet'
    Start-Manager
    $manager = $windowHandle
    $null = Wait-Until 'the original magnet resumes ahead of the queued files' { (Edit-Value 'Enlace magnet') -ceq $case.first }
    Assert-Waiting 2
    $child = Detach-Magnet
    Wait-FileReview
    Assert-Waiting 1
    Save-QueueFrame 'attached-file'
    Check-QueueHeader 1 'Separar diálogo en una ventana'
    $script:windowHandle = $child
    Assert-Waiting 1
    Save-QueueFrame 'detached'
    Check-QueueHeader 1 'Acoplar diálogo a la biblioteca'
    Open-Waiting 1
    Check-WaitingOrder @($case.name)
    Save-QueueFrame 'detached-list'
    [TrackerText]::Press($child, 27)
    $null = Wait-Until 'Escape closes only the menu' {
        -not (Named 'Pendientes de revisión') -and (Edit-Value 'Enlace magnet') -ceq $case.first
    }
    Use-MinimumSize
    Open-Waiting 1
    Check-WaitingOrder @($case.name)
    Check-CompactQueue $case.name
    Save-QueueFrame 'detached-minimum'
    Check-MenuAnchor 1 $case.name
    [TrackerText]::Press($child, 27)
    $null = Wait-Until 'the compact menu closes without dismissing the draft' {
        -not (Named 'Pendientes de revisión') -and (Edit-Value 'Enlace magnet') -ceq $case.first
    }

    Step 'Finishing the open reviews after the last waiting magnet has opened'
    $script:windowHandle = $manager
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'the last magnet opens and the skipped file stays dismissed' { (Edit-Value 'Enlace magnet') -ceq $case.second }
    Assert-Waiting 0
    $script:windowHandle = $child
    Assert-Waiting 0
    Step 'Reopening the previously skipped file and omitting the only queued item from the detached review'
    Send-Open ('"{0}"' -f $case.nextFile)
    Assert-Waiting 1
    Open-Waiting 1
    Check-WaitingOrder @($secondFile)
    Invoke-Button "Omitir $secondFile"
    Assert-Waiting 0
    $script:windowHandle = $manager
    Assert-Waiting 0
    $script:windowHandle = $child
    Invoke-Button 'Cancelar'
    $script:windowHandle = $manager
    Invoke-Button 'Cancelar'
    No-Review
}

function Test-ReviewOverflow {
    Step 'Opening fourteen magnet offers behind two independent file and magnet reviews'
    Start-Manager ('"{0}" "{1}"' -f $case.first, $case.file)
    $manager = $windowHandle
    $null = Wait-Until 'initial magnet review' { (Edit-Value $case.review.link) -ceq $case.first }
    $child = Detach-Magnet
    Wait-FileReview
    $script:windowHandle = $child
    Use-MinimumSize
    Send-Open (($case.charts | ForEach-Object { '"' + $_.url + '"' }) -join ' ')
    Assert-Waiting 14
    Save-QueueFrame 'overflow-header'
    Check-QueueHeader 14 $case.review.dock
    Open-Waiting 14
    $first = Wait-Until 'the first waiting chart' { Named ($case.review.skip -f $case.charts[0].name) -Actionable }
    $last = $case.review.skip -f $case.charts[-1].name
    if (Named $last) { throw 'The last chart should initially be outside the compact list' }
    Check-CompactQueue $case.charts[0].name
    $row = $first.Current.BoundingRectangle
    $x = [int]($row.Left - 12)
    $y = [int]($row.Top + $row.Height / 2)
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($child, [ref]$origin)) { throw 'The detached review closed before scrolling' }
    $point = ($y -shl 16) -bor $x
    $mouse = (($y - $origin.Y) -shl 16) -bor ($x - $origin.X)
    Step 'Scrolling to the last chart in the minimum-size detached window'
    $null = Wait-Until 'last chart fully visible after scrolling' {
        $target = Named $last -Actionable
        if ($target -and $target.Current.BoundingRectangle.Height -ge $row.Height - 1) {
            $bounds = $target.Current.BoundingRectangle
            $rect = [SmokeWindow+Rect]::new()
            if ([SmokeWindow]::GetClientRect($child, [ref]$rect) -and $bounds.Bottom -le $origin.Y + $rect.Bottom) { return $true }
        }
        foreach ($step in 0..3) {
            [void][SmokeWindow]::PostMessage($child, 0x200, [IntPtr]::Zero, [IntPtr]($mouse + $step % 2))
            [void][SmokeWindow]::PostMessage($child, 0x20a, [IntPtr](-120 -shl 16), [IntPtr]$point)
            Start-Sleep -Milliseconds 40
        }
        return $false
    }
    Check-CompactQueue $case.charts[-1].name
    Save-QueueFrame 'overflow-last'
    Check-MenuAnchor 14 $case.charts[-1].name
    Invoke-Button $last
    Assert-Waiting 13
    $null = Wait-Until 'focus returned to the queue button after omitting the last chart' {
        (Named ($case.review.count -f 13) -Actionable).Current.HasKeyboardFocus -and -not (Named $case.review.waiting)
    }
    Invoke-Button $case.review.cancel
    $script:windowHandle = $manager
    Wait-FileReview
    Invoke-Button $case.review.cancel
    Step 'Reading the thirteen surviving charts in their original order'
    foreach ($chart in $case.charts[0..12]) {
        $null = Wait-Until "next review belongs to '$($chart.name)'" { (Edit-Value $case.review.link) -ceq $chart.url }
        Invoke-Button $case.review.cancel
    }
    No-Review
}
