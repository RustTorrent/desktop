# Native Windows round trip from two identically named search results to their torrent folders.
param([string]$Application, [string]$Work, [ValidateSet('Import','Edit')][string]$Phase, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$case = Get-Content -LiteralPath (Join-Path $Work 'case.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$labels = $case.labels
$query = 'piloto *.mkv'
$app = $null
$windowHandle = [IntPtr]::Zero

function Check-Path($path, [bool]$on) {
    $node = Named ($labels.select -f $path)
    if (-not $node) { return $false }
    $state = $node.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
    $expected = if ($on) { [Windows.Automation.ToggleState]::On } else { [Windows.Automation.ToggleState]::Off }
    return $state -eq $expected
}

function Query-Value {
    (Named $labels.search).GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
}

function Enter-EditorArrow([int]$key) {
    # Winit distinguishes the extended arrow keys from the numeric keypad.
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16) -bor 0x01000000
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]$key, [IntPtr]$bits)) { throw 'Arrow key down failed' }
    try { Start-Sleep -Milliseconds 80 }
    finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000)) }
}

function Activate-Editor {
    [void][SmokeWindow]::PostMessage($windowHandle, 0x0086, [IntPtr]1, [IntPtr](-1))
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
}

function Wait-Results($header, $path, $on, $count, $totalIncluded, [switch]$Focused) {
    $includedHere = if ($on) { $count } else { 0 }
    $null = Wait-Until "filtered list with $count matches; expected file $path" {
        $node = Named ($labels.select -f $path)
        $node -and (-not $Focused -or $node.Current.HasKeyboardFocus) -and
            (Check-Path $path $on) -and (Query-Value) -ceq $query -and (Named ($labels.showFolder -f $path)) -and
            (Get-UiDescription $windowHandle $header -Focusable) -ceq ($labels.viewCount -f $includedHere, $count) -and
            (Named ($labels.count -f $totalIncluded, $case.total)) -and -not (Named $labels.back)
    }
}

function Wait-Folder($path, $sibling) {
    $directory = $path.Substring(0, $path.LastIndexOf('/'))
    $null = Wait-Until "tree reveals $path beside its subtitle" {
        $parent = Named $directory
        $check = Named ($labels.select -f $path)
        $heading = Named $labels.allHeader
        $filter = Named $labels.all -Actionable
        $check -and $check.Current.HasKeyboardFocus -and (Named $labels.back) -and
            $parent -and $parent.Current.BoundingRectangle.Width -gt 0 -and $heading -and $filter -and
            $check.Current.BoundingRectangle.Top -ge $heading.Current.BoundingRectangle.Bottom - 1 -and
            $check.Current.BoundingRectangle.Bottom -le $filter.Current.BoundingRectangle.Top - 3 -and
            (Named ($labels.select -f $sibling)) -and
            -not (Named $labels.visibleHeader) -and -not (Named ($labels.showFolder -f $path))
    }
}

function Check-RowGeometry($path, $priority) {
    $check = (Named ($labels.select -f $path)).Current.BoundingRectangle
    $show = (Named ($labels.showFolder -f $path)).Current.BoundingRectangle
    $field = (Named "$priority · $path").Current.BoundingRectangle
    foreach ($rect in $check, $show, $field) {
        if ($rect.IsEmpty -or $rect.Width -le 0 -or $rect.Height -le 0 -or
                [Math]::Abs(($rect.Top + $rect.Height / 2) - ($show.Top + $show.Height / 2)) -gt 3) {
            throw "Row controls are missing or off their baseline for $path"
        }
    }
    if ($show.IntersectsWith($check) -and $show.Left -lt $check.Right - 1 -and $show.Right -gt $check.Left + 1) {
        throw "The folder button overlaps the file checkbox for $path"
    }
    if ($show.IntersectsWith($field) -and $show.Left -lt $field.Right - 1 -and $show.Right -gt $field.Left + 1) {
        throw "The folder button overlaps the priority field for $path"
    }
}

