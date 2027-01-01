# Runs only on the private desktop created by smoke_windows_magnet_batch.py.
param([string]$Application, [string]$Work, [string]$Mode, [switch]$Capture, [switch]$Compatibility)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$labels = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'labels.json') | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero
$childTitle = $labels.title + ' · RustTorrent'

function Save-BatchFrame([string]$stage) {
    if (-not $Capture) { return }
    Start-Sleep -Milliseconds 300
    $image = Get-WindowBitmap -IncludeCaption
    try { $image.Save((Join-Path $Work "$layout-$stage.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Get-MagnetField([string]$caption) {
    foreach ($node in (Controls)) {
        if ($node.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and
            $node.Current.Name -ceq $caption) { return $node }
    }
}

function Get-MagnetValue([string]$caption) {
    $field = Get-MagnetField $caption
    if ($field) {
        $value = $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
        return ($value -replace "`r`n", "`n")
    }
}

function Send-MagnetLetter([string]$prefix, [char]$letter, [string]$suffix) {
    # Let the editor's own thread translate a single letter. A synthetic
    # WM_CHAR can arrive after winit has already consumed the preceding key.
    $key = [int][char]::ToUpperInvariant($letter)
    $down = 1 -bor ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$down)) {
        throw 'Correction key down failed'
    }
    try {
        $null = Wait-Until "translated letter after $($prefix.Length) characters" {
            (Get-MagnetValue $labels.links) -ceq ($prefix + $letter + $suffix)
        }
    } finally {
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($down -bor 0xc0000000))) {
            throw 'Correction key up failed'
        }
    }
}

function Add-MagnetText([string]$prefix, [string]$text, [string]$suffix = '') {
    # Winit coalesces consecutive WM_CHAR events. Check each short run on the
    # private HWND without ever writing a link to the shared Windows clipboard.
    for ($index = 0; $index -lt $text.Length; $index += 8) {
        $chunk = $text.Substring($index, [Math]::Min(8, $text.Length - $index))
        if ($chunk -cmatch '^[a-z]$') {
            Send-MagnetLetter $prefix $chunk[0] $suffix
            return
        }
        [TrackerText]::Type($windowHandle, $chunk)
        $prefix += $chunk
        $null = Wait-Until "draft through character $($prefix.Length)" {
            (Get-MagnetValue $labels.links) -ceq ($prefix + $suffix)
        }
    }
}

function Test-MagnetHeading([string]$caption, [string]$otherMode) {
    $toggle = Wait-Until "mode switch beside $caption" { Named $otherMode -Actionable }
    $field = Get-MagnetField $caption
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing editor origin' }
    $button = $toggle.Current.BoundingRectangle
    $entry = $field.Current.BoundingRectangle
    # Use the same vertical slice on both sides, including the full caption
    # row. This catches a label rendered above its neighbour's baseline.
    $y = [int]($button.Top - $origin.Y + 3)
    $x = [int]($entry.Left - $origin.X)
    $right = [int]($button.Left - $origin.X)
    $height = [int]($button.Height - 6)
    $label = [Drawing.Rectangle]::new($x, $y, ($right - $x - 5), $height)
    $action = [Drawing.Rectangle]::new(($right + 6), $y, ([int]$button.Width - 12), $height)
    Start-Sleep -Milliseconds 180
    $frame = Get-WindowBitmap
    try {
        $a = Get-TextBaseline $frame $label ($frame.GetPixel(($label.Right - 1), $y))
        $b = Get-TextBaseline $frame $action ($frame.GetPixel($action.Left, $y))
        if ([Math]::Abs($a - $b) -gt 1) { throw "Heading baselines differ in $layout ($caption = $a, $otherMode = $b)" }
        if ($entry.Top - $button.Bottom -lt 6) { throw 'The mode switch touches the link field' }
    } finally { $frame.Dispose() }
}

