# Compare the live bandwidth policy with edits in a detached settings window.
param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$labels = Get-Content -LiteralPath (Join-Path $Work 'labels.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$profileDir = Join-Path $Work 'profile'
$config = Join-Path $profileDir 'session/bandwidth.json'
$app = $null
$windowHandle = [IntPtr]::Zero
$normalRateInk = @{}
$helpLayout = [ordered]@{}

function Phase([string]$name) {
    [IO.File]::WriteAllText((Join-Path $Work 'phase'), $name)
}

function Next-Change([string]$kind = 'forecast') {
    if ($labels.forecastDate -eq [DateTime]::Today.ToString('yyyy-MM-dd', [Globalization.CultureInfo]::InvariantCulture)) {
        return $labels.($kind + 'Today')
    }
    return $labels.($kind + 'Tomorrow')
}

function Current-Anchor([string]$label, [string]$kind) {
    # The local day can change between a UIA query and a painted frame.
    if ($label -in $labels.forecastToday,$labels.forecastTomorrow) { return Next-Change }
    if ($kind -and $label.StartsWith($labels.pendingVerb)) { return Next-Change $kind }
    return $label
}

function Edit-Time([string]$name, [string]$value) {
    Phase "editing '$name' to '$value'"
    $field = Wait-Until $name { Named $name -Actionable }
    $field.SetFocus()
    $null = Wait-Until "focus in '$name'" { (Named $name -Actionable).Current.HasKeyboardFocus }
    $text = [Windows.Automation.TextPattern]::Pattern
    $range = $field.GetCurrentPattern($text).DocumentRange
    $before = $range.GetText(-1)
    $range.Select()
    $null = Wait-Until "selected '$before'" {
        (Named $name -Actionable).GetCurrentPattern($text).GetSelection()[0].GetText(-1) -ceq $before
    }
    [TrackerText]::Type($windowHandle, $value)
    $null = Wait-Until "'$name' reads '$value'" {
        (Named $name -Actionable).GetCurrentPattern($text).DocumentRange.GetText(-1) -ceq $value
    }
}

function Check-TimeWarning($image, $frame) {
    # The warning triangle occupies the gutter between the left edge of
    # the first clock and the beginning of its validation message.
    $clock = (Named $labels.start -Actionable).Current.BoundingRectangle
    $message = (Named $labels.invalid).Current.BoundingRectangle
    $left = [int]($clock.Left - $frame.Left)
    $right = [int]($message.Left - $frame.Left)
    $top = [int]($message.Top - $frame.Top)
    $bottom = [int]($message.Bottom - $frame.Top)
    $firstX, $lastX, $firstY, $lastY = $right, $left, $bottom, $top
    for ($y = $top; $y -lt $bottom; $y++) {
        for ($x = $left; $x -lt $right; $x++) {
            $pixel = $image.GetPixel($x, $y)
            if ([int]$pixel.R - $pixel.B -lt 48) { continue }
            $firstX = [Math]::Min($firstX, $x); $lastX = [Math]::Max($lastX, $x)
            $firstY = [Math]::Min($firstY, $y); $lastY = $y
        }
    }
    if ($lastX - $firstX -lt 8 -or $lastY - $firstY -lt 8 -or $right - $lastX -lt 5) {
        throw 'The incomplete time warning icon is missing, clipped or touching its text'
    }
}

function Check-Glyphs($image, $frame, $node, [string]$label, [switch]$InputField) {
    $r = $node.Current.BoundingRectangle
    $x0 = [int]($r.Left - $frame.Left)
    $x1 = [int]($r.Right - $frame.Left)
    $y0 = [int]($r.Top - $frame.Top)
    $y1 = [int]($r.Bottom - $frame.Top)
    $sample = $x0 - 2
    if ($InputField) {
        # Sample the field fill and exclude any outline at its edges.
        $sample = $x0 + 4; $x0 += 2; $x1 -= 2; $y0 += 3; $y1 -= 3
    }
    $firstX, $lastX, $firstY, $lastY = $x1, $x0, $y1, $y0
    $inkRows = 0
    for ($y = $y0; $y -lt $y1; $y++) {
        $background = $image.GetPixel($sample, $y)
        $rowHasInk = $false
        for ($x = $x0; $x -lt $x1; $x++) {
            # The red channel alone cannot distinguish a red warning from a white panel.
            $pixel = $image.GetPixel($x, $y)
            if ([Math]::Abs([int]$pixel.R - $background.R) -lt 48 -and
                [Math]::Abs([int]$pixel.G - $background.G) -lt 48 -and
                [Math]::Abs([int]$pixel.B - $background.B) -lt 48) { continue }
            $rowHasInk = $true
            if (-not $InputField) { break }
            $firstX = [Math]::Min($firstX, $x); $lastX = [Math]::Max($lastX, $x)
        }
        if ($rowHasInk) { $inkRows++; $firstY = [Math]::Min($firstY,$y); $lastY = $y }
    }
    if ($inkRows -lt 8) { throw "Only $inkRows glyph rows of '$label' were painted" }
    if ($InputField) {
        $width = $lastX - $firstX + 1
        if ($width -lt 3 * $label.Length -or [Math]::Min($firstX - $x0, $x1 - $lastX - 1) -lt 4 -or
            $firstY -le $y0 -or $lastY -ge $y1 - 1) {
            throw "The formatted value '$label' is incomplete or touches its field edge (ink width $width px)"
        }
        return @{width=$width; height=$lastY - $firstY + 1}
    }
}

function Measure-HelpLine($image, [Drawing.Rectangle]$box, [switch]$Switch) {
    # Windows exposes the switch, title and hint as one node. Skip the
    # rounded focus ring and keep the last distinct band of painted text.
    $inset = if ($Switch) { 4 } else { 0 }
    $left = $box.Left + $inset
    $sample = if ($Switch) { $left } else { $left - 2 }
    $bands = 0
    $last = -10
    for ($y = $box.Top + $inset; $y -lt $box.Bottom - $inset; $y++) {
        $background = [int]$image.GetPixel($sample, $y).G
        $count = 0
        for ($x = $left; $x -lt $box.Right - $inset; $x++) {
            if ([Math]::Abs([int]$image.GetPixel($x, $y).G - $background) -lt 48) { continue }
            if ($y -gt $last + 3) {
                $bands++
                $first, $firstX, $lastX, $pixels = $y, $x, $x, 0
            }
            $last = $y
            if ($count -eq 0) { $firstX = [Math]::Min($firstX, $x) }
            $lastX = [Math]::Max($lastX, $x)
            $count++
        }
        if ($count) { $pixels += $count }
    }
    if ($bands -ne 1 + [int]$Switch.IsPresent -or $last - $first -lt 7) {
        throw "Missing or wrapped schedule help in $box ($bands painted lines)"
    }
    return @{top=$first; bottom=$last + 1; height=$last - $first + 1; width=$lastX - $firstX + 1; pixels=$pixels}
}

function Check-HelpLayout($image, $frame, [string]$name, $footer) {
    if ((Get-UiDescription $windowHandle $labels.schedule -Focusable) -cne $labels.scheduleHelp) {
        throw "$name does not expose the schedule hint on its switch"
    }
    $helpLayout[$name] = @{}
    foreach ($key in 'schedule', 'clockHelp') {
        if ($key -eq 'clockHelp' -and $name -like '*-minimum') { continue }
        $switch = $key -eq 'schedule'
        $r = (Named $labels.$key -Actionable:$switch).Current.BoundingRectangle
        $box = [Drawing.Rectangle]::FromLTRB(
            [int]($r.Left - $frame.Left), [int]($r.Top - $frame.Top),
            [int]($r.Right - $frame.Left), [int]($r.Bottom - $frame.Top))
        $ink = Measure-HelpLine $image $box -Switch:$switch
        $helpLayout[$name][$key] = $ink
        # UIA can report an intact box when the viewport cuts off only
        # the descenders. Compare against the same font and text at full size.
        $ref = $helpLayout['settings-normal'][$key]
        if ($ink.height -ne $ref.height -or [Math]::Abs($ink.width - $ref.width) -gt 1 -or
            $ink.pixels -lt 0.95 * $ref.pixels -or $ink.bottom + $frame.Top -gt $footer.Top - 10) {
            throw "$name clips $key help. Painted $($ink.width)x$($ink.height), expected $($ref.width)x$($ref.height)"
        }
    }
}

function Check-Status([string]$name, [string[]]$anchors, [switch]$Manual, [string]$Pending) {
    Phase $name
    if ($Pending) { $anchors += (Next-Change $Pending) }
    $measureHelp = $name -in 'settings-normal','settings-compact','settings-minimum','draft-minimum'
    if ($measureHelp) {
        $anchors += $labels.schedule
        if ($name -notlike '*-minimum') { $anchors += $labels.clockHelp }
    }
    $frame = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw "$name window closed" }
    $left, $top, $right, $bottom = $frame.Right, $frame.Bottom, $frame.Left, $frame.Top
    foreach ($label in $anchors) {
        $r = Wait-Until "$name shows '$label'" {
            $node = Named (Current-Anchor $label $Pending)
            if ($node -and -not $node.Current.BoundingRectangle.IsEmpty) { $node.Current.BoundingRectangle }
        }
        if ($r.Left -lt $frame.Left -or $r.Right -gt $frame.Right -or
            $r.Top -lt $frame.Top -or $r.Bottom -gt $frame.Bottom) { throw "$name clips '$label' ($r)" }
        $left = [Math]::Min($left, $r.Left)
        $right = [Math]::Max($right, $r.Right)
        $top = [Math]::Min($top, $r.Top)
        $bottom = [Math]::Max($bottom, $r.Bottom)
    }
    if ($name -in 'attached', 'draft-minimum', 'manual-draft' -or $name -like 'settings-*') {
        $footer = (Named $labels.save -Actionable).Current.BoundingRectangle
        if ($bottom -gt $footer.Top - 4) { throw "$name status reaches the footer ($bottom vs $($footer.Top))" }
    }
    if ($Manual -and ((Controls) | Where-Object { (Label $_) -like ($labels.forecastVerb + '*') })) {
        throw "$name still shows an automatic change in manual mode"
    }
    $proposals = @((Controls) | ForEach-Object { Label $_ } | Where-Object { $_ -clike ($labels.pendingVerb + '*') })
    if ($Pending) {
        if ($proposals.Count -ne 1 -or $proposals[0] -cne (Next-Change $Pending) -or
            -not (Named $labels.save -Actionable).Current.IsEnabled) {
            throw "$name must show one accurate, savable proposal. Found '$proposals'"
        }
    } elseif ($proposals.Count) { throw "$name shows an unexpected pending change '$proposals'" }
    $measureRates = $name -eq 'settings-normal' -or $name -like '*-minimum'
    if ($Capture -or $measureHelp -or $Pending -or $name -eq 'settings-incomplete') {
        # The compositor can trail UI Automation by a frame after opening or resizing a viewport.
        Start-Sleep -Milliseconds 350
        $image = Get-WindowBitmap -IncludeCaption
        try {
            if ($Capture) { $image.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
            if ($measureHelp) { Check-HelpLayout $image $frame $name $footer }
            if ($name -like '*-minimum') {
                # ScrollArea clips the painted glyphs before the footer even when UIA reports a full text box.
                foreach ($label in @($labels.profileHelp, $labels.actual, (Next-Change))) {
                    Check-Glyphs $image $frame (Named $label) $label
                }
            }
            if ($Pending -or $name -eq 'settings-incomplete') {
                foreach ($label in $anchors) {
                    $current = Current-Anchor $label $Pending
                    Check-Glyphs $image $frame (Named $current) $current
                }
                if ($name -eq 'settings-incomplete') { Check-TimeWarning $image $frame }
            }
            if ($measureRates) {
                if (Named ($labels.unit.Trim())) { throw 'The rate unit should be painted inside its value' }
                foreach ($direction in 'download', 'upload') {
                    $caption = $labels.$direction
                    $profile = if ($name -eq 'draft-minimum') { 'other' } else { 'current' }
                    $expected = $labels.($profile + $direction)
                    $field = Named $caption -Actionable
                    $range = $null
                    if ($field.Current.Name -cne $caption -or
                        -not $field.TryGetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern, [ref]$range) -or
                        $range.Current.Value -ne $expected -or (Get-UiDescription $windowHandle $caption -Focusable) -cne $labels.rateHelp) {
                        throw "The '$caption' field does not expose its name, expected value $expected and rate instructions"
                    }
                    $bounds = $field.Current.BoundingRectangle
                    if ($bounds.Height -lt 31 -or $bounds.Bottom -gt $footer.Top - 8) {
                        throw "$caption field is incomplete above the footer: $bounds"
                    }
                    $display = if ($expected -eq 0) { $labels.unlimited } else { "$expected$($labels.unit)" }
                    $ink = Check-Glyphs $image $frame $field $display -InputField
                    if ($name -eq 'settings-normal') {
                        $normalRateInk[$display] = $ink
                    } else {
                        $reference = $normalRateInk[$display]
                        if (-not $reference -or [Math]::Abs($ink.width - $reference.width) -gt 2 -or
                            [Math]::Abs($ink.height - $reference.height) -gt 2) {
                            throw "The painted '$display' at minimum size differs from the full-size field"
                        }
                    }
                }
            }
            if (-not $Capture) { return }
            $bounds = [Drawing.Rectangle]::FromLTRB(
                [Math]::Max(0, [Math]::Floor($left - $frame.Left - 10)),
                [Math]::Max(0, [Math]::Floor($top - $frame.Top - 8)),
                [Math]::Min($image.Width, [Math]::Ceiling($right - $frame.Left + 10)),
                [Math]::Min($image.Height, [Math]::Ceiling($bottom - $frame.Top + 8)))
            $detail = $image.Clone($bounds, $image.PixelFormat)
            try { $detail.Save((Join-Path $Work "$name-detail.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $detail.Dispose() }
        } finally { $image.Dispose() }
    }
}

function Select-ProfileToEdit([string]$choice) {
    $selector = Wait-Until 'the enabled profile editor' { Named $labels.edit -Actionable }
    $selector.SetFocus()
    $null = Wait-Until 'profile editor keyboard focus' { (Named $labels.edit -Actionable).Current.HasKeyboardFocus }
    [TrackerText]::Press($windowHandle, 13)
    Invoke-Button $choice
    $null = Wait-Until 'profile selection closes its menu' { -not (Named $choice -Actionable) }
}

try {
    $saved = [IO.File]::ReadAllText($config)
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'library' {
        $h = [SmokeWindow]::FindTitle($app.Id, 'RustTorrent')
        if ($h -ne [IntPtr]::Zero) { $h }
    } 25
    $windowHandle = $manager
    Invoke-Button $labels.policy
    Check-Status 'manager' @($labels.normal, $labels.follow, $labels.configure, (Next-Change))
    Phase 'open the connection settings from the manager'
    [TrackerText]::Press($manager, 27)
    $null = Wait-Until 'closed library menu' { -not (Named $labels.configure) }
    Invoke-Button $labels.settings
    Invoke-Button $labels.connection
    Check-Status 'attached' @($labels.edit, $labels.actual, (Next-Change))
    Phase 'detach settings'
    Invoke-Button $labels.detach
    $windowHandle = Wait-Until 'detached settings' {
        $h = [SmokeWindow]::FindTitle($app.Id, ($labels.settings + ' · RustTorrent'))
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    foreach ($size in 'normal', 'compact', 'minimum') {
        if ($size -ne 'normal') {
            $width, $height = if ($size -eq 'compact') { 536, 488 } else {
                $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
                $minimum.X, $minimum.Y
            }
            if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, $width, $height, $true)) { throw 'Resize failed' }
        }
        Check-Status "settings-$size" @($labels.edit, $labels.actual, (Next-Change))
    }
    Select-ProfileToEdit $labels.other
    foreach ($direction in 'download','upload') {
        $expected = if ($direction -eq 'download') { $labels.otherDownload } else { $labels.otherUpload }
        $null = Wait-Until "the draft supplies the $direction limit" {
            $field = Named $labels.$direction -Actionable
            $range = $null
            $field -and $field.TryGetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern, [ref]$range) -and
                $range.Current.Value -eq $expected
        }
    }
    Check-Status 'draft-minimum' @($labels.edit, $labels.actual, (Next-Change))
    Phase 'compare the saved forecast with the opposite schedule in the editor'
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, 816, 600, $true)) { throw 'Resize failed' }
    $null = Wait-Until 'both time fields above the detached footer' {
        (Named $labels.end -Actionable).Current.BoundingRectangle.Bottom -lt
            (Named $labels.save -Actionable).Current.BoundingRectangle.Top - 24
    }
    Edit-Time $labels.start $labels.editedStart
    Edit-Time $labels.end $labels.editedEnd
    Check-Status 'settings-edited' @($labels.actual, (Next-Change)) -Pending pending
    if ([IO.File]::ReadAllText($config) -cne $saved) { throw 'Previewing hours modified the live policy' }
    Edit-Time $labels.start '09:'
    $null = Wait-Until 'an incomplete time disables Save' { -not (Named $labels.save -Actionable).Current.IsEnabled }
    Check-Status 'settings-incomplete' @($labels.actual, (Next-Change), $labels.invalid)
    if ((Get-UiDescription $windowHandle $labels.start -Focusable) -cne $labels.invalid -or
        (Get-UiDescription $windowHandle $labels.end -Focusable) -ceq $labels.invalid) {
        throw 'Windows must expose the time error on the incomplete start field only'
    }
    if ([IO.File]::ReadAllText($config) -cne $saved) { throw 'An incomplete time changed the saved policy' }
    Edit-Time $labels.start $labels.editedStart
    Check-Status 'settings-corrected' @($labels.actual, (Next-Change)) -Pending pending
    if ((Get-UiDescription $windowHandle $labels.start -Focusable) -ceq $labels.invalid -or (Named $labels.invalid)) {
        throw 'The corrected time still exposes a validation error'
    }
    Phase 'cancel and select the manual profile'
    Invoke-Button $labels.cancel
    $windowHandle = $manager
    if ([IO.File]::ReadAllText($config) -cne $saved) { throw 'Cancelling the draft changed the saved profile' }
    Invoke-Button $labels.policy
    Invoke-Button $labels.normal
    Invoke-Button $labels.manual
    Check-Status 'manual' @($labels.normal, $labels.follow, $labels.configure) -Manual
    $manualPolicy = [IO.File]::ReadAllText($config)
    if (($manualPolicy | ConvertFrom-Json).schedule.enabled) { throw 'Manual mode did not suspend the schedule' }
    [TrackerText]::Press($manager, 27)
    $null = Wait-Until 'closed manual menu' { -not (Named $labels.configure) }
    Invoke-Button $labels.settings
    if (-not (Named $labels.schedule -Actionable)) { Invoke-Button $labels.connection }
    Invoke-Button $labels.schedule
    $null = Wait-Until 'unsaved schedule' { (Named $labels.save -Actionable).Current.IsEnabled }
    (Named $labels.edit -Actionable).SetFocus()
    Check-Status 'manual-draft' @($labels.edit, $labels.normalInUse) -Manual -Pending reenabled
    if ([IO.File]::ReadAllText($config) -cne $manualPolicy) { throw 'Previewing the schedule exited manual mode' }
    Invoke-Button $labels.cancel
    if ([IO.File]::ReadAllText($config) -cne $manualPolicy) { throw 'Cancelling the schedule exited manual mode' }
    Invoke-Button $labels.manual
    Invoke-Button $labels.follow
    Invoke-Button $labels.policy
    Check-Status 'restored' @((Next-Change), $labels.configure)
    [TrackerText]::Press($manager, 27)
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'RustTorrent did not exit normally' }
} catch {
    $message = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        if ($Capture) {
            try {
                $picture = Get-WindowBitmap -IncludeCaption
                try { $picture.Save((Join-Path $Work 'failed.png'), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $picture.Dispose() }
            } catch {}
        }
        try { $message += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $message | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
    if ($Capture) { $helpLayout | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $Work 'help-layout.json') -Encoding UTF8 }
}
