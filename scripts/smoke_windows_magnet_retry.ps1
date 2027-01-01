# A direct peer closes the first connection, then serves metadata at the same address.
function Save-RetryFrame([string]$stage) {
    if (-not $case.capture) { return }
    Start-Sleep -Milliseconds 300
    $path = Join-Path $Work "retry-$stage.png"
    if ($stage -eq 'preview') {
        # The destination below the file list contains the temporary profile path.
        $row = (Named ($case.labels.select -f $case.file) -Actionable).Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'The preview closed' }
        $frame = Get-WindowBitmap
        try {
            $height = [int][Math]::Min($frame.Height, [Math]::Ceiling($row.Bottom - $origin.Y))
            $crop = $frame.Clone([Drawing.Rectangle]::new(0, 0, $frame.Width, $height), $frame.PixelFormat)
            try { $crop.Save($path, [Drawing.Imaging.ImageFormat]::Png) } finally { $crop.Dispose() }
        } finally { $frame.Dispose() }
    } else {
        $frame = Get-WindowBitmap -IncludeCaption
        try { $frame.Save($path, [Drawing.Imaging.ImageFormat]::Png) } finally { $frame.Dispose() }
    }
}

function Confirm-MagnetStatus([string]$label, [double]$footerTop) {
    $status = Named $label
    $bounds = $status.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
        $status.Current.IsOffscreen -or $bounds.Height -lt 14 -or $bounds.Width -lt 1 -or
        $bounds.Top -lt $origin.Y -or $bounds.Left -lt $origin.X -or $bounds.Right -gt $origin.X + $client.Right -or
        $bounds.Bottom + 3 -gt $footerTop) { throw "Status does not fit above the footer: $label ($bounds)" }
}

function Confirm-RetryFooter($labels) {
    $client = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Cannot locate the review' }
    $actions = @{}
    foreach ($name in $labels.cancel, $labels.edit, $labels.retry) {
        $button = Named $name -Actionable
        if (-not $button -or -not $button.Current.IsEnabled) { throw "Missing enabled recovery action: $name" }
        $r = $button.Current.BoundingRectangle
        if ($r.Width -le 0 -or $r.Height -lt 31 -or $r.Left -lt $origin.X -or $r.Top -lt $origin.Y -or
            $r.Right -gt $origin.X + $client.Right + 1 -or $r.Bottom -gt $origin.Y + $client.Bottom + 1) {
            throw "Recovery action '$name' is outside the client or too short: $r"
        }
        $actions[$name] = $r
    }
    $cancel, $edit, $retry = $actions[$labels.cancel], $actions[$labels.edit], $actions[$labels.retry]
    if ([Math]::Abs($cancel.Top - $retry.Top) -gt 1 -or [Math]::Abs($cancel.Bottom - $retry.Bottom) -gt 1 -or
        $cancel.Right + 2 -gt $retry.Left) { throw "Cancel and Retry overlap or change baseline: $cancel, $retry" }
    if ($edit.Bottom -le $cancel.Top) {
        if ($edit.Bottom + 2 -gt $cancel.Top -or [Math]::Abs($edit.Left - $cancel.Left) -gt 1) {
            throw "Edit sources sits too close to the lower row or loses its leading edge: $edit, $cancel"
        }
    } elseif ([Math]::Abs($edit.Top - $cancel.Top) -gt 1 -or [Math]::Abs($edit.Bottom - $cancel.Bottom) -gt 1 -or
            $edit.Left -lt $cancel.Right + 2 -or $edit.Right + 2 -gt $retry.Left) {
        throw "Edit sources overlaps the other footer actions: $cancel, $edit, $retry"
    }
    if ($case.capture) {
        $bounds = @(foreach ($r in $cancel, $edit, $retry) {
            [ordered]@{left=$r.Left-$origin.X; top=$r.Top-$origin.Y; width=$r.Width; height=$r.Height}
        })
        [ordered]@{width=$client.Right; height=$client.Bottom; cancel=$bounds[0]; edit=$bounds[1]; retry=$bounds[2]} |
            ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'retry-footer.json') -Encoding UTF8
    }
    return $actions
}