function Wait-BatchFooter([bool]$enabled, [string]$warning, [int]$distinct = 2, [int]$repeated = 1) {
    $status = if ($enabled) { $labels.result -f $distinct, $repeated }
              elseif ($warning) { $warning } else { $labels.invalid -f 3 }
    $null = Wait-Until "Review links enabled=$enabled" {
        $review = Named $labels.review -Actionable
        $review -and $review.Current.IsEnabled -eq $enabled -and (Named $status)
    }
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Missing editor bounds' }
    $cancel = (Named $labels.cancel -Actionable).Current.BoundingRectangle
    $review = (Named $labels.review -Actionable).Current.BoundingRectangle
    if ($cancel.IsEmpty -or $review.IsEmpty -or $cancel.Right -ge $review.Left -or
        [Math]::Abs($cancel.Top - $review.Top) -gt 1 -or [Math]::Abs($cancel.Bottom - $review.Bottom) -gt 1 -or
        $cancel.Left -lt $origin.X -or $review.Right -gt $origin.X + $client.Right -or
        $review.Bottom -gt $origin.Y + $client.Bottom -or $review.Top -lt $origin.Y) {
        throw "Review and Cancel do not fit on the same footer row ($cancel, $review)"
    }
    return @($cancel, $review)
}

function Assert-BatchFooter($before, $after) {
    for ($index = 0; $index -lt $before.Count; $index++) {
        foreach ($edge in 'Left', 'Top', 'Right', 'Bottom') {
            if ([Math]::Abs($before[$index].$edge - $after[$index].$edge) -gt 1) {
                throw "Footer button $index moved at $edge after a link correction"
            }
        }
    }
}

function Select-InvalidMagnet($issue, [switch]$Keyboard) {
    $status = $issue.status
    $button = Wait-Until "action for physical line $($issue.line)" {
        $node = Named $status -Actionable
        if ($node -and $node.Current.IsEnabled) { $node }
    }
    if ($Compatibility) {
        $null = Wait-Until "accessible explanation on line $($issue.line)" {
            (Get-UiDescription $windowHandle $labels.links -Focusable) -ceq $status
        }
        $bounds = $button.Current.BoundingRectangle
        $footer = (Named $labels.cancel -Actionable).Current.BoundingRectangle
        $field = (Get-MagnetField $labels.links).Current.BoundingRectangle
        if ($bounds.IsEmpty -or $bounds.Bottom -gt $footer.Top -or $bounds.Right -gt $field.Right + 8) {
            throw "The warning for line $($issue.line) does not fit above the footer"
        }
    }
    if ($Keyboard) {
        $button.SetFocus()
        $null = Wait-Until 'keyboard focus on the first error' { (Named $status -Actionable).Current.HasKeyboardFocus }
        [TrackerText]::Press($windowHandle, 13)
    } else {
        $rect = $button.Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing editor origin' }
        $x = [int]($rect.Left + $rect.Width / 2 - $origin.X)
        $y = [int]($rect.Top + $rect.Height / 2 - $origin.Y)
        $point = [IntPtr](($y -shl 16) -bor ($x -band 65535))
        foreach ($message in 0x200, 0x201, 0x202) {
            if (-not [SmokeWindow]::PostMessage($windowHandle, $message, [IntPtr][int]($message -eq 0x201), $point)) {
                throw 'Windows did not receive the click on the second error'
            }
        }
    }
    $null = Wait-Until "exact selection visible on line $($issue.line)" {
        $field = Get-MagnetField $labels.links
        if (-not $field -or -not $field.Current.HasKeyboardFocus) { return $false }
        $selected = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()
        if ($selected.Count -ne 1 -or $selected[0].GetText(-1) -cne $issue.invalid) { return $false }
        $upper = (Named $labels.back -Actionable).Current.BoundingRectangle.Bottom
        $lower = (Named $status -Actionable).Current.BoundingRectangle.Top
        $rects = $selected[0].GetBoundingRectangles()
        $rects.Count -gt 0 -and @($rects | Where-Object {
            $_.IsEmpty -or $_.Height -le 0 -or $_.Width -le 0 -or $_.Top -lt $upper -or $_.Bottom -gt $lower
        }).Count -eq 0
    }
}