function Open-CompactEditor($title, [switch]$FromFolder) {
    Invoke-Button $labels.detach
    $script:windowHandle = Wait-Until 'detached file review' {
        $handle = [SmokeWindow]::FindTitle($app.Id, ($title + ' · Cuaderno de campo · RustTorrent'))
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    if ($FromFolder) { Wait-Folder $case.north $case.sibling }
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 42, 40, $minimum.X, [Math]::Max(460, $minimum.Y), $true)) {
        throw 'Could not resize the native editor'
    }
}

function Measure-Editor($name, $filterName, $included) {
    $frame = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Missing editor window' }
    $countName = $labels.count -f $included, $case.total
    $primary = if ($Phase -eq 'Import') { $labels.add } else { $labels.save }
    $required = @($countName, $filterName, $primary, $labels.cancel)
    $previous = ''
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt 30) {
        $rects = @{}
        foreach ($node in (Controls)) {
            $key = $node.Current.Name
            if ($required -contains $key -and ($key -ceq $countName -or $node.Current.ControlType -ne [Windows.Automation.ControlType]::Text)) {
                $rects[$key] = $node.Current.BoundingRectangle
            }
        }
        if ($rects.Count -eq $required.Count) {
            $stamp = ($required | ForEach-Object { $rects[$_].ToString() }) -join '|'
            if ($previous -ceq $stamp) { break }
            $previous = $stamp
        } else { $previous = '' }
        Start-Sleep -Milliseconds 180
    }
    if ($timer.Elapsed.TotalSeconds -ge 30) { throw "Editor geometry did not settle for $name" }
    $filter = $rects[$filterName]
    $count = $rects[$countName]
    $save = $rects[$primary]
    $cancel = $rects[$labels.cancel]
    $picture = Get-WindowBitmap -IncludeCaption
    try {
        if ($Capture) { $picture.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
        $divider = $null
        # The pinned footer begins at a continuous one-pixel horizontal rule.
        $x1 = [int]($cancel.Left - $frame.Left + 5)
        $x2 = [int](($cancel.Left + $save.Right) / 2 - $frame.Left)
        $x3 = [int]($save.Right - $frame.Left - 5)
        for ($y = [int]($save.Top - $frame.Top - 1); $y -ge $save.Top - $frame.Top - 16; $y--) {
            $color = $picture.GetPixel($x2, $y).ToArgb()
            if ($color -eq $picture.GetPixel($x1, $y).ToArgb() -and $color -eq $picture.GetPixel($x3, $y).ToArgb() -and
                $color -ne $picture.GetPixel($x2, $y - 1).ToArgb() -and $color -ne $picture.GetPixel($x2, $y + 1).ToArgb()) {
                $divider = $frame.Top + $y
                break
            }
        }
        if ($null -eq $divider -or $filter.IsEmpty -or $count.IsEmpty -or $count.Right + 4 -gt $filter.Left -or
                [Math]::Max($count.Bottom,$filter.Bottom) + 3 -gt $divider) {
            throw "$name summary is clipped or overlaps: count=$count, filter=$filter, footer rule=$divider"
        }
        if ($Phase -eq 'Import') {
            $dest = (Named $labels.destination -Actionable).Current.BoundingRectangle
            $free = (Controls) | Where-Object { (Label $_) -like ($labels.free -f '*') } | Select-Object -First 1
            if ($dest.IsEmpty -or $dest.Top -lt $filter.Bottom -or -not $free -or
                    $free.Current.BoundingRectangle.Top -lt $dest.Bottom -or $free.Current.BoundingRectangle.Bottom -gt $divider - 3) {
                throw "$name destination or free space does not fit between the filter and the footer"
            }
        }
    } finally { $picture.Dispose() }
}

