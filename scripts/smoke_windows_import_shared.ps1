param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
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
    try { $frame.Save((Join-Path $Work "import-$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Click-Item([string]$name) {
    $item = Wait-Until $name { Named $name -Actionable }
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
    Start-Sleep -Milliseconds 280
}

function Row-State([int]$index) {
    $description = Get-UiDescription $windowHandle $case.names[$index] -Focusable
    # The queue position follows the state in the accessibility description.
    return ($description -split ' \u00b7 ')[0]
}

function Open-Manager([switch]$Import) {
    $start = [Diagnostics.ProcessStartInfo]::new($Application)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'isolated manager' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'RustTorrent')
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    if (-not $Import) { Resize-Client 968 600; return }
    Resize-Client 680 470
    $null = Wait-Until 'synthetic transfer ready to start' { (Row-State 0) -ceq $labels.paused }
    Click-Item $case.names[0]
    if (-not $case.late) {
        Click-Item $labels.resume
        $null = Wait-Until 'first transfer active with zero peers' { (Row-State 0) -ceq $labels.running }
        Save-Frame 'active'
    }
    $start.Arguments = '"' + (Join-Path $Work 'import.torrent') + '"'
    $handoff = [Diagnostics.Process]::Start($start)
    try {
        if (-not $handoff.WaitForExit(10000) -or $handoff.ExitCode) { throw 'Torrent handoff failed' }
    } finally { $handoff.Dispose() }
}

function Close-Manager {
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(15000) -or $app.ExitCode) {
        throw 'Failed to close isolated manager'
    }
}

function Check-Draft([string]$name, [bool]$fits, [hashtable]$buttons) {
    $count = if ($fits -or $case.late) { 1 } else { 2 }
    $primary = if ($fits) { $labels.add } else { $labels.pauseAdd }
    $secondary = if ($fits) { $labels.play } else { $labels.wait }
    $null = Wait-Until "$name shared import status and enabled actions" {
        $nodes = Controls
        $text = @($nodes | ForEach-Object { Label $_ })
        if ($text -cnotcontains ($labels.count -f $count, 2)) { return $false }
        if ($fits) {
            if (-not ($text -clike $labels.fits) -or $text -ccontains $labels.wait) { return $false }
        } else {
            if ($text -ccontains $labels.add -and $text -ccontains $labels.play -and ($text -clike $labels.free) -and
                (Named $labels.play -Actionable).Current.IsEnabled) {
                throw 'Offered Add and play when both transfers need more than the available space'
            }
            if (-not ($text -clike $labels.shared) -or -not ($text -clike $labels.help)) { return $false }
            if ($text -ccontains $labels.add -or $text -ccontains $labels.play) {
                throw 'Import offers immediate download or playback during a shared shortfall'
            }
        }
        foreach ($label in $primary, $secondary, $labels.cancel) {
            $action = $nodes | Where-Object {
                $_.Current.Name -ceq $label -and $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button
            } | Select-Object -First 1
            if (-not $action -or -not $action.Current.IsEnabled) { return $false }
        }
        return $true
    } 25
    Save-Frame $name
    # The children's reported bounds can extend beyond the table's clip.
    # Require both file rows to fit between the headings and the filter.
    $header = (Named ($labels.sort -f $labels.filename) -Actionable).Current.BoundingRectangle
    $first = (Named ($labels.select -f 'payload.bin') -Actionable).Current.BoundingRectangle
    $second = (Named ($labels.select -f 'sample.mkv') -Actionable).Current.BoundingRectangle
    $filter = (Named $labels.all -Actionable).Current.BoundingRectangle
    if (-not $header -or -not $filter -or $first.Height -lt 31 -or $second.Height -lt 31 -or
        $first.Top -lt $header.Bottom - 1 -or $second.Top -lt $first.Bottom - 1 -or
        $second.Bottom + 4 -gt $filter.Top) {
        throw "$name clips file rows. Header $header, first $first, second $second, filter $filter"
    }
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Window closed' }
    $right = 0
    $top = $null
    $index = 0
    foreach ($label in $labels.cancel, $secondary, $primary) {
        $rect = (Named $label -Actionable).Current.BoundingRectangle
        if ($rect.IsEmpty -or $rect.Left -lt $origin.X -or $rect.Right -gt $origin.X + $client.Right -or
            $rect.Top -lt $origin.Y -or $rect.Bottom -gt $origin.Y + $client.Bottom -or
            [math]::Abs($rect.Height - 32) -gt 1 -or $rect.Left -lt $right + 4 -or
            ($null -ne $top -and [math]::Abs($rect.Top - $top) -gt 1)) {
            throw "$name clips or misaligns $label at $rect"
        }
        if ($buttons.ContainsKey($index) -and $buttons[$index] -ne $rect) {
            throw "$name moved action $label from $($buttons[$index]) to $rect"
        }
        $buttons[$index] = $rect
        $right = $rect.Right
        $top = $rect.Top
        $index++
    }
}

function Check-Editor([string]$layout) {
    $buttons = @{}
    $payload = $labels.select -f 'payload.bin'
    Check-Draft "$layout-full" $false $buttons
    Click-Item $payload
    Check-Draft "$layout-small" $true $buttons
    Click-Item $payload
    Check-Draft "$layout-restored" $false $buttons
}

