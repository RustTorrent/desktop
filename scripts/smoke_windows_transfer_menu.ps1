# Windows desktop worker for the local transfer menu fixture.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$Rename, [switch]$AliasActions, [switch]$MagnetActions)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_queue_order.ps1')
$fixture = Get-Content -LiteralPath (Join-Path $Work 'menu.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$labels = $fixture.labels
$rows = $fixture.rows
$groupTitle = $labels.selected -f 2
$windowHandle = [IntPtr]::Zero
$app = $null

# Batch each gesture so a mouse-leave on the hidden desktop cannot separate
# the move and right click. All coordinates are relative to our own HWND.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class MenuPointer {
    [DllImport("user32.dll", SetLastError=true)]
    static extern bool PostMessage(IntPtr window, int msg, IntPtr buttons, IntPtr point);
    [DllImport("user32.dll", SetLastError=true)]
    static extern IntPtr SendMessageTimeout(IntPtr window, int msg, IntPtr state, IntPtr point,
        uint flags, uint timeout, out UIntPtr result);
    static void Prime(IntPtr window, int keys, int point) {
        // Wait until winit has processed the first move on the private
        // desktop. Keep the two final moves and one gesture in one batch.
        UIntPtr ignored;
        if (SendMessageTimeout(window, 0x200, (IntPtr)keys, (IntPtr)(point - 1),
                               2, 3000, out ignored) == IntPtr.Zero)
            throw new Win32Exception();
    }
    static void Post(IntPtr window, int msg, int buttons, int point) {
        if (!PostMessage(window, msg, (IntPtr)buttons, (IntPtr)point)) throw new Win32Exception();
    }
    public static void Send(IntPtr window, int point, bool extend) {
        int down = extend ? 0x201 : 0x204;
        int keys = extend ? 8 : 0;
        Prime(window, keys, point);
        Post(window, 0x200, keys, point + 1);
        Post(window, 0x200, keys, point);
        Post(window, down, extend ? 9 : 2, point);
        Post(window, down + 1, keys, point);
    }
}
'@

function Save-View([string]$name) {
    if (-not $Capture) { return }
    Start-Sleep -Milliseconds 310
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Set-ClientSize([int]$width, [int]$height) {
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle,[ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'No manager window' }
    $w = $width + $outer.Right - $outer.Left - $client.Right
    $h = $height + $outer.Bottom - $outer.Top - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle,32,30,$w,$h,$true)) { throw 'Cannot size the manager' }
    $null = Wait-Until "$width x $height client" {
        [SmokeWindow]::GetClientRect($windowHandle,[ref]$client) -and
            $client.Right -eq $width -and $client.Bottom -eq $height
    }
    Start-Sleep -Milliseconds 400
}

function Is-Selected([int]$index) {
    $row = Transfer-Row $rows[$index].name
    $row -and $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
        [Windows.Automation.ToggleState]::On
}

function Select-One([int]$index) {
    Invoke-Control $rows[$index].name { Transfer-Row $rows[$index].name }
    $null = Wait-Until 'one selected transfer' { (Is-Selected $index) -and -not (Named $groupTitle) }
}

function Wait-SelectedFocus([int]$index) {
    # An isolated desktop can restore the manager before AccessKit has
    # restored its active row. Never focus the destination of a right click.
    $null = Wait-Until "focus on selected source $index" {
        $source = Transfer-Row $rows[$index].name
        if (-not $source.Current.IsEnabled) { return $false }
        if ($source.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -ne
            [Windows.Automation.ToggleState]::On) { throw "Selected source $index changed before right click" }
        if (-not $source.Current.HasKeyboardFocus) {
            $source.SetFocus()
            return $false
        }
        return $true
    }
}

# Always target the library row. Its name can also appear in the inspector.
function Send-RowClick([int]$index, [switch]$Extend) {
    $area = (Transfer-Row $rows[$index].name).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if ($area.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing row bounds' }
    $x = [int]($area.Left - $origin.X + [Math]::Min(235, $area.Width / 3))
    $y = [int]($area.Top - $origin.Y + $area.Height / 2)
    if ($x -le 0 -or $y -le 0 -or $x -ge $client.Right - 1 -or $y -ge $client.Bottom) {
        throw "Row $index is outside the library"
    }
    $point = ($y -shl 16) -bor $x
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr](-1))
    [void][SmokeWindow]::PostMessage($windowHandle, 6, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    # In this fixture a pointer always moves between rows zero and one.
    Wait-SelectedFocus (1 - $index)
    [MenuPointer]::Send($windowHandle,$point,$Extend.IsPresent)
}