function Test-MagnetCorrections($case) {
    $draft = ''
    foreach ($line in $case.lines) {
        if ($draft) {
            [TrackerText]::Press($windowHandle, 13)
            $draft += "`n"
            $null = Wait-Until 'line break in the long draft' { (Get-MagnetValue $labels.links) -ceq $draft }
        }
        Add-MagnetText $draft $line
        $draft += $line
    }
    for ($index = 0; $index -lt $case.errors.Count; $index++) {
        $issue = $case.errors[$index]
        $current = Wait-BatchFooter $false -warning $issue.status
        if ($index -eq 0) {
            $baseline = $current
            if ($Compatibility) { Save-BatchFrame 'initial' } else { Save-BatchFrame 'offscreen' }
        } else { Assert-BatchFooter $baseline $current }
        Select-InvalidMagnet $issue -Keyboard:($index -eq 0)
        Save-BatchFrame "selected-$($issue.line)"
        # Replacing the selection must keep the padding, blank lines, Unicode
        # names and every other link byte-for-byte intact.
        $offset = $draft.IndexOf($issue.invalid, [StringComparison]::Ordinal)
        $before = $draft.Substring(0, $offset)
        $after = $draft.Substring($offset + $issue.invalid.Length)
        $first = $issue.replacement[0]
        Send-MagnetLetter $before $first $after
        Add-MagnetText ($before + $first) $issue.replacement.Substring(1) $after
        $draft = $before + $issue.replacement + $after
    }
    $current = Wait-BatchFooter $true -distinct $case.distinct -repeated $case.repeated
    Assert-BatchFooter $baseline $current
    if ($Compatibility) {
        Save-BatchFrame 'corrected'
        return
    }
    # Leave the same editor empty for the duplicate and queue checks below.
    $field = Get-MagnetField $labels.links
    $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).DocumentRange.Select()
    $null = Wait-Until 'long draft selected without submitting' {
        $field = Get-MagnetField $labels.links
        $selection = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()
        $selection.Count -eq 1 -and ($selection[0].GetText(-1) -replace "`r`n", "`n") -ceq $draft
    }
    [TrackerText]::Press($windowHandle, 8)
    $null = Wait-Until 'blank draft after clearing the corrected links' { (Get-MagnetValue $labels.links) -ceq '' }
}

function Wait-ManualReview([string]$link) {
    $null = Wait-Until 'editable single magnet with View files awaiting confirmation' {
        $child = [SmokeWindow]::FindTitle($app.Id, $childTitle)
        $script:windowHandle = if ($child -ne [IntPtr]::Zero) { $child } else { $manager }
        (Get-MagnetValue $labels.single) -ceq $link -and (Named $labels.view -Actionable).Current.IsEnabled
    }
}

function Set-CompactMagnetEditor([string]$draft) {
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 80, 80, 390, 310, $true)) {
        throw 'Could not resize the private review window'
    }
    $null = Wait-Until 'unchanged draft in the compact editor' {
        $edit = Get-MagnetField $labels.links
        $edit -and $edit.Current.BoundingRectangle.Width -lt 380 -and (Get-MagnetValue $labels.links) -ceq $draft
    }
}

