param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
if ($case.menu_cancel) {
    . (Join-Path $PSScriptRoot 'smoke_windows_transfer_queue_order.ps1')
}
$labels = $case.labels
$windowHandle = [IntPtr]::Zero
$app = $null

function Resize-Client([int]$width, [int]$height) {
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    [void][SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer)
    [void][SmokeWindow]::GetClientRect($windowHandle, [ref]$client)
    $w = $outer.Right - $outer.Left + $width - $client.Right
    $h = $outer.Bottom - $outer.Top + $height - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 40, 40, $w, $h, $true)) { throw 'Cannot resize window' }
    Start-Sleep -Milliseconds 380
    [void][SmokeWindow]::GetClientRect($windowHandle, [ref]$client)
    if ($client.Right -ne $width -or $client.Bottom -ne $height) { throw 'Wrong client size' }
}

function Save-Frame([string]$name) {
    Start-Sleep -Milliseconds 200
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $Work "shared-$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Find-CancelButton([bool]$Toolbar) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return }
    foreach ($node in (Controls)) {
        if ((Label $node) -cne $labels.cancel -or -not $node.Current.IsEnabled -or
            $node.Current.ControlType -ne [Windows.Automation.ControlType]::Button) { continue }
        $box = $node.Current.BoundingRectangle
        if ($box.IsEmpty -or $box.Top -lt $origin.Y) { continue }
        if (($box.Bottom -le $origin.Y + 48) -eq $Toolbar) { return $node }
    }
}

function Click-Item([string]$name, [switch]$Immediate) {
    $item = Wait-Until $name {
        if ($name -ceq $labels.cancel) { Find-CancelButton ([bool]$case.toolbar_cancel) }
        else { Named $name -Actionable }
    }
    $rect = $item.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if ($rect.IsEmpty -or -not $item.Current.IsEnabled -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw "Not clickable $name" }
    $x = [int]($rect.Left + $rect.Width / 2 - $origin.X)
    $y = [int]($rect.Top + $rect.Height / 2 - $origin.Y)
    if ($x -le 0 -or $x -ge $client.Right -or $y -le 0 -or $y -ge $client.Bottom) { throw "Outside window $name" }
    $point = ($y -shl 16) -bor $x
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point + 1))
    foreach ($message in 0x200,0x201,0x202) {
        if (-not [SmokeWindow]::PostMessage($windowHandle, $message, [IntPtr][int]($message -eq 0x201), [IntPtr]$point)) {
            throw "Click failed $name"
        }
    }
    if (-not $Immediate) { Start-Sleep -Milliseconds 280 }
}

function Row-State([int]$index) {
    $description = Get-UiDescription $windowHandle $case.names[$index] -Focusable
    # The queue position follows the state in the accessibility description.
    return ($description -split ' \u00b7 ')[0]
}

function Test-Waiting {
    $first, $second = (Row-State 0), (Row-State 1)
    if ($first -ceq $labels.running -and $second -ceq $labels.running) {
        throw 'Both private transfers started using the same available bytes'
    }
    if ($first -ceq $labels.waiting -and $second -ceq $labels.running) {
        throw 'The later transfer took the slot of the first transfer at startup'
    }
    return $first -ceq $labels.running -and $second -ceq $labels.waiting
}

function Check-Recovery([string]$layout) {
    $summary = $labels.shared -replace '\{[01]\}', '*'
    if ($case.full -or $case.live) { $summary = $labels.short -replace '\{0\}', '*' }
    $free = $labels.free -replace '\{0\}', '*'
    $null = Wait-Until "$layout shared-space explanation, free bytes and cancellation" {
        $text = @((Controls) | ForEach-Object { Label $_ })
        ($text -clike $summary) -and ($text -clike $free) -and (Find-CancelButton $false) -and
            (-not ($case.toolbar_cancel -or $case.menu_cancel) -or (Find-CancelButton $true))
    }
    if (-not (Test-Waiting)) { throw "The held transfer lost its waiting state in $layout" }
    if (Named $labels.force -Actionable) { throw "A space-held transfer offers Download now in $layout" }
    Save-Frame $layout
}