function Find-Command([string]$text, $column = $null) {
    # AccessKit appends a chevron to submenu labels. Ignore matching inspector
    # actions and toolbar buttons when identifying a column of popup commands.
    $root = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    if ($root.Current.ProcessId -ne $app.Id) { throw 'Manager owner changed' }
    $name = [Windows.Automation.AutomationElement]::NameProperty
    $title = [Windows.Automation.PropertyCondition]::new($name,$text)
    $submenu = [Windows.Automation.PropertyCondition]::new($name,"$text ⏵")
    $condition = [Windows.Automation.OrCondition]::new($title,$submenu)
    foreach ($item in $root.FindAll($descendants,$condition)) {
        if ($item.Current.ControlType -eq [Windows.Automation.ControlType]::Text) { continue }
        $box = $item.Current.BoundingRectangle
        if ($box.IsEmpty) { continue }
        if ($column -and [Math]::Abs($box.Left - $column.Left) -gt 2) { continue }
        return $item
    }
}

function Open-RowMenu([int]$index, [switch]$Keyboard, [switch]$Group) {
    $ready = if ($Group) { $labels.names } else { $labels.remove }
    if ($Keyboard) {
        Send-RowShortcut $rows[$index].name 16 0x79 {
            $null = Wait-Until "keyboard menu with $ready" { Find-Command $ready }
        }
    } else {
        Invoke-Modified 0 -Activate {
            Send-RowClick $index
            $null = Wait-Until "context menu with $ready" { Find-Command $ready }
        }
    }
    Start-Sleep -Milliseconds 300
    if (-not (Is-Selected $index)) { throw "The menu did not select row $index" }
    if ($Group) {
        if (-not (Named $groupTitle) -or -not (Is-Selected 0) -or -not (Is-Selected 1)) { throw 'Lost group selection' }
        foreach ($key in 'advanced','details','name','remove','rename','link') {
            if (Find-Command $labels.$key) { throw "Single action $key in the group menu" }
        }
        $column = (Find-Command $labels.names).Current.BoundingRectangle
        foreach ($key in 'open','choose','move','recover') {
            if (Find-Command $labels.$key $column) { throw "Single download action $key in the group menu" }
        }
        if (-not (Find-Command $labels.links $column) -or (Find-Command $labels.share $column)) {
            throw 'Incorrect sharing actions for the selected group'
        }
    } elseif ((Named $groupTitle) -or (Find-Command $labels.names) -or (Find-Command $labels.links)) {
        throw 'Group commands shown on a single transfer'
    } else {
        Assert-DownloadMenu $index
    }
}