function Start-Existing {
    $windowHandle = $script:windowHandle
    if ((Row-State 0) -cne $labels.paused) { throw 'The first transfer was not paused during review' }
    if (-not (Named $labels.resume -Actionable)) { Click-Item $case.names[0] }
    Click-Item $labels.resume
    $null = Wait-Until 'first transfer active while the import is detached' { (Row-State 0) -ceq $labels.running }
    Save-Frame 'late-active'
}

function Check-CustomSelection {
    $payload = Named ($labels.select -f 'payload.bin') -Actionable
    $sample = Named ($labels.select -f 'sample.mkv') -Actionable
    if ($payload.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -ne
            [Windows.Automation.ToggleState]::On -or
        $sample.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -ne
            [Windows.Automation.ToggleState]::Off) { throw 'The editor changed the reviewed files' }
    if ((Get-UiDescription $windowHandle $labels.folder -Focusable) -cne $case.destination) {
        throw 'The editor changed the reviewed destination'
    }
}

function Check-LateStart {
    # Keep a non-default selection in a non-default folder. The remaining
    # large file fits alone, but not alongside the first transfer.
    Click-Item ($labels.select -f 'sample.mkv')
    $null = Wait-Until 'the custom selection fits before the first transfer starts' {
        (Named ($labels.count -f 1, 2)) -and (Named $labels.add -Actionable).Current.IsEnabled -and
            (@((Controls) | ForEach-Object { Label $_ }) -clike $labels.free)
    }
    Check-CustomSelection
    Save-Frame 'late-approved'
    Start-Existing
    if (-not (Named $labels.add -Actionable).Current.IsEnabled) {
        throw 'The draft refreshed before confirmation could exercise the engine recheck'
    }
    Click-Item $labels.add
    Check-Draft 'late-rejected' $false @{}
    Check-CustomSelection
    Click-Item $labels.cancel
}

function Check-Detached {
    Click-Item $labels.detach
    $title = $labels.caption + ' ' + [char]0xb7 + ' ' + $case.names[1] + ' ' + [char]0xb7 + ' RustTorrent'
    $windowHandle = Wait-Until $title {
        $handle = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    try {
        $action = if ($case.late) { $labels.add } else { $labels.wait }
        $null = Wait-Until 'detached space review' { (Named $action -Actionable).Current.IsEnabled }
        Start-Sleep -Milliseconds 300
        # The minimum height can change as the destination wraps at minimum width.
        foreach ($pass in 1,2) {
            $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
            if (-not [SmokeWindow]::MoveWindow($windowHandle, 40, 40, $minimum.X, $minimum.Y, $true)) {
                throw 'Cannot set the native minimum size'
            }
            Start-Sleep -Milliseconds 400
        }
        $outer = [SmokeWindow+Rect]::new()
        $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer) -or
            $outer.Right - $outer.Left -ne $minimum.X -or $outer.Bottom - $outer.Top -ne $minimum.Y) {
            throw 'The import window did not reach the reported minimum'
        }
        if ($case.late) {
            Check-LateStart
        } else {
            Check-Editor 'detached'
            if ($case.paused) { Click-Item $labels.pauseAdd } else { Click-Item $labels.wait }
        }
        $null = Wait-Until 'closed import editor' { -not [SmokeWindow]::IsWindowVisible($windowHandle) } 25
    } catch {
        try { Save-Frame 'failed-detached' } catch {}
        throw
    }
}

function Check-Final([string]$stage) {
    $expected = if ($case.paused) { $labels.held } else { $labels.running }
    $null = Wait-Until "expected queue state after $stage" {
        (Row-State 0) -ceq $labels.paused -and (Row-State 1) -ceq $expected
    } 32
    Start-Sleep -Milliseconds 2100
    if ((Row-State 0) -cne $labels.paused -or (Row-State 1) -cne $expected) {
        throw "Lost intent after $stage"
    }
    Save-Frame $stage
}

function Check-Added {
    Resize-Client 968 600
    $expected = if ($case.paused) { $labels.held } else { $labels.waiting }
    $null = Wait-Until 'only the initial download running after import' {
        (Row-State 0) -ceq $labels.running -and (Row-State 1) -ceq $expected
    }
    Start-Sleep -Milliseconds 2000
    if ((Row-State 1) -cne $expected) { throw 'Import began before space was available' }
    if (-not $case.paused) {
        $null = Wait-Until 'cancel wait available from recovery' { (Named $labels.cancelWait -Actionable).Current.IsEnabled }
    }
    Save-Frame 'imported'
    Click-Item $case.names[0]
    Click-Item $labels.pause
    Check-Final 'released'
    Close-Manager
    if ($case.paused) {
        Open-Manager
        Check-Final 'restart'
        Close-Manager
    }
}

try {
    Open-Manager -Import
    if (-not $case.late) { Check-Editor 'attached' }
    Check-Detached
    if ($case.late) {
        if ((Row-State 0) -cne $labels.running -or (Named $case.names[1])) { throw 'Stale import changed the library' }
        Save-Frame 'late-library'
        Close-Manager
    } else {
        Check-Added
    }
    $code = 0
} catch {
    $detail = ($_ | Out-String) + $_.ScriptStackTrace
    try { Save-Frame 'failed' } catch {}
    try { $detail += [Environment]::NewLine + "First $(Row-State 0), second $(Row-State 1)" } catch {}
    try { $detail += [Environment]::NewLine + ((Controls | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    $detail | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    $code = 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $code
