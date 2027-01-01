param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$L = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'labels.json') | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero
$layoutIssues = [Collections.Generic.List[string]]::new()

function Step([string]$message) { [IO.File]::AppendAllText((Join-Path $Work 'progress.txt'), "$message`n") }
function Start-Client([string]$arguments) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $start.Arguments = $arguments
    [Diagnostics.Process]::Start($start)
}
function Deliver([string[]]$paths) {
    $argsText = ($paths | ForEach-Object { '"' + $_ + '"' }) -join ' '
    $sender = Start-Client $argsText
    try {
        if (-not $sender.WaitForExit(12000) -or $sender.ExitCode -ne 0) { throw 'Handoff failed' }
    } finally { $sender.Dispose() }
}
function Count-Label([int]$number) { $L.count.Replace('{0}', [string]$number) }
function Folder-Line([string]$name) {
    (Controls) | Where-Object { (Label $_) -clike ("*\" + $name) } | Select-Object -First 1
}
function Wait-Count([int]$number) {
    $text = Count-Label $number
    $null = Wait-Until $text { Named $text -Actionable }
}
function Save-Frame([string]$name) {
    if (-not $Capture) { return }
    Start-Sleep -Milliseconds 350
    $image = Get-WindowBitmap -IncludeCaption
    try { $image.Save((Join-Path $Work ($name + '.png')), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}
function Bounds([string]$label) {
    $node = Wait-Until $label { Named $label }
    $rect = $node.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client bounds' }
    @{ left = $rect.Left - $origin.X; top = $rect.Top - $origin.Y; right = $rect.Right - $origin.X; bottom = $rect.Bottom - $origin.Y }
}
function Heading-Label {
    $node = Named $L.title
    if (-not $node) { $node = Named $L.short }
    if ($node) { Label $node }
}
function Ink-Bounds($frame, [int]$left, [int]$top, [int]$right, [int]$bottom) {
    $ink = @{ left = $right; top = $bottom; right = -1; bottom = -1 }
    for ($x = $left; $x -lt $right; $x++) {
        for ($y = $top; $y -lt $bottom; $y++) {
            $p = $frame.GetPixel($x, $y)
            $luma = (3 * $p.R + 6 * $p.G + $p.B) / 10
            if (($L.dark -and $luma -gt 145) -or (-not $L.dark -and $luma -lt 125)) {
                $ink.left = [Math]::Min($ink.left, $x)
                $ink.top = [Math]::Min($ink.top, $y)
                $ink.right = [Math]::Max($ink.right, $x)
                $ink.bottom = [Math]::Max($ink.bottom, $y)
            }
        }
    }
    if ($ink.right -lt 0) { throw "Expected painted text or arrow at $left,$top … $right,$bottom" }
    $ink
}
function Check-HeaderPaint($frame, $title, $button) {
    # Compare ink with the painted edges. UIA can round a fractional origin to
    # the previous physical pixel, even though both controls are the same size.
    $sampleY = $button.top + 6
    $fill = $frame.GetPixel([int](($button.left + $button.right) / 2), $sampleY).ToArgb()
    $edge = @((($button.left - 3)..($button.right + 3)) | Where-Object { $frame.GetPixel($_, $sampleY).ToArgb() -eq $fill })
    $left = $edge[0]; $right = $edge[-1] + 1
    $word = Ink-Bounds $frame $title.left $title.top ([Math]::Min($title.right + 1, $left)) $title.bottom
    $value = Ink-Bounds $frame ($left + 3) ($button.top + 6) ($right - 20) ($button.bottom - 6)
    $arrow = Ink-Bounds $frame ($right - 20) ($button.top + 6) ($right - 3) ($button.bottom - 6)
    $paint = @{ textToButton = $left - $word.right; textInset = $value.left - $left
        arrowInset = $right - 1 - $arrow.right
        valueOffsetY = ($value.bottom + $value.top + 1 - $button.top - $button.bottom) / 2
        arrowOffsetY = ($arrow.bottom + $arrow.top + 1 - $button.top - $button.bottom) / 2 }
    $paint | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'paint.json') -Encoding UTF8
    if ($paint.textToButton -lt 6 -or $paint.textInset -lt 6 -or $paint.arrowInset -lt 6 -or
        [Math]::Abs($paint.valueOffsetY) -gt 3 -or [Math]::Abs($paint.arrowOffsetY) -gt 1.5) {
        $layoutIssues.Add("Queue heading, text or arrow lacks clearance: $($paint | ConvertTo-Json -Compress)")
    }
}
function Set-ClientSize([int]$width, [int]$height) {
    $outer = [SmokeWindow+Rect]::new()
    $inner = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$inner)) { throw 'Missing native frame' }
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 48, 36, ($outer.Right - $outer.Left - $inner.Right + $width),
            ($outer.Bottom - $outer.Top - $inner.Bottom + $height), $true)) { throw 'Failed to resize duplicate review' }
    $null = Wait-Until "client width $width and height $height" {
        [SmokeWindow]::GetClientRect($windowHandle, [ref]$inner) -and $inner.Right -eq $width -and $inner.Bottom -eq $height
    }
    Start-Sleep -Milliseconds 250
}
function Check-MinimumFooter {
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    [void][SmokeWindow]::MoveWindow($windowHandle, 48, 36, $minimum.X, $minimum.Y, $true)
    $client = [SmokeWindow+Rect]::new()
    $null = Wait-Until 'minimum duplicate frame applied' {
        $outer = [SmokeWindow+Rect]::new()
        [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer) -and ($outer.Right - $outer.Left) -eq $minimum.X -and
            ($outer.Bottom - $outer.Top) -eq $minimum.Y -and [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)
    }
    Start-Sleep -Milliseconds 250
    $heading = Bounds (Count-Label 1)
    $footer = @{ show = Bounds $L.show; merge = Bounds $L.merge; cancel = Bounds $L.cancel }
    $footerTop = $footer.show.top
    foreach ($rect in $footer.Values) {
        if ($rect.left -lt 6 -or $rect.right -gt $client.Right - 6 -or $rect.top -lt $heading.bottom + 16 -or
            $rect.bottom -gt $client.Bottom - 6 -or [Math]::Abs($rect.top - $footerTop) -gt 1) {
            throw "An action left the fixed footer at the minimum native size $($client.Right) x $($client.Bottom)"
        }
    }
    Save-Frame 'minimum'
    # Scroll the clipped details to their final summary. The header and footer
    # must maintain their vertical positions while the selected tracker changes.
    $point = [SmokeWindow+Point]::new()
    $point.X = 32
    $point.Y = [int](($heading.bottom + $footerTop) / 2)
    $local = ($point.Y -shl 16) -bor $point.X
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$point)) { throw 'Missing screen point' }
    $screen = ($point.Y -shl 16) -bor ($point.X -band 65535)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x0086, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    foreach ($tick in 0..7) {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]($local + $tick % 2))
        [void][SmokeWindow]::PostMessage($windowHandle, 0x020A, [IntPtr](-120 -shl 16), [IntPtr]$screen)
        Start-Sleep -Milliseconds 35
    }
    $summary = $L.selected.Replace('{0}', '2').Replace('{1}', '2')
    $null = Wait-Until 'last selection summary visible between the header and footer' {
        $line = Named $summary
        if (-not $line) { return }
        $at = Bounds $summary
        $at.top -ge $heading.bottom -and $at.bottom -le $footerTop - 4
    }
    $after = Bounds $L.show
    if ($after.top -ne $footerTop -or (Bounds (Count-Label 1)).top -ne $heading.top) { throw 'Scrolling displaced the duplicate actions' }
    Save-Frame 'minimum-scrolled'
    (Named $L.show -Actionable).SetFocus()
    $null = Wait-Until 'keyboard focus on Show' { (Named $L.show -Actionable).Current.HasKeyboardFocus }
    foreach ($next in $L.merge, $L.cancel) {
        [TrackerText]::Press($windowHandle, 9)
        $null = Wait-Until "keyboard focus on $next" { (Named $next -Actionable).Current.HasKeyboardFocus }
    }
    @{ width = $client.Right; height = $client.Bottom; footer = $footer; summary = (Bounds $summary) } |
        ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $Work 'minimum.json') -Encoding UTF8
}
try {
    Step 'Open the public duplicate in the manager'
    $app = Start-Client ''
    $windowHandle = Wait-Until 'manager' {
        $found = [SmokeWindow]::Find($app.Id)
        if ($found -ne [IntPtr]::Zero) { $found }
    } 25
    $manager = $windowHandle
    [void][SmokeWindow]::MoveWindow($windowHandle, 48, 36, 950, 680, $true)
    Deliver @($case.file)
    $null = Wait-Until 'single duplicate under review' { (Named $L.title) -and (Named $L.show) }
    foreach ($n in 0, 1) { if (Named (Count-Label $n)) { throw 'Unexpected counter for a single review' } }
    $coast = Join-Path $Work 'Coast\Map.torrent'
    $lake = Join-Path $Work 'Lake\Map.torrent'
    Step 'Deliver two files, then one new file plus a repeat'
    Deliver @($case.privateFile, $coast)
    Wait-Count 2
    Deliver @($lake, $coast)
    Wait-Count 3
    $attachedTitle = Bounds (Wait-Until 'heading next to the attached counter' { Heading-Label })
    $attachedCount = Bounds (Count-Label 3)
    if ($attachedTitle.right -gt $attachedCount.left -and $attachedTitle.bottom -gt $attachedCount.top -and
        $attachedTitle.top -lt $attachedCount.bottom) { $layoutIssues.Add('Attached heading overlaps the queue') }
    Save-Frame 'attached'
    Step 'Detach the original while the private transfer opens in the manager'
    Invoke-Button $L.detach
    $child = Wait-Until 'detached public duplicate' {
        $found = [SmokeWindow]::FindTitle($app.Id, ($L.title + ' · ' + $case.name + ' · RustTorrent'))
        if ($found -ne [IntPtr]::Zero) { $found }
    }
    Wait-Count 2
    $null = Wait-Until 'private duplicate in manager' { (Named $case.private) -and (Named $L.show) -and -not (Named $L.merge) }
    $windowHandle = $child
    Step 'Measure the 340-pixel client, title, footer and queue button'
    Set-ClientSize 340 320
    Wait-Count 2
    $coords = @{ title = Bounds (Wait-Until 'compact duplicate heading' { Heading-Label }); waiting = Bounds (Count-Label 2); dock = Bounds $L.dock
        name = Bounds $case.name; cancel = Bounds $L.cancel; show = Bounds $L.show; merge = Bounds $L.merge }
    $coords | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'bounds.json') -Encoding UTF8
    Save-Frame 'detached'
    Start-Sleep -Milliseconds 220
    $client = Get-WindowBitmap
    try {
        Check-HeaderPaint $client $coords.title $coords.waiting
        if ($Capture) { $client.Save((Join-Path $Work 'client.png'), [Drawing.Imaging.ImageFormat]::Png) }
    } finally { $client.Dispose() }
    foreach ($key in $coords.Keys) {
        $rect = $coords[$key]
        if ($rect.left -lt 0 -or $rect.top -lt 0 -or $rect.right -gt 340 -or $rect.bottom -gt 320 -or
            $rect.right -le $rect.left -or $rect.bottom -le $rect.top) { $layoutIssues.Add("Detached $key falls outside client bounds") }
    }
    if (($coords.title.right -gt $coords.waiting.left -and $coords.title.bottom -gt $coords.waiting.top -and
        $coords.title.top -lt $coords.waiting.bottom) -or $coords.waiting.right -gt $coords.dock.left -or
        $coords.name.top -lt $coords.title.bottom) {
        $layoutIssues.Add('Detached heading, queue or name overlaps another control')
    }
    Open-FileView (Count-Label 2)
    Step 'Read the two folders and omit only the Lake copy'
    $null = Wait-Until 'same-name documents have distinct folder cues' { (Named $L.waiting) -and
        (Folder-Line 'Coast') -and (Folder-Line 'Lake') }
    Save-Frame 'menu'
    $skip = $L.skip.Replace('{0}', 'Map.torrent')
    $null = Wait-Until 'first same-name skip button has a folder description' {
        (Get-UiDescription $windowHandle $skip -Focusable) -ceq (Split-Path -LiteralPath $coast)
    }
    Invoke-Control 'skip the Lake copy' {
        $label = Folder-Line 'Lake'
        if (-not $label) { return }
        $middle = $label.Current.BoundingRectangle.Top + $label.Current.BoundingRectangle.Height / 2
        (Controls) | Where-Object {
            (Label $_) -ceq $skip -and $_.Current.BoundingRectangle.Top -le $middle -and $_.Current.BoundingRectangle.Bottom -ge $middle
        } | Select-Object -First 1
    }
    Wait-Count 1
    Step 'Scroll the duplicate at its OS minimum and tab through its three actions'
    Check-MinimumFooter
    $windowHandle = $manager
    Wait-Count 1
    Step 'Verify the remaining Coast copy in the manager'
    Open-FileView (Count-Label 1)
    $null = Wait-Until 'remaining Coast copy' { (Named $L.waiting) -and (Folder-Line 'Coast') -and -not (Folder-Line 'Lake') }
    [TrackerText]::Press($manager, 27)
    $null = Wait-Until 'popup closed without cancelling the review' { -not (Named $L.waiting) -and (Named $L.show) }
    [void][SmokeWindow]::PostMessage($child, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    Step 'Close the private duplicate and then the final public offer'
    Invoke-Button $L.cancel
    $null = Wait-Until 'last public duplicate' { (Named $L.show) -and (Named $L.merge) -and -not (Named (Count-Label 1)) }
    Invoke-Button $L.cancel
    $null = Wait-Until 'queue drained' { -not (Named $L.show) }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Manager did not exit cleanly' }
    if ($layoutIssues.Count) { throw ($layoutIssues -join [Environment]::NewLine) }
    exit 0
} catch {
    $problem = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $problem += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
        try { Save-Frame 'failed' } catch { }
    }
    [IO.File]::WriteAllText((Join-Path $Work 'error.txt'), $problem)
    exit 1
}