function Get-CommandBounds($box) {
    # Read the entire popup in one UIA snapshot. Re-querying every command
    # separately mixes frames during an inspector or queue refresh.
    $cache = [Windows.Automation.CacheRequest]::new()
    $cache.Add([Windows.Automation.AutomationElement]::NameProperty)
    $cache.Add([Windows.Automation.AutomationElement]::BoundingRectangleProperty)
    $cache.Add([Windows.Automation.AutomationElement]::ControlTypeProperty)
    $active = $cache.Activate()
    try { $nodes = Controls } finally { $active.Dispose() }
    $bounds = [Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
    foreach ($node in $nodes) {
        $item = $node.Cached
        if (-not $item.Name -or $item.ControlType -eq [Windows.Automation.ControlType]::Text) { continue }
        $rect = $item.BoundingRectangle
        if ($rect.IsEmpty -or [Math]::Abs($rect.Left - $box.Left) -gt 2) { continue }
        $name = $item.Name -creplace ' ⏵$', ''
        if (-not $bounds.ContainsKey($name)) { $bounds.Add($name, $rect) }
    }
    return $bounds
}

function Assert-Column($box, [string[]]$keys, $bounds = $null) {
    if ($null -eq $bounds) { $bounds = Get-CommandBounds $box }
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing menu geometry' }
    $last = [double]::NegativeInfinity
    foreach ($key in $keys) {
        $rect = $bounds[$labels.$key]
        if (-not $rect) { throw "Missing $key in the menu column" }
        if ($rect.Left -lt $origin.X + 4 -or $rect.Right -gt $origin.X + $client.Right - 4 -or
            $rect.Top -lt $origin.Y + 4 -or $rect.Bottom -gt $origin.Y + $client.Bottom - 4 -or
            $rect.Top -lt $last -or $rect.Height -lt 16) {
            throw "Clipped or overlapping menu item $key at $rect"
        }
        $last = $rect.Bottom
    }
}

function Assert-DownloadMenu([int]$index) {
    # The inspector can also expose Choose files. Only the column containing
    # Advanced options belongs to this popup. Never invoke the shell command.
    $column = (Find-Command $labels.advanced).Current.BoundingRectangle
    if (-not $column) { throw 'Missing the single-transfer menu column' }
    $expected = $rows[$index].folder
    $null = Wait-Until "download details for atlas $index" {
        $folder = Find-Command $labels.open $column
        $choose = Find-Command $labels.choose $column
        if (-not $folder.Current.IsEnabled -or -not $choose.Current.IsEnabled) { return $false }
        $description = Get-UiDescription $windowHandle $labels.open -Focusable
        if ($description -and $description -cne $expected) {
            throw "Open download folder points at another transfer for row $index"
        }
        return $description -ceq $expected
    }
    $bounds = Get-CommandBounds $column
    Assert-Column $column @('resume','play','scenes','open','choose','details','category','limits','advanced','verify','share','remove') $bounds
    foreach ($key in 'move','recover') {
        if ($bounds.ContainsKey($labels.$key)) { throw "Advanced command $key in the root menu" }
    }
    $folder = $bounds[$labels.open]
    $choose = $bounds[$labels.choose]
    if ([Math]::Abs($folder.Height - $choose.Height) -gt 1 -or
        [Math]::Abs($folder.Left - $choose.Left) -gt 1 -or
        [Math]::Abs($folder.Right - $choose.Right) -gt 1) {
        throw "Download commands have different bounds at $folder and $choose"
    }
}

function Open-Submenu([string]$key, [string]$tag) {
    $entry = Find-Command $labels.$key
    if (-not $entry) { throw "Missing submenu $key" }
    $expand = $null
    if ($entry.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$expand)) {
        $expand.Expand()
    } else {
        $entry.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
    $advanced = $key -eq 'advanced'
    $required = if ($advanced) { 'move','recover','add','edit','path','name','hash','link','rename' }
                else { 'files','peers','trackers','pieces' }
    $null = Wait-Until "open $key" {
        if ($advanced) { return Find-Command $labels.hash }
        # The same four tabs are always present underneath this submenu.
        $root = (Find-Command $labels.details).Current.BoundingRectangle
        (Controls) | Where-Object {
            $_.Current.Name -ceq $labels.files -and [Math]::Abs($_.Current.BoundingRectangle.Top - $root.Top) -le 5
        } | Select-Object -First 1
    }
    Start-Sleep -Milliseconds 300
    Save-View "$tag-$key"
    $parent = (Find-Command $labels.$key).Current.BoundingRectangle
    if ($advanced) {
        $child = (Find-Command $labels.hash).Current.BoundingRectangle
        if (Find-Command $labels.links) { throw 'Group magnet action in a single-transfer submenu' }
        foreach ($command in 'open','choose') {
            if (Find-Command $labels.$command $child) { throw "Duplicate download action $command in Advanced options" }
        }
    } else {
        $first = (Controls) | Where-Object {
            $_.Current.Name -ceq $labels.files -and [Math]::Abs($_.Current.BoundingRectangle.Top - $parent.Top) -le 5
        } | Select-Object -First 1
        $child = $first.Current.BoundingRectangle
    }
    if ($child.Left -lt $parent.Right + 8 -and $child.Right + 8 -gt $parent.Left) {
        throw "The $key menu overlaps its parent"
    }
    Assert-Column $child $required
    return $child
}

function Open-Command($column, [string]$key) {
    if ($key -notin 'choose','add','edit','trackers','limits','rename') { throw "Unexpected action $key" }
    Invoke-Control $key { Find-Command $labels.$key $column }
}

function Wait-ReviewNames([string[]]$expected, [string]$shareHash) {
    # Only the confirmation combines both names. The disabled library and
    # inspector can still expose an alias behind an attached dialog.
    if ($shareHash) { $expected += @($shareHash, $labels.privateHint) }
    $null = Wait-Until "review labels in table order ($expected)" {
        if ($shareHash) {
            $footer = Named $labels.close -Actionable
            $add = Named $labels.add -Actionable
            if (-not $footer.Current.IsEnabled -or -not $add.Current.IsEnabled -or
                (Named $labels.link -Actionable) -or (Named $labels.saveTorrent -Actionable)) { return $false }
            $left = $footer.Current.BoundingRectangle
            $right = $add.Current.BoundingRectangle
            if ($left.Height -lt 31 -or $right.Height -lt 31 -or $left.Right -ge $right.Left -or
                [Math]::Abs($left.Top - $right.Top) -gt 1 -or
                [Math]::Abs($left.Bottom - $right.Bottom) -gt 1) { return $false }
        } else {
            $footer = Named $labels.cancel -Actionable
        }
        if (-not $footer) { return $false }
        $previous = [double]::NegativeInfinity
        foreach ($name in $expected) {
            $node = Named $name
            if (-not $node) { return $false }
            $rect = $node.Current.BoundingRectangle
            if ($rect.IsEmpty -or $rect.Top -lt $previous -or $rect.Bottom -gt $footer.Current.BoundingRectangle.Top) {
                return $false
            }
            $previous = $rect.Bottom
        }
        return $true
    }
}

function Check-Dialog([string]$caption, [string]$target, [string]$tag, [string[]]$reviewNames, [string]$shareHash) {
    $manager = $windowHandle
    $title = if ($target) { "$caption · $target · RustTorrent" } else { "$caption · RustTorrent" }
    $dismiss = if ($shareHash) { $labels.close } else { $labels.cancel }
    $null = Wait-Until "editor for $target" { (Named $labels.detach -Actionable) -and (Named $dismiss -Actionable) }
    if ($reviewNames) { Wait-ReviewNames $reviewNames $shareHash }
    if ($AliasActions -or $shareHash -or $caption -eq $labels.chooseTitle) {
        $null = Wait-Until 'no transfer popup left behind the confirmation' {
            -not (Find-Command $labels.names) -and -not (Find-Command $labels.advanced)
        }
    }
    Save-View $tag
    Invoke-Button $labels.detach
    $windowHandle = Wait-Until $title {
        $found = [SmokeWindow]::FindTitle($app.Id,$title)
        if ($found -ne [IntPtr]::Zero) { $found }
    }
    $null = Wait-Until 'dismiss action in the separate editor' { Named $dismiss -Actionable }
    if ($reviewNames) { Wait-ReviewNames $reviewNames $shareHash }
    if ($caption -eq $labels.chooseTitle) {
        $entry = $rows | Where-Object { $_.name -ceq $target }
        if (@($entry).Count -ne 1) { throw 'The file picker must have exactly one fixture target' }
        $null = Wait-Until 'target atlas file in the separate picker' {
            (Controls) | Where-Object {
                $_.Current.ControlType -eq [Windows.Automation.ControlType]::CheckBox -and
                    $_.Current.Name.Contains($entry.file)
            } | Select-Object -First 1
        }
        if ($AliasActions) {
            $null = Wait-Until 'all four rows fit above the count and its filter' {
                # UI order depends on the translation. In French, Relief
                # sorts before Stations even though it was added last.
                $boxes = @((Controls) | Where-Object {
                    $_.Current.ControlType -eq [Windows.Automation.ControlType]::CheckBox
                })
                $bounds = foreach ($file in $entry.files) {
                    $found = @($boxes | Where-Object { $_.Current.Name.Contains($file) })
                    if ($found.Count -ne 1) { return $false }
                    $found[0].Current.BoundingRectangle
                }
                $ordered = @($bounds | Sort-Object Top)
                if ($ordered.Count -ne 4) { return $false }
                for ($i = 1; $i -lt $ordered.Count; $i++) {
                    $step = $ordered[$i].Top - $ordered[$i - 1].Top
                    if ([Math]::Abs($step - 32) -gt 1 -or
                        [Math]::Abs($ordered[$i].Height - $ordered[0].Height) -gt 1) { return $false }
                }
                $cancel = (Named $labels.cancel -Actionable).Current.BoundingRectangle
                # The 32 px filter and its two margins precede the footer.
                $ordered[-1].Bottom -le $cancel.Top - 42
            }
        }
    }
    if ($AliasActions -or $shareHash -or $caption -eq $labels.chooseTitle) { Save-View "$tag-detached" }
    Invoke-Button $dismiss
    $null = Wait-Until 'editor closed' { -not [SmokeWindow]::IsWindowVisible($windowHandle) }
    $windowHandle = $manager
    $null = Wait-Until 'restored library' { (Transfer-Row $rows[0].name).Current.IsEnabled }
    Start-Sleep -Milliseconds 300
}

function Test-BlockedMagnet($column, [string]$key, [string]$tag) {
    if ($key -notin 'link','links' -or (Named $labels.noLinks)) { throw 'Unexpected state before magnet action' }
    Invoke-Control $labels.$key { Find-Command $labels.$key $column }
    $null = Wait-Until 'private transfer notice with the menu closed' {
        (Named $labels.noLinks) -and (Named $labels.close -Actionable) -and
            -not (Find-Command $labels.advanced) -and -not (Find-Command $labels.names)
    }
    Save-View $tag
    Invoke-Button $labels.close
    $null = Wait-Until 'private transfer notice dismissed' { -not (Named $labels.noLinks) }
}

function Open-AtlasShare([int]$index) {
    Select-One 0
    Open-RowMenu $index -Keyboard:($index -eq 0)
    # The inspector also offers Share. Use the popup column exclusively.
    $column = (Find-Command $labels.advanced).Current.BoundingRectangle
    Assert-Column $column @('advanced','share','remove')
    Invoke-Control $labels.share { Find-Command $labels.share $column }
}

function Test-ShareTrackers([int]$width) {
    Open-AtlasShare 1
    $entry = $rows[1]
    $review = "$($entry.name) · $($entry.original)"
    Wait-ReviewNames @($review) $entry.hash
    Invoke-Button $labels.detach
    $shareWindow = Wait-Until 'separate share review' {
        $found = [SmokeWindow]::FindTitle($app.Id,"$($labels.shareTitle) · $review · RustTorrent")
        if ($found -ne [IntPtr]::Zero) { $found }
    }

    # Both rows have the same original title. Change the library selection
    # behind Share to catch a command that follows the new selection.
    Select-One 0
    $windowHandle = $shareWindow
    Wait-ReviewNames @($review) $entry.hash
    Invoke-Button $labels.add
    $title = "$($labels.editTitle) · $($entry.name) · RustTorrent"
    $null = Wait-Until "tracker editor for $title in the same window" {
        [SmokeWindow]::FindTitle($app.Id,$title) -eq $windowHandle
    }
    Wait-TrackerEntry
    Save-View "$width-share-add"
    Invoke-Button $labels.cancel
    $null = Wait-Until 'cancelled tracker editor closed' { -not [SmokeWindow]::IsWindowVisible($windowHandle) }
}

function Test-MagnetActions([int]$width) {
    $height = if ($width -eq 680) { 470 } else { 720 }
    Set-ClientSize $width $height
    # Check the private reviews before invoking either copy shortcut.
    # Never read or seed the Windows clipboard.
    foreach ($index in 1,0) {
        Open-AtlasShare $index
        $entry = $rows[$index]
        $title = "$($entry.name) · $($entry.original)"
        Check-Dialog $labels.shareTitle $title "$width-share-$index" @($title) $entry.hash
    }
    Test-ShareTrackers $width
    $null = Wait-Until 'original selection behind the cancelled editor' { (Is-Selected 0) -and -not (Is-Selected 1) }

    Select-One 0
    Open-RowMenu 1
    $column = Open-Submenu 'advanced' "$width-magnet"
    Test-BlockedMagnet $column 'link' "$width-magnet-single"
    if (-not (Is-Selected 1) -or (Is-Selected 0)) { throw 'Single magnet action changed its target' }

    Select-AtlasPair
    Open-RowMenu 0 -Group
    $column = (Find-Command $labels.names).Current.BoundingRectangle
    Assert-Column $column @('limits','names','hashes','links','removeMany')
    if ($Capture) {
        # The guide illustrates Copy magnet links. Move the virtual pointer
        # off the command that happened to open underneath the row click.
        $command = Find-Command $labels.links $column
        $box = $command.Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if ($box.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) {
            throw 'Missing Copy magnet links bounds'
        }
        $x = [int]($box.Left + $box.Width / 2 - $origin.X)
        $y = [int]($box.Top + $box.Height / 2 - $origin.Y)
        Invoke-Modified 0 -Activate {
            foreach ($dx in -1,0) {
                $point = [IntPtr](($y -shl 16) -bor ($x + $dx))
                if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, $point)) {
                    throw 'Could not point to Copy magnet links'
                }
            }
            $command.SetFocus()
            $null = Wait-Until 'focus on Copy magnet links for the guide' {
                (Find-Command $labels.links $column).Current.HasKeyboardFocus
            }
            Save-View "$width-magnet-group"
        }
    }
    Test-BlockedMagnet $column 'links' "$width-magnet-multiple"
    if (-not (Named $groupTitle) -or -not (Is-Selected 0) -or -not (Is-Selected 1)) {
        throw 'Grouped magnet action changed the selection'
    }
}