function Check-WaitMenu([int]$width, [int]$height, [switch]$Confirm) {
    Resize-Client $width $height
    $name = $case.names[1]
    $null = Wait-Until "selected waiting row at ${width}x$height before Shift+F10" {
        $row = Transfer-Row $name
        $row.Current.IsEnabled -and
            $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
                [Windows.Automation.ToggleState]::On -and
            (Row-State 1) -ceq $labels.waiting -and -not (Named $labels.remove -Actionable)
    }
    Send-RowShortcut $name 16 0x79 {
        $null = Wait-Until "Shift+F10 transfer menu at ${width}x$height" { Named $labels.remove -Actionable }
    }
    Invoke-Modified 0 -Activate {
        # The inspector also offers Cancel wait. Match the keyboard focus
        # in the column of the menu-only Remove transfer command.
        $first = Wait-Until 'initial focus on Cancel wait in the transfer menu' {
            $column = (Named $labels.remove -Actionable).Current.BoundingRectangle
            foreach ($node in (Controls)) {
                if ($node.Current.Name -ceq $labels.cancel -and $node.Current.HasKeyboardFocus -and
                    $node.Current.IsEnabled -and [Math]::Abs($node.Current.BoundingRectangle.Left - $column.Left) -le 2) {
                    return $node
                }
            }
        }
        Save-Frame "menu-$width"
        $last = Named $labels.remove -Actionable
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client origin' }
        $bounds = [Drawing.Rectangle]::new($origin.X, $origin.Y, $width, $height)
        Assert-QueueItemVisible $first $bounds
        Assert-QueueItemVisible $last $bounds
        $top = $first.Current.BoundingRectangle
        $bottom = $last.Current.BoundingRectangle
        $minimum = if ($width -eq 680) { 28 } else { 31 }
        if ($top.Height -lt $minimum -or $bottom.Height -lt $minimum -or $top.Bottom -gt $bottom.Top -or
            -not $first.Current.HasKeyboardFocus -or -not (Test-Waiting) -or (Named $labels.force -Actionable)) {
            throw "Unexpected wait menu at ${width}x$height. First $top, last $bottom"
        }
        if ($Confirm) {
            [TrackerText]::Press($windowHandle, 0x0d)
            $null = Wait-Until 'Enter dismissed the wait menu' { -not (Named $labels.remove -Actionable) }
        } else {
            [TrackerText]::Press($windowHandle, 0x1b)
            $null = Wait-Until 'Escape returned focus to the waiting transfer' {
                -not (Named $labels.remove -Actionable) -and (Transfer-Row $name).Current.HasKeyboardFocus
            }
            if (-not (Test-Waiting)) { throw 'Escape cancelled the wait' }
        }
    }
}

function Check-FileRows([string]$name) {
    # UIA can report an entire checkbox even when the parent clips it. Use
    # the actual header and the filter immediately below the table as fences.
    $bounds = @{}
    foreach ($node in (Controls)) {
        if ($node.Current.Name -and $node.Current.IsEnabled) {
            $bounds[$node.Current.Name] = $node.Current.BoundingRectangle
        }
    }
    $header = $bounds[($labels.sort -f $labels.filename)]
    $first = $bounds[($labels.select -f 'payload.bin')]
    $last = $bounds[($labels.select -f 'sample.bin')]
    $filter = $bounds[$labels.all]
    if (-not $header -or -not $first -or -not $last -or -not $filter -or
        $first.Height -lt 31 -or $last.Height -lt 31 -or $first.Top -lt $header.Bottom - 1 -or
        $last.Top -lt $first.Bottom - 1 -or $last.Bottom + 4 -gt $filter.Top) {
        throw "$name clips a file row. Header $header, first $first, last $last, filter $filter"
    }
}