function Test-MagnetPeerRetry {
    $labels = $case.labels
    $manager = $windowHandle
    if ($case.detached) {
        Invoke-Button $labels.detach
        $windowHandle = Wait-Until 'the separate native magnet review' {
            $hwnd = [SmokeWindow]::FindTitle($app.Id, "$($labels.magnet) · RustTorrent")
            if ($hwnd -ne [IntPtr]::Zero -and $hwnd -ne $manager) { $hwnd }
        }
        $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
        [void][SmokeWindow]::MoveWindow($windowHandle, 70, 70, $minimum.X, $minimum.Y, $true)
    }
    Invoke-Button $labels.view
    $null = Wait-Until 'the explicit peer refused the first handshake' { Test-Path (Join-Path $Work 'refused') }
    # The raw resolver error in older releases is a regression too. Capture that screen before reporting it.
    $null = Wait-Until 'the direct-peer lookup reached a finished state' {
        $names = @((Controls) | ForEach-Object { Label $_ })
        $names -ccontains $labels.exhausted -or ($names -like '*input address stream exhausted*')
    } 22
    Save-RetryFrame 'failed'
    $names = @((Controls) | ForEach-Object { Label $_ })
    if ($names -cnotcontains $labels.exhausted -or $names -ccontains $labels.searching) {
        throw "A failed lookup must display the translated message '$($labels.exhausted)' and stop the activity indicator"
    }
    foreach ($name in $names) {
        if ($name -is [string] -and ($name.Contains($case.address) -or $name.Contains($case.hash) -or
            $name.Contains('magnet:?') -or $name.Contains('input address stream exhausted'))) {
            throw 'The status exposed a private identifier or a raw resolver error'
        }
    }
    $failedFooter = Confirm-RetryFooter $labels
    $footerTop = [Math]::Min($failedFooter[$labels.edit].Top, $failedFooter[$labels.cancel].Top)
    Confirm-MagnetStatus $labels.exhausted $footerTop
    [IO.File]::WriteAllText((Join-Path $Work 'enable-peer'), '')
    $null = Wait-Until 'explicit peer ready at the original address' { Test-Path (Join-Path $Work 'ready') }
    Invoke-Button $labels.retry
    $null = Wait-Until 'one click starts the next metadata request' {
        (Test-Path (Join-Path $Work 'requested')) -and (Named $labels.searching)
    }
    if ((Named $labels.exhausted) -or (Named $labels.retry -Actionable) -or -not (Named $labels.edit -Actionable)) {
        throw 'Retry did not replace the old error with the running lookup'
    }
    foreach ($label in $labels.cancel, $labels.edit) {
        $button = Named $label -Actionable
        if (-not $button.Current.IsEnabled) { throw "The pending lookup disabled '$label'" }
        $rect = $button.Current.BoundingRectangle
        foreach ($side in 'Left', 'Top', 'Right', 'Bottom') {
            if ([Math]::Abs($rect.$side - $failedFooter[$label].$side) -gt 1) {
                throw "'$label' moved at $side during retry: $($failedFooter[$label]) to $rect"
            }
        }
    }
    Confirm-MagnetStatus $labels.searching $footerTop
    Save-RetryFrame 'running'
    [IO.File]::WriteAllText((Join-Path $Work 'allow-reply'), '')
    $null = Wait-Until 'the correct file and add button in the original editor' {
        (Named ($labels.select -f $case.file) -Actionable) -and (Named $labels.add -Actionable)
    } 25
    Save-RetryFrame 'preview'
    Invoke-Button $labels.cancel
    $windowHandle = $manager
    $null = Wait-Until 'empty library after cancelling the recovered preview' {
        (Named $labels.library -Actionable) -and -not (Named $labels.add -Actionable)
    }
}