function Test-AliasActions([int]$width) {
    $height = if ($width -eq 680) { 470 } else { 720 }
    Set-ClientSize $width $height
    $first = "$($rows[0].name) · $($rows[0].original)"
    $second = "$($rows[1].name) · $($rows[1].original)"
    if ($first -ceq $second -or $rows[0].original -cne $rows[1].original) { throw 'Expected two local names for one title' }

    Select-One 0
    Open-RowMenu 1
    Invoke-Control $labels.remove { Find-Command $labels.remove }
    Check-Dialog $labels.removeTitle $second "$width-alias-single" @($second)

    Select-AtlasPair
    Open-RowMenu 0 -Group
    # The toolbar has the exact same translated label. Anchor to a command
    # unique to the popup, otherwise this test can accidentally bypass it.
    $column = (Find-Command $labels.names).Current.BoundingRectangle
    Invoke-Control $labels.removeMany { Find-Command $labels.removeMany $column }
    Check-Dialog $labels.removeManyTitle '' "$width-alias-group" @($first, $second)

    if ($width -eq 1120) {
        # Invoking the equivalent toolbar button through UI Automation does
        # not generate the outside pointer click that normally clears a popup.
        Select-AtlasPair
        Open-RowMenu 0 -Group
        $popup = (Find-Command $labels.names).Current.BoundingRectangle
        Invoke-Control 'remove selection via the toolbar' {
            (Controls) | Where-Object {
                $_.Current.Name -ceq $labels.removeMany -and
                $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
                $_.Current.BoundingRectangle.Bottom -lt $popup.Top -and
                [Math]::Abs($_.Current.BoundingRectangle.Left - $popup.Left) -gt 2
            } | Select-Object -First 1
        }
        Check-Dialog $labels.removeManyTitle '' "$width-alias-toolbar" @($first, $second)
    }

    Select-One 0
    Open-RowMenu 0 -Keyboard
    $column = (Find-Command $labels.advanced).Current.BoundingRectangle
    Save-View "$width-alias"
    Open-Command $column 'choose'
    Check-Dialog $labels.chooseTitle $rows[0].name "$width-alias-choose"

    Select-One 0
    Open-RowMenu 1
    $column = Open-Submenu 'advanced' "$width-alias-target"
    Open-Command $column 'add'
    Check-Dialog $labels.editTitle $rows[1].name "$width-alias-trackers"

    Select-One 0
    Open-RowMenu 0 -Keyboard
    $column = (Find-Command $labels.advanced).Current.BoundingRectangle
    Open-Command $column 'limits'
    Check-Dialog $labels.limitTitle $rows[0].name "$width-alias-limits"
}