function Check-Draft([string]$name, [string]$state, [hashtable]$buttons, [Diagnostics.Stopwatch]$elapsed) {
    $timeout = if ($elapsed) { 5 } else { 14 }
    $summary = $labels.shared -replace '\{[01]\}', '*'
    $short = $labels.short -replace '\{0\}', '*'
    $free = $labels.free -replace '\{0\}', '*'
    # Keep each button's name, state and bounds in one UIA snapshot. A disk
    # probe may replace the disabled button while the test reads its label.
    $cache = [Windows.Automation.CacheRequest]::new()
    $cache.Add([Windows.Automation.AutomationElement]::NameProperty)
    $cache.Add([Windows.Automation.AutomationElement]::BoundingRectangleProperty)
    $cache.Add([Windows.Automation.AutomationElement]::IsEnabledProperty)
    $cache.Add([Windows.Automation.ValuePattern]::ValueProperty)
    $null = Wait-Until "$name file selection cost" {
        # Sample the footer during the asynchronous check too, including disabled Save.
        $active = $cache.Activate()
        try { $nodes = Controls } finally { $active.Dispose() }
        foreach ($label in $labels.discard, $labels.save) {
            $item = $nodes | Where-Object { $_.Cached.Name -ceq $label } | Select-Object -First 1
            if (-not $item) { return $false }
            $rect = $item.Cached.BoundingRectangle
            if ($rect.IsEmpty -or $rect.Height -lt 31) { throw "Missing $label in $name" }
            if ($buttons.ContainsKey($label) -and $buttons[$label] -ne $rect) {
                throw "$name moved $label from $($buttons[$label]) to $rect"
            }
            $buttons[$label] = $rect
        }
        # Ignore the dimmed inspector behind the modal, which still reports the saved selection.
        $text = @($nodes | Where-Object { $_.Cached.IsEnabled } | ForEach-Object {
            if ($_.Cached.Name) { $_.Cached.Name }
            else {
                $value = $_.GetCachedPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
                if ($value -is [string]) { $value }
            }
        })
        if ($state -eq 'empty') { return ($text -ccontains $labels.empty) -and -not $item.Cached.IsEnabled }
        if ($state -eq 'short') { return ($text -clike $short) -and ($text -clike $free) }
        $item.Cached.IsEnabled -and ($text -clike $free) -and
            (($text -ccontains $labels.fits) -eq ($state -eq 'fits')) -and
            ([bool]($text -clike $summary) -eq ($state -eq 'shared'))
    } $timeout
    if ($elapsed) { $elapsed.Stop() }
    Save-Frame $name
    Check-FileRows $name
}

function Check-Selection([string]$layout) {
    $buttons = @{}
    $payload = $labels.select -f 'payload.bin'
    $sample = $labels.select -f 'sample.bin'
    Check-Draft "$layout-full" 'shared' $buttons
    Click-Item $payload -Immediate
    Check-Draft "$layout-small" 'fits' $buttons
    Click-Item $sample -Immediate
    Check-Draft "$layout-empty" 'empty' $buttons
    Click-Item $sample -Immediate
    Check-Draft "$layout-small-again" 'fits' $buttons
    Click-Item $payload -Immediate
    Check-Draft "$layout-restored" 'shared' $buttons
}

function Set-SiblingRunning([IntPtr]$manager, [bool]$running, [Diagnostics.Stopwatch]$elapsed) {
    $windowHandle = $manager
    $command = if ($running) { $labels.resume } else { $labels.pause }
    $expected = if ($running) { $labels.running } else { $labels.paused }
    if (-not $running) { Click-Item $case.names[0] }
    $null = Wait-Until "first transfer selected for $command" {
        $row = Transfer-Row $case.names[0]
        $row -and $row.Current.IsEnabled -and
            $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
                [Windows.Automation.ToggleState]::On -and (Named $command -Actionable)
    }
    $elapsed.Restart()
    Click-Item $command -Immediate
    $null = Wait-Until "sibling state $expected" {
        (Row-State 0) -ceq $expected -and (Row-State 1) -ceq $labels.waiting
    } 5
}