function Test-MinimumImport {
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 42, 40, $minimum.X, $minimum.Y, $true)) {
        throw 'Could not use the minimum Windows import size'
    }
    $frame = [SmokeWindow+Rect]::new()
    $null = Wait-Until 'minimum import frame' {
        [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -and $frame.Bottom - $frame.Top -eq $minimum.Y
    }
    $null = Wait-Until 'both import actions fit after the native resize' {
        $a = (Named $labels.add -Actionable).Current.BoundingRectangle
        $c = (Named $labels.cancel -Actionable).Current.BoundingRectangle
        -not $a.IsEmpty -and -not $c.IsEmpty -and $a.Bottom -le $frame.Bottom -and
            $c.Bottom -le $frame.Bottom -and $c.Right -le $a.Left
    }
    $accept = (Named $labels.add -Actionable).Current.BoundingRectangle
    $cancel = (Named $labels.cancel -Actionable).Current.BoundingRectangle
    $title = (Named 'Cuaderno de campo').Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing import window origin' }
    # Wheel inside the review, outside the inner file table, to reach its destination.
    $scrollAt = (Named $labels.back).Current.BoundingRectangle
    $screenX = [int]$scrollAt.Left + 8
    $screenY = [int]$scrollAt.Top + 8
    $mouse = (($screenY - $origin.Y) -shl 16) -bor ($screenX - $origin.X)
    $wheel = ($screenY -shl 16) -bor $screenX
    Activate-Editor
    $null = Wait-Until "destination and count above the minimum import footer ($accept)" {
        $dest = (Named $labels.destination -Actionable).Current.BoundingRectangle
        $count = (Named ($labels.count -f ($case.total - 2), $case.total)).Current.BoundingRectangle
        if (-not $dest.IsEmpty -and -not $count.IsEmpty -and $dest.Height -ge 28 -and
                $count.Top -ge $title.Bottom -and $count.Bottom -le $dest.Top -and $dest.Bottom + 4 -lt $accept.Top) { return $true }
        foreach ($step in 0..3) {
            [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]($mouse + $step % 2))
            [void][SmokeWindow]::PostMessage($windowHandle, 0x020a, [IntPtr](-120 -shl 16), [IntPtr]$wheel)
            Start-Sleep -Milliseconds 35
        }
        Start-Sleep -Milliseconds 130
        return $false
    }
    if ((Named $labels.add -Actionable).Current.BoundingRectangle -ne $accept -or
            (Named $labels.cancel -Actionable).Current.BoundingRectangle -ne $cancel) {
        throw 'The footer moved with the import body'
    }
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 42, 40, $minimum.X, [Math]::Max(460, $minimum.Y), $true)) {
        throw 'Could not restore the compact import size'
    }
    $null = Wait-Until 'folder and draft intact after resizing' {
        (Check-Path $case.north $false) -and (Check-Path $case.sibling $true) -and (Named $labels.back)
    }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    if ($Phase -eq 'Import') { $start.Arguments = '"' + (Join-Path $Work 'import.torrent') + '"' }
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'native client' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'RustTorrent')
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 40, 40, 1050, 740, $true)
    if ($Phase -eq 'Edit') {
        Invoke-Button 'Cuaderno de campo'
        Invoke-Button $labels.files
        Invoke-Button $labels.choose
        Open-CompactEditor $labels.editor
    }
    Enter-SearchText $labels.search $query
    if ($Phase -eq 'Import') {
        Wait-Results $labels.resultHeader $case.north $true 2 $case.total
        Check-RowGeometry $case.north $labels.normalPriority
        Invoke-Button ($labels.select -f $case.south)
        $null = Wait-Until 'one of the two results included, independent of the other files' {
            (Check-Path $case.north $true) -and (Check-Path $case.south $false) -and
                (Get-UiDescription $windowHandle $labels.resultHeader -Focusable) -ceq ($labels.viewCount -f 1, 2) -and
                (Named ($labels.count -f ($case.total - 1), $case.total))
        }
        Invoke-Button ($labels.select -f $case.south)
        Wait-Results $labels.resultHeader $case.north $true 2 $case.total
        Invoke-Button $labels.resultHeader
        $null = Wait-Until 'both matching videos are omitted and both subtitles stay included' {
            (Check-Path $case.north $false) -and (Check-Path $case.south $false) -and
                (Named ($labels.count -f ($case.total - 2), $case.total))
        }
    }
    Set-FileView $labels.all $labels.skippedOption $labels.skipped
    $omitted = if ($Phase -eq 'Import') { 2 } else { 3 }
    Wait-Results $labels.visibleHeader $case.north $false 2 ($case.total - $omitted)
    Check-RowGeometry $case.north $labels.normalPriority
    if ($Phase -eq 'Edit') { Measure-Editor 'folder-search' $labels.skipped ($case.total - 3) }
    if ($Phase -eq 'Import') {
        Invoke-Button ($labels.showFolder -f $case.north)
    } else {
        $control = Named ($labels.select -f $case.north)
        $control.SetFocus()
        $null = Wait-Until 'keyboard focus on the northern video' { (Named ($labels.select -f $case.north)).Current.HasKeyboardFocus }
        Activate-Editor
        Start-Sleep -Milliseconds 200
        if ($Capture) {
            $image = Get-WindowBitmap -IncludeCaption
            try { $image.Save((Join-Path $Work 'folder-keyboard.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $image.Dispose() }
        }
        Activate-Editor
        Enter-EditorArrow 0x27
    }
    Wait-Folder $case.north $case.sibling
    if ($Phase -eq 'Import') {
        Measure-Editor 'attached-import-folder' $labels.all ($case.total - 2)
        Open-CompactEditor $labels.import -FromFolder
        Wait-Folder $case.north $case.sibling
        Measure-Editor 'compact-import-folder' $labels.all ($case.total - 2)
        Test-MinimumImport
        Invoke-Button "$($labels.normalPriority) · $($case.sibling)"
        Invoke-Button $labels.high
        Invoke-Button ($labels.select -f $case.sibling)
        $null = Wait-Until 'subtitle omitted with high priority in the draft' {
            (Check-Path $case.sibling $false) -and (Named "$($labels.highPriority) · $($case.sibling)")
        }
        Invoke-Button $labels.back
        Wait-Results $labels.visibleHeader $case.north $false 2 ($case.total - 3) -Focused
        Invoke-Button $labels.paused
        Invoke-Button $labels.add
        $windowHandle = $manager
        $null = Wait-Until 'paused transfer saved to the library' { (Named 'Cuaderno de campo' -Actionable) -and -not (Named $labels.search) }
    } else {
        if (-not (Check-Path $case.sibling $false) -or -not (Named "$($labels.highPriority) · $($case.sibling)")) {
            throw 'The previously edited subtitle was not restored'
        }
        Measure-Editor 'folder-location' $labels.all ($case.total - 3)
        Invoke-Button ($labels.select -f $case.north)
        $null = Wait-Until 'northern video included' { Check-Path $case.north $true }
        Invoke-Modified 18 {
            Enter-EditorArrow 0x25
            Wait-Results $labels.visibleHeader $case.south $false 1 ($case.total - 2) -Focused
        }
        Invoke-Button ($labels.showFolder -f $case.south)
        Wait-Folder $case.south $case.otherSibling
        if (-not (Check-Path $case.otherSibling $true) -or -not (Named "$($labels.normalPriority) · $($case.otherSibling)")) {
            throw 'Editing the northern subtitle changed its southern namesake'
        }
        Invoke-Button $labels.save
        $null = Wait-Until 'file editor closed' { [SmokeWindow]::FindTitle($app.Id, ($labels.editor + ' · Cuaderno de campo · RustTorrent')) -eq [IntPtr]::Zero }
    }
    $windowHandle = $manager
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Clean application exit failed' }
    $result = 0
} catch {
    $message = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $message += [Environment]::NewLine + (((Controls) | ForEach-Object {
                "{0} [{1}]" -f (Label $_), $_.Current.BoundingRectangle
            }) -join ' | ')
            $picture = Get-WindowBitmap -IncludeCaption
            try { $picture.Save((Join-Path $Work 'failure.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $picture.Dispose() }
        } catch { }
    }
    $message | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