function Wait-TrackerEntry {
    # UI Automation can expose the add form before its height has settled.
    $null = Wait-Until 'empty tracker entry and actions above the footer' {
        $field = Named $labels.addresses -Actionable
        if (-not $field.Current.IsEnabled) { return $false }
        if ($field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value) { return $false }
        $inputField = $field.Current.BoundingRectangle
        $apply = (Named $labels.apply -Actionable).Current.BoundingRectangle
        $back = (Named $labels.back -Actionable).Current.BoundingRectangle
        $footer = (Named $labels.cancel -Actionable).Current.BoundingRectangle
        $inputField -and $apply -and $back -and $footer -and
            $inputField.Bottom -le $apply.Top -and $apply.Height -ge 31 -and
            $apply.Right -lt $back.Left -and $apply.Top -eq $back.Top -and
            $apply.Bottom -eq $back.Bottom -and $apply.Bottom -lt $footer.Top
    }
}

function Test-Menus([int]$width) {
    $compact = $width -eq 680
    $height = if ($compact) { 470 } else { 720 }
    Set-ClientSize $width $height
    Select-One 0
    Invoke-Button $labels.files
    $null = Wait-Until 'first atlas in the inspector' { Named $rows[0].file }
    Open-RowMenu 1
    Save-View "$width-menu"
    $column = Open-Submenu 'advanced' $width
    $key = if ($compact) { 'add' } else { 'edit' }
    Open-Command $column $key
    if ($compact) { Wait-TrackerEntry }
    Check-Dialog $labels.editTitle $rows[1].name "$width-edit"

    Select-One 0
    Open-RowMenu 0 -Keyboard
    $column = Open-Submenu 'advanced' "$width-keyboard"
    Open-Command $column 'edit'
    Check-Dialog $labels.editTitle $rows[0].name "$width-keyboard-edit"

    foreach ($index in 1,0) {
        Select-One 0
        Open-RowMenu $index -Keyboard:($index -eq 0)
        $column = (Find-Command $labels.advanced).Current.BoundingRectangle
        $route = if ($index -eq 0) { 'keyboard' } else { 'pointer' }
        Save-View "$width-$route"
        Open-Command $column 'choose'
        $tag = if ($index -eq 0) { "$width-choose" } else { "$width-choose-pointer" }
        Check-Dialog $labels.chooseTitle $rows[$index].name $tag
    }

    Open-RowMenu 1
    $column = Open-Submenu 'details' $width
    Open-Command $column 'trackers'
    $null = Wait-Until 'tracker tab of the second atlas' {
        (Named $labels.edit -Actionable).Current.IsEnabled -and (Is-Selected 1) -and -not (Find-Command $labels.details)
    }

    Select-AtlasPair
    Open-RowMenu 1 -Group -Keyboard
    Assert-Column (Find-Command $labels.names).Current.BoundingRectangle @('limits','names','hashes','links','removeMany')
    Save-View "$width-keyboard-group"
    [TrackerText]::Press($windowHandle, 0x1b)
    $null = Wait-Until 'keyboard group menu closed' { -not (Find-Command $labels.names) }
    Open-RowMenu 0 -Group
    Save-View "$width-group"
    $column = (Find-Command $labels.names).Current.BoundingRectangle
    Assert-Column $column @('limits','names','hashes','links','removeMany')
    Open-Command $column 'limits'
    Check-Dialog $labels.limitTitle $groupTitle "$width-limits"
}