function Check-Detached {
    $manager = $windowHandle
    Click-Item $labels.detach
    $title = $labels.caption + ' ' + [char]0xb7 + ' ' + $case.names[1] + ' ' + [char]0xb7 + ' RustTorrent'
    $windowHandle = Wait-Until $title {
        $handle = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    try {
        $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
        if (-not [SmokeWindow]::MoveWindow($windowHandle, 40, 40, $minimum.X, $minimum.Y, $true)) {
            throw 'Cannot set native minimum size'
        }
        Start-Sleep -Milliseconds 380
        $outer = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer) -or
            $outer.Right - $outer.Left -ne $minimum.X -or $outer.Bottom - $outer.Top -ne $minimum.Y) {
            throw 'The detached editor did not reach the minimum size advertised to Windows'
        }
        if ($case.live) {
            # The saved files cannot fit. Only the unsaved selection can
            # switch from a shared shortfall to a fit while the editor is open.
            $bounds = @{}
            Check-Draft 'saved' 'short' $bounds
            Click-Item ($labels.select -f 'payload.bin') -Immediate
            Check-Draft 'together' 'shared' $bounds
            $changes = @{}
            $elapsed = [Diagnostics.Stopwatch]::new()
            foreach ($running in $false, $true) {
                Set-SiblingRunning $manager $running $elapsed
                if ($running) { Check-Draft 'resumed' 'shared' $bounds $elapsed }
                else { Check-Draft 'alone' 'fits' $bounds $elapsed }
                $step = if ($running) { 'resume' } else { 'pause' }
                $changes[$step] = $elapsed.ElapsedMilliseconds
            }
            $changes | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'estimate-ms.json') -Encoding UTF8
        } else {
            Check-Selection 'detached'
        }
        Click-Item $labels.discard
        $null = Wait-Until 'discarded selection' { -not [SmokeWindow]::IsWindowVisible($windowHandle) }
    } catch {
        try { Save-Frame 'failed-detached' } catch {}
        throw
    }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new($Application)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'isolated manager' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    Resize-Client 968 600
    $null = Wait-Until 'first running and second waiting on the same volume' { Test-Waiting } 30
    $held = [Diagnostics.Stopwatch]::StartNew()
    # The defect appears on the next one-second reconciliation, after the
    # first download has lost its paused_for_space flag but written no bytes.
    Start-Sleep -Milliseconds 2700
    if (-not (Test-Waiting)) { throw 'Space wait did not survive scheduler reconciliation' }
    Click-Item $case.names[1]
    Check-Recovery 'sidebar'
    Resize-Client 680 470
    Check-Recovery 'compact'
    # Cover the 12-second free-space probe as well as the one-second queue ticks.
    while ($held.Elapsed.TotalSeconds -lt 14) {
        Start-Sleep -Milliseconds 800
        if (-not (Test-Waiting)) { throw 'Space wait lost during the deferred probe' }
    }
    Check-Recovery 'rechecked'
    if (-not $case.full) {
        Click-Item $labels.files
        if (-not $case.live) { Check-Selection 'draft' }
        Check-Detached
        if ($case.live) { Click-Item $case.names[1] }
        Check-Recovery 'discarded'
    } elseif (-not $case.cancel) {
        Click-Item $labels.files
        $bounds = @{}
        Check-Draft 'oversized' 'short' $bounds
        Click-Item ($labels.select -f 'payload.bin') -Immediate
        Check-Draft 'fits' 'fits' $bounds
        Click-Item $labels.save
        $null = Wait-Until 'ordinary queue wait after reducing the selection' {
            (Row-State 0) -ceq $labels.running -and (Row-State 1) -ceq $labels.queued -and
                -not (Named $labels.cancel -Actionable)
        }
        Start-Sleep -Milliseconds 2200
        if ((Row-State 0) -cne $labels.running -or (Row-State 1) -cne $labels.queued) {
            throw 'The smaller selection displaced a running transfer'
        }
        Save-Frame 'ordinary-queue'
    }
    if ($case.menu_cancel) {
        Check-WaitMenu 680 470
        Check-WaitMenu 1120 720 -Confirm
    }
    Resize-Client 968 600
    if ($case.cancel) {
        if (-not $case.menu_cancel) { Click-Item $labels.cancel }
        $null = Wait-Until 'second transfer remains manually held' {
            (Row-State 1) -ceq $labels.held -and -not (Named $labels.cancel -Actionable)
        }
        Save-Frame 'cancelled'
    }
    Click-Item $case.names[0]
    # The row and its toolbar can paint on successive frames after a resize.
    # Click once, only after the command belongs to the first transfer.
    $null = Wait-Until 'selected running transfer and its Pause command' {
        $row = Transfer-Row $case.names[0]
        $row -and $row.Current.IsEnabled -and
            $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
                [Windows.Automation.ToggleState]::On -and
            (Row-State 0) -ceq $labels.running -and (Named $labels.pause -Actionable)
    }
    Click-Item $labels.pause
    $expected = if ($case.cancel) { $labels.held } else { $labels.running }
    $null = Wait-Until 'released slot respects the waiting decision' {
        (Row-State 0) -ceq $labels.paused -and (Row-State 1) -ceq $expected
    }
    Start-Sleep -Milliseconds 2200
    if ((Row-State 0) -cne $labels.paused -or (Row-State 1) -cne $expected) {
        throw 'The new states did not survive a second reconciliation'
    }
    Save-Frame 'released'
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(15000) -or $app.ExitCode) { throw 'Failed to close' }
    $code = 0
} catch {
    $detail = ($_ | Out-String) + $_.ScriptStackTrace
    try { Save-Frame 'failed' } catch {}
    $focusLog = Join-Path $Work 'input-focus.txt'
    if (Test-Path -LiteralPath $focusLog) {
        $detail += [Environment]::NewLine + (Get-Content -Raw -LiteralPath $focusLog -Encoding UTF8)
    }
    try { $detail += [Environment]::NewLine + "First $(Row-State 0), second $(Row-State 1)" } catch {}
    try { $detail += [Environment]::NewLine + ((Controls | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    $detail | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    $code = 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $code