function Test-MagnetDraft {
    $script:windowHandle = $manager
    Invoke-Modified 17 -Activate {
        [SelectionModifier]::ModifierEvent($windowHandle, 0x4c, $true)
        [SelectionModifier]::ModifierEvent($windowHandle, 0x4c, $false)
        $null = Wait-Until 'Ctrl+L opens a blank magnet' {
            (Get-MagnetValue $labels.single) -ceq '' -and (Named $labels.multiple -Actionable)
        }
    }
    Test-MagnetHeading $labels.single $labels.multiple
    Invoke-Button $labels.multiple
    $null = Wait-Until 'empty multiline field' { (Get-MagnetValue $labels.links) -ceq '' }
    if ($layout -eq 'detached') {
        Invoke-Button $labels.detach
        $script:windowHandle = Wait-Until 'detached magnet editor' {
            $child = [SmokeWindow]::FindTitle($app.Id, $childTitle)
            if ($child -ne [IntPtr]::Zero) { $child }
        }
        $null = Wait-Until 'the detached editor kept its mode' { (Named $labels.dock) -and (Get-MagnetField $labels.links) }
    }
    Test-MagnetHeading $labels.links $labels.back
    (Get-MagnetField $labels.links).SetFocus()
    $null = Wait-Until 'multiline input focused' { (Get-MagnetField $labels.links).Current.HasKeyboardFocus }
    $case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'corrections.json') | ConvertFrom-Json
    if ($Compatibility -and $layout -eq 'detached') {
        Set-CompactMagnetEditor ''
    }
    Test-MagnetCorrections $case
    if ($Compatibility) {
        Test-ReviewQueue $case.first $case.second
        return
    }
    # No trackers, explicit peers or incoming connections are required.
    $first = 'magnet:?xt=urn:btih:' + ('1' * 40) + '&dn=Coast'
    $incomplete = 'magnet:?xt=urn:btih:' + ('2' * 39)
    $suffix = '2&dn=Lake'
    $second = $incomplete + $suffix
    $prefix = ''
    foreach ($line in $first, $first, $incomplete) {
        if ($prefix) {
            [TrackerText]::Press($windowHandle, 13)
            $prefix += "`n"
            $null = Wait-Until 'Enter inserted a line break' { (Get-MagnetValue $labels.links) -ceq $prefix }
        }
        Add-MagnetText $prefix $line
        $prefix += $line
    }
    $before = Wait-BatchFooter $false
    Save-BatchFrame 'invalid'
    Add-MagnetText $prefix $suffix
    $after = Wait-BatchFooter $true
    Assert-BatchFooter $before $after
    Save-BatchFrame 'valid'
    if ($layout -eq 'detached') {
        Set-CompactMagnetEditor ($prefix + $suffix)
        $null = Wait-BatchFooter $true
        Save-BatchFrame 'compact'
    }
    Test-ReviewQueue $first $second
}

function Test-ReviewQueue([string]$first, [string]$second) {
    Invoke-Button $labels.review
    Wait-ManualReview $first
    $counter = $labels.count -f 1
    $null = Wait-Until 'one distinct link waiting' { Named $counter -Actionable }
    $inbox = Join-Path $Work 'profile\open-requests'
    if ((Test-Path -LiteralPath $inbox) -and (Get-ChildItem -LiteralPath $inbox -File)) {
        throw 'The manual draft was written to the shell inbox'
    }
    Save-BatchFrame 'first'
    if (-not $Compatibility) {
        Open-FileView $counter
        $null = Wait-Until 'only the second magnet is waiting' {
            (Named $labels.waiting) -and (Named ($labels.skip -f 'Lake') -Actionable) -and
                -not (Named ($labels.skip -f 'Coast') -Actionable)
        }
        Save-BatchFrame 'queue'
        [TrackerText]::Press($windowHandle, 27)
        $null = Wait-Until 'Escape closed only the pending list' {
            -not (Named $labels.waiting) -and (Get-MagnetValue $labels.single) -ceq $first
        }
    }
    Invoke-Button $labels.cancel
    Wait-ManualReview $second
    if (Named $counter -Actionable) { throw 'A duplicate remained in the queue' }
    Save-BatchFrame 'second'
    Invoke-Button $labels.cancel
    $script:windowHandle = $manager
    $null = Wait-Until 'both manual reviews closed' {
        [SmokeWindow]::FindTitle($app.Id, $childTitle) -eq [IntPtr]::Zero -and
            (Named $labels.open -Actionable) -and -not (Get-MagnetField $labels.single)
    }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'private library' {
        $found = [SmokeWindow]::Find($app.Id)
        if ($found -ne [IntPtr]::Zero) { $found }
    } 25
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 48, 36, 1120, 720, $true)
    $null = Wait-Until 'library toolbar' { Named $labels.open -Actionable }
    foreach ($layout in 'attached', 'detached') {
        if ($Mode -eq 'both' -or $layout -eq $Mode) { Test-MagnetDraft }
    }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'The library did not exit cleanly' }
    exit 0
} catch {
    $problem = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { Save-BatchFrame 'failure' } catch { }
    }
    [IO.File]::WriteAllText((Join-Path $Work 'error.txt'), $problem)
    exit 1
}