function Select-AtlasPair {
    Select-One 0
    Invoke-Modified 17 -Activate {
        Send-RowClick 1 -Extend
        $null = Wait-Until 'two selected transfers' { (Named $groupTitle) -and (Is-Selected 0) -and (Is-Selected 1) }
    }
}

function Start-Manager([string]$secondName) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'private atlas library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $null = Wait-Until "first atlas and $secondName loaded" { (Transfer-Row $rows[0].name) -and (Transfer-Row $secondName) }
}

function Close-Manager {
    [void][SmokeWindow]::PostMessage($windowHandle,16,[IntPtr]::Zero,[IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Private manager failed to close' }
}

function Wait-NameField([string]$text, [switch]$Selected) {
    Wait-Until "library name field containing '$text'" {
        $edit = Named $labels.libraryName -Actionable
        if (-not $edit -or -not $edit.Current.IsEnabled) { return }
        $pattern = $edit.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern)
        if ($pattern.DocumentRange.GetText(-1) -cne $text) { return }
        if ($Selected) {
            $range = $pattern.GetSelection()
            if (-not $edit.Current.HasKeyboardFocus -or $range.Count -ne 1 -or
                $range[0].GetText(-1) -cne $text) { return }
        }
        $edit
    }
}

function Read-NameControls([bool]$canSave) {
    $save = Wait-Until "save enabled = $canSave" {
        $button = Named $labels.save -Actionable
        if ($button -and $button.Current.IsEnabled -eq $canSave) { $button.Current.BoundingRectangle }
    }
    $field = (Named $labels.libraryName -Actionable).Current.BoundingRectangle
    $reset = (Named $labels.original -Actionable).Current.BoundingRectangle
    $cancel = (Named $labels.cancel -Actionable).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing editor bounds' }
    foreach ($rect in $field,$reset,$cancel,$save) {
        if (-not $rect -or $rect.Left -lt $origin.X -or $rect.Top -lt $origin.Y -or
            $rect.Right -gt $origin.X + $client.Right -or $rect.Bottom -gt $origin.Y + $client.Bottom -or
            [Math]::Abs($rect.Height - 32) -gt 1) { throw "Clipped or uneven name control at $rect" }
    }
    if ($field.Bottom -ge $reset.Top -or $reset.Bottom -ge $cancel.Top -or $cancel.Right -ge $save.Left -or
        $cancel.Top -ne $save.Top -or $cancel.Bottom -ne $save.Bottom) { throw 'Misaligned library name controls' }
    return "$field/$reset/$cancel/$save"
}

function Read-NameHint([string]$tag) {
    # Measure the painted help between the original-name row and the footer.
    # AccessKit can expose a full string even when the scroll area clips it.
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin)) { throw 'Missing name editor origin' }
    $reset = (Named $labels.original -Actionable).Current.BoundingRectangle
    $cancel = (Named $labels.cancel -Actionable).Current.BoundingRectangle
    $save = (Named $labels.save -Actionable).Current.BoundingRectangle
    $left = [int]($cancel.Left - $origin.X)
    $right = [int]($save.Right - $origin.X)
    $top = [int]($reset.Bottom - $origin.Y)
    $bottom = [int]($cancel.Top - $origin.Y)
    $frame = Get-WindowBitmap
    try {
        if ($Capture) { $frame.Save((Join-Path $Work "$tag.png"), [Drawing.Imaging.ImageFormat]::Png) }
        $ink = [Collections.Generic.List[int]]::new()
        $first = -1
        $last = -1
        $edge = 0
        for ($y = $top + 1; $y -lt $bottom; $y++) {
            $background = [int]$frame.GetPixel($left - 3, $y).G
            $line = [Collections.Generic.List[int]]::new()
            for ($x = $left; $x -lt $right; $x++) {
                if ([Math]::Abs([int]$frame.GetPixel($x, $y).G - $background) -gt 20) {
                    $line.Add($x - $left)
                }
            }
            if ($line.Count -ge $right - $left - 2) { break } # divider
            if (-not $line.Count) { continue }
            if ($first -lt 0) { $first = $y }
            $last = $y
            $edge = [Math]::Max($edge, $line[-1])
            foreach ($column in $line) { $ink.Add((($y - $first) -shl 16) -bor $column) }
        }
        if ($ink.Count -lt 100 -or $last - $first -gt 16 -or $edge -ge $right - $left - 1) {
            throw "Incomplete or wrapped name hint in $tag, columns $left..$right, ink rows $first..$last"
        }
        # Keep every ink pixel relative to the text edge, including descenders.
        return $ink -join ','
    } finally { $frame.Dispose() }
}

function Test-NameMinimum {
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle,[ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing native editor frame' }
    $width = $minimum.X - ($outer.Right - $outer.Left - $client.Right)
    $height = $minimum.Y - ($outer.Bottom - $outer.Top - $client.Bottom)
    $null = Read-NameControls $true
    $reference = Read-NameHint 'rename-detached'
    Set-ClientSize $width $height
    $null = Wait-NameField $fixture.alias
    $null = Read-NameControls $true
    if ((Read-NameHint 'rename-minimum') -cne $reference) {
        throw "Library name help differs from the full text at the native minimum ($width x $height)"
    }
}

function Find-RenamedAtlas([string]$query, [string]$tag) {
    $field = Wait-Until 'empty library search' {
        $edit = Named $labels.search -Actionable
        if ($edit -and $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq '') { $edit }
    }
    $field.SetFocus()
    $null = Wait-Until 'focused library search' { (Named $labels.search -Actionable).Current.HasKeyboardFocus }
    [TrackerText]::Type($windowHandle, $query)
    $null = Wait-Until "only the renamed atlas matches '$query'" {
        $edit = Named $labels.search -Actionable
        $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq $query -and
            (Transfer-Row $fixture.alias) -and -not (Transfer-Row $rows[0].name) -and -not (Transfer-Row $rows[1].name)
    }
    Save-View $tag
    Invoke-Button $labels.clear
    $null = Wait-Until 'search cleared' { (Transfer-Row $rows[0].name) -and (Transfer-Row $fixture.alias) }
}

function Test-Rename {
    $original = $rows[1].name
    Set-ClientSize 1120 720
    Select-One 0
    Invoke-Button $labels.files
    $null = Wait-Until 'first atlas in the inspector' { Named $rows[0].file }
    Open-RowMenu 1
    Save-View '1120-menu'
    $column = Open-Submenu 'advanced' 1120
    Open-Command $column 'rename'
    # Type over the native selection without using the Windows clipboard.
    $null = Wait-NameField $original -Selected
    $bounds = Read-NameControls $false
    [TrackerText]::Type($windowHandle, $fixture.alias)
    $null = Wait-NameField $fixture.alias
    Save-View '1120-rename'
    if ((Read-NameControls $true) -cne $bounds) { throw 'Controls moved while editing the name' }
    $manager = $windowHandle
    Invoke-Button $labels.detach
    $title = "$($labels.renameTitle) · $original · RustTorrent"
    $script:windowHandle = Wait-Until $title {
        $found = [SmokeWindow]::FindTitle($app.Id,$title)
        if ($found -ne [IntPtr]::Zero) { $found }
    }
    $null = Wait-NameField $fixture.alias
    Test-NameMinimum
    Invoke-Button $labels.save
    $null = Wait-Until 'saved library name editor closed' { -not [SmokeWindow]::IsWindowVisible($windowHandle) }
    $script:windowHandle = $manager
    $null = Wait-Until 'the renamed transfer still owns its files' {
        (Transfer-Row $fixture.alias) -and -not (Transfer-Row $original) -and (Named $rows[1].file)
    }
    Save-View '1120-renamed'
    Close-Manager

    Start-Manager $fixture.alias
    Set-ClientSize 680 470
    Find-RenamedAtlas $original '680-search-original'
    Find-RenamedAtlas $fixture.alias '680-search-local'
    Invoke-Control $fixture.alias { Transfer-Row $fixture.alias }
    Send-RowShortcut $fixture.alias 0 0x71 {
        $null = Wait-NameField $fixture.alias -Selected
    }
    Save-View '680-rename'
    $bounds = Read-NameControls $false
    Invoke-Button $labels.original
    $null = Wait-NameField $original
    Save-View '680-restore'
    if ((Read-NameControls $true) -cne $bounds) { throw 'Controls moved when restoring the original name' }
    # Exercise accented letters, a typographic dash and CJK through the
    # native input queue. Restore the draft again before persisting it.
    $unicodeName = 'Côte 01 – 東京'
    $null = Wait-NameField $original -Selected
    [TrackerText]::Type($windowHandle, $unicodeName)
    $null = Wait-NameField $unicodeName
    Invoke-Button $labels.original
    $null = Wait-NameField $original
    Invoke-Button $labels.save
    $null = Wait-Until 'restored library name' {
        (Transfer-Row $original) -and -not (Transfer-Row $fixture.alias) -and -not (Named $labels.libraryName -Actionable)
    }
    Select-AtlasPair
    Send-RowShortcut $original 0 0x71 {
        Start-Sleep -Milliseconds 400
        if ((Named $labels.libraryName -Actionable) -or -not (Named $groupTitle) -or
            -not (Is-Selected 0) -or -not (Is-Selected 1)) { throw 'F2 acted on a multiple selection' }
    }
    Open-RowMenu 0 -Group
    Save-View '680-group'
    [TrackerText]::Press($windowHandle, 0x1b)
    $null = Wait-Until 'group menu closed' { -not (Find-Command $labels.names) }
    Close-Manager
    Start-Manager $original
    if ((Transfer-Row $fixture.alias) -or (Transfer-Row $unicodeName)) {
        throw 'A removed or unsaved library name reappeared on restart'
    }
}

$result = 1
try {
    Start-Manager $rows[1].name
    if ($Rename) {
        Test-Rename
    } elseif ($AliasActions) {
        Test-AliasActions 1120
        Test-AliasActions 680
    } elseif ($MagnetActions) {
        Test-MagnetActions 1120
        Test-MagnetActions 680
    } else {
        Test-Menus 1120
        Test-Menus 680
    }
    Close-Manager
    $result = 0
} catch {
    $message = ($_ | Out-String) + $_.ScriptStackTrace
    try { if ($app -and -not $app.HasExited) { Save-View 'failure' } } catch {}
    $message | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
