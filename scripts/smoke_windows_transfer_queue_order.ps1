# Six private torrents. Atlas occupies the only slot, Baliza is manually paused;
# the order of the other four downloads intentionally differs from their names.
function Select-QueueGroup([string]$first, [string]$second, [bool]$mixed) {
    Start-Range $first
    $other = (Transfer-Row $second).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if ($other.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw "Missing $second" }
    $x = [int]($other.Left - $origin.X + 25)
    $y = [int](($other.Top + $other.Bottom) / 2 - $origin.Y)
    $point = [IntPtr](($y -shl 16) -bor $x)
    Invoke-Modified 17 {
        # A pointer gesture preserves the anchor while entering a nonadjacent row.
        # UIA activation can focus the target before delivering its toggle.
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]8, [IntPtr]($point.ToInt64() + 1))
        foreach ($message in 0x0200, 0x0201, 0x0202) {
            $flags = if ($message -eq 0x0201) {9} else {8}
            if (-not [SmokeWindow]::PostMessage($windowHandle, $message, [IntPtr]$flags, $point)) {
                throw "Could not Ctrl-click the transfer $second"
            }
        }
        Wait-Group 2 $true $mixed
    }
    $toggle = [Windows.Automation.TogglePattern]::ToggleStateProperty
    foreach ($member in $first,$second) {
        if ((Transfer-Row $member).GetCurrentPropertyValue($toggle) -ne [Windows.Automation.ToggleState]::On) {
            throw "The selected group is missing $member"
        }
    }
}

function Wait-QueueOrder([int[]]$order) {
    [void](Wait-Until "queue positions in order $($order -join ',') with Atlas still active" {
        for ($i = 0; $i -lt $order.Count; $i++) {
            $index = $order[$i]
            $state = Get-UiDescription $windowHandle $names[$index] -Focusable
            if (-not $state.EndsWith(" · Puesto $($i + 1) de 5")) { return $false }
            if ($index -eq 0) {
                if ($state -match 'En cola|En pausa') { return $false }
            } elseif (-not $state.StartsWith('En cola')) { return $false }
        }
        $paused = Get-UiDescription $windowHandle $names[5] -Focusable
        return $paused.StartsWith('En pausa') -and -not $paused.Contains('Puesto')
    } 25)
    Wait-Paused '011111'
}

function Send-RowShortcut([string]$rowName, [int]$modifierKey, [int]$navigationKey, [scriptblock]$check) {
    # An asynchronous reorder temporarily disables the rows. Refocus the
    # same selected transfer once the command has finished.
    $null = Wait-Until "active row ready for shortcut $navigationKey on $rowName" {
        $target = Transfer-Row $rowName
        if (-not $target.Current.IsEnabled) { return $false }
        if (-not $target.Current.HasKeyboardFocus) {
            $target.SetFocus()
            return $false
        }
        return $true
    }
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey($navigationKey, 0) -shl 16)
    if ($navigationKey -in (0x21..0x28)) { $bits = $bits -bor 0x01000000 }
    Invoke-Modified $modifierKey -Activate {
        # Attaching the input queues can itself move focus. After a resize or
        # closing a detached editor, UIA can also describe the preceding frame.
        # Keep this activation while checking both UIA and the painted row.
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr](-1)) -or
            -not [SmokeWindow]::PostMessage($windowHandle, 6, [IntPtr]1, [IntPtr]::Zero) -or
            -not [SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)) { throw 'Focus event failed' }
        $sampled = @{ Bounds = $null }
        $null = Wait-Until "stable keyboard focus on $rowName before $navigationKey" {
            $previous = $sampled.Bounds
            $sampled.Bounds = $null
            $target = Transfer-Row $rowName
            if (-not $target.Current.IsEnabled) { return $false }
            if (-not $target.Current.HasKeyboardFocus) {
                $target.SetFocus()
                return $false
            }
            $row = $target.Current.BoundingRectangle
            $origin = [SmokeWindow+Point]::new()
            if ($row.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return $false }
            $x = [int]($row.Left + $row.Width / 2 - $origin.X)
            $y = [int]($row.Top - $origin.Y)
            $image = Get-WindowBitmap
            try {
                if ($x -lt 0 -or $x -ge $image.Width -or $y -lt 1 -or $y + 2 -ge $image.Height) { return $false }
                foreach ($offset in -1..2) {
                    $pixel = $image.GetPixel($x, $y + $offset)
                    if ([int]$pixel.R - [int]$pixel.G -gt 55) {
                        $sampled.Bounds = $row
                        return $row.Equals($previous)
                    }
                }
                return $false
            } finally { $image.Dispose() }
        }
        if ($modifierKey -and -not [SelectionModifier]::Down($modifierKey)) {
            throw "Modifier $modifierKey lost before $navigationKey on $rowName"
        }
        # Send a single key press. A missing menu must still fail the test.
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]$navigationKey, [IntPtr]$bits) -or
            -not [SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]$navigationKey, [IntPtr]($bits -bor 0xc0000000))) {
            throw "Could not send key $navigationKey to the library"
        }
        & $check
    }
}

function Open-QueueMenu([switch]$InContext, [switch]$Keyboard) {
    $label = SelectionLabel 'Orden de descarga'
    $control = Wait-Until 'available download order menu' {
        $buttons = @((Controls) | Where-Object {
            $caption = Label $_
            # The accessibility bridge can include the submenu's trailing arrow.
            $_.Current.IsEnabled -and ($caption -ceq $label -or ($InContext -and $caption -and $caption.StartsWith("$label ")))
        })
        $button = if ($InContext) {
            # The popup can open above its row at minimum height. Match the
            # group menu column so the identical toolbar command cannot pass.
            $copy = Named 'Copiar nombres'
            if (-not $copy) { return }
            $column = $copy.Current.BoundingRectangle
            $buttons | Where-Object {
                $box = $_.Current.BoundingRectangle
                [Math]::Abs($box.Left - $column.Left) -le 2 -and $box.Bottom -lt $column.Top
            } | Select-Object -First 1
        } else { $buttons | Select-Object -First 1 }
        if ($Keyboard -and $button -and -not $button.Current.HasKeyboardFocus) {
            $button.SetFocus()
            return
        }
        $button
    }
    $expand = $null
    $invoke = $null
    if ($Keyboard) {
        $key = if ($InContext) { 0x20 } else { 0x0d } # Space or Enter
        [TrackerText]::Press($windowHandle, $key)
    } elseif (-not $InContext -and $control.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) {
        $invoke.Invoke()
    } elseif ($control.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$expand)) {
        $expand.Expand()
    } else {
        $control.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
    [void](Wait-Until 'all four queue commands visible' {
        (Named (SelectionLabel 'Mover al principio')) -and (Named (SelectionLabel 'Subir un puesto')) -and
            (Named (SelectionLabel 'Bajar un puesto')) -and (Named (SelectionLabel 'Mover al final'))
    })
}

function Test-QueueMenuKeyboard([switch]$InContext, [object[]]$ToolbarRows) {
    $policy = Join-Path $Work 'profile/session/download-queue.json'
    if ($InContext) {
        # Wait for the preceding move to settle before comparing the order.
        # The compact library does not have UIA rows for the whole queue.
        $null = Wait-Until 'Bruma at the front of the queue' {
            (Get-UiDescription $windowHandle $names[1] -Focusable).EndsWith(' · Puesto 1 de 5')
        }
        # Release Shift before opening the submenu and pressing Tab.
        Send-RowShortcut $names[1] 16 0x79 { $null = Wait-Until 'group menu' { Named 'Copiar nombres' } }
        $first, $next = 'Bajar un puesto', 'Mover al final'
        $frame = 'group-context.png'
    } else {
        $first, $next = 'Mover al principio', 'Subir un puesto'
        $frame = 'group.png'
    }
    $before = (Get-Content -LiteralPath $policy -Raw | ConvertFrom-Json).order
    Invoke-Modified 0 -Activate {
        Open-QueueMenu -Keyboard -InContext:$InContext
        $null = Wait-Until "keyboard focus on the first available move '$first'" {
            $move = Named $first -Actionable
            $move.Current.IsEnabled -and $move.Current.HasKeyboardFocus
        }
        $rows = @(Save-QueueMenu $frame -Mixed:$InContext -InContext:$InContext)
        if ($InContext) {
            if ($ToolbarRows.Count -ne 4 -or $rows.Count -ne 4) { throw 'Expected four queue commands per menu' }
            for ($i = 0; $i -lt 4; $i++) {
                $step = $rows[$i].Top - $rows[0].Top
                $toolbarStep = $ToolbarRows[$i].Top - $ToolbarRows[0].Top
                if ([Math]::Abs($rows[$i].Height - $ToolbarRows[$i].Height) -gt 1 -or
                    [Math]::Abs($step - $toolbarStep) -gt 1) {
                    throw "Queue command $i changed size or spacing between toolbar $($ToolbarRows[$i]) and submenu $($rows[$i])"
                }
            }
        }
        [TrackerText]::Press($windowHandle, 0x09)
        $null = Wait-Until "Tab moved focus to '$next'" { (Named $next -Actionable).Current.HasKeyboardFocus }
        [TrackerText]::Press($windowHandle, 0x1b)
        $null = Wait-Until 'Escape returned focus to the queue menu source' {
            if (Named $first -Actionable) { return $false }
            if ($InContext) {
                return -not (Named 'Copiar nombres') -and (Transfer-Row $names[1]).Current.HasKeyboardFocus
            }
            (Named 'Orden de descarga' -Actionable).Current.HasKeyboardFocus
        }
    }
    Wait-Group 2 $true $InContext.IsPresent
    $after = (Get-Content -LiteralPath $policy -Raw | ConvertFrom-Json).order
    if ($before.Count -ne 5 -or ($before -join ',') -cne ($after -join ',')) {
        throw 'Navigating the queue menu changed the download order'
    }
}

function Assert-QueueItemVisible($node, $visible) {
    # AccessKit exposes the button, not the popup frame. Leave room for
    # the six-pixel popup inset on every edge, including below Move to end.
    $r = $node.Current.BoundingRectangle
    if (-not $r -or $r.IsEmpty -or $node.Current.IsOffscreen -or
        $r.Left -lt $visible.Left + 6 -or $r.Right -gt $visible.Right - 6 -or
        $r.Top -lt $visible.Top + 6 -or $r.Bottom -gt $visible.Bottom - 6) {
        throw "Clipped queue item '$($node.Current.Name)' at $r in visible client $visible"
    }
}

function Save-QueueMenu([string]$filename, [switch]$Mixed, [switch]$InContext) {
    # UIA publishes the menu before egui finishes positioning its popup.
    Start-Sleep -Milliseconds 180
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Missing library client' }
    $area = [System.Windows.Forms.Screen]::FromHandle($windowHandle).WorkingArea
    $bounds = [Drawing.Rectangle]::new($origin.X, $origin.Y, $client.Right, $client.Bottom)
    $visible = [Drawing.Rectangle]::Intersect($bounds, $area)
    $minimum = if ($Mixed) { 28 } else { 31 } # 29 at 680 x 470, otherwise 32, allowing one pixel.
    $menuLabels = @('Mover al principio', 'Subir un puesto', 'Bajar un puesto', 'Mover al final' | ForEach-Object { SelectionLabel $_ })
    $previous = $null
    if ($Mixed) {
        $summary = Named ((SelectionLabel '{0} de {1} con puesto en la cola') -f 1,2)
        Assert-QueueItemVisible $summary $visible
        $previous = $summary.Current.BoundingRectangle
    }
    foreach ($label in $menuLabels) {
        $item = Named $label -Actionable
        Assert-QueueItemVisible $item $visible
        if ($Preview -and $item.Current.IsEnabled -ne ($label -in $menuLabels[0..1])) {
            throw "Wrong availability for '$label' with the third and a paused transfer selected"
        }
        $r = $item.Current.BoundingRectangle
        # Match the text column after the padding, icon and icon spacing.
        $textInset = 9 + 16 + 9
        if ($Mixed -and [Math]::Abs($summary.Current.BoundingRectangle.Left - $r.Left - $textInset) -gt 1) {
            throw "The selection summary is out of line with '$label'"
        }
        if ($r.Height -lt $minimum -or ($previous -and $r.Top -lt $previous.Bottom)) {
            throw "Short or overlapping queue action '$label' at $r after $previous in $bounds"
        }
        $previous = $r
        $r
    }
    # The root menu shares names with toolbar actions. Check its first and
    # last rows in the column identified by the menu-only Copy names action.
    if ($InContext) {
        $column = (Named 'Copiar nombres' -Actionable).Current.BoundingRectangle
        if (-not $column -or $column.IsEmpty) { throw 'Missing parent column of the queue submenu' }
        $edges = @((Controls) | Where-Object {
            $_.Current.Name -cin 'Pausar selección','Quitar transferencias…' -and
                [Math]::Abs($_.Current.BoundingRectangle.Left - $column.Left) -le 2
        })
        if ($edges.Count -ne 2) { throw 'Missing first or last row of the group menu' }
        foreach ($edge in $edges) { Assert-QueueItemVisible $edge $visible }
    }
    if (-not $Capture) { return }
    $image = Get-WindowBitmap -IncludeCaption:(-not $Preview)
    try { $image.Save((Join-Path $Work $filename), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Compact-MixedMenu([string]$filename) {
    Select-QueueGroup $names[1] $names[-1] $true
    $frame = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
            -not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Cannot size the library' }
    $width = 680 + $frame.Right - $frame.Left - $client.Right
    $height = 470 + $frame.Bottom - $frame.Top - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 20, 20, $width, $height, $true)) { throw 'Resize failed' }
    [void](Wait-Until '680 x 470 library client' {
        [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -and $client.Right -eq 680 -and $client.Bottom -eq 470
    })
    Wait-Group 2 $true $true
    if ($Preview) {
        $property = [Windows.Automation.TogglePattern]::ToggleStateProperty
        $rank = SelectionLabel 'Puesto {0} de {1}'
        $paused = SelectionLabel 'En pausa'
        [void](Wait-Until 'both selected transfers in the compact queue illustration' {
            foreach ($name in $names[1], $names[-1]) {
                $node = Transfer-Row $name
                if (-not $node -or $node.Current.IsOffscreen -or $node.Current.BoundingRectangle.IsEmpty -or
                    $node.GetCurrentPropertyValue($property) -ne [Windows.Automation.ToggleState]::On) { return $false }
            }
            (Get-UiDescription $windowHandle $names[1] -Focusable).EndsWith(($rank -f 3, 3)) -and
                (Get-UiDescription $windowHandle $names[-1] -Focusable).StartsWith($paused)
        })
    }
    Open-QueueMenu
    $mixed = (SelectionLabel '{0} de {1} con puesto en la cola') -f 1,2
    [void](Wait-Until 'one of the two selections has a queue position' { Named $mixed })
    if ($Preview) {
        Invoke-Modified 0 -Activate {
            [void](Wait-Until 'first available move in the translated menu' {
                $top = Named (SelectionLabel 'Mover al principio') -Actionable
                $top -and $top.Current.IsEnabled -and $top.Current.HasKeyboardFocus
            })
            [TrackerText]::Press($windowHandle, 0x28)
            [void](Wait-Until 'Move up highlighted for the third download' {
                (Named (SelectionLabel 'Subir un puesto') -Actionable).Current.HasKeyboardFocus
            })
        }
    }
    Save-QueueMenu $filename -Mixed
    if ($Preview) {
        Invoke-Modified 0 -Activate {
            [TrackerText]::Press($windowHandle, 0x0d)
            [void](Wait-Until 'only the ranked transfer moved to second place' {
                (Get-UiDescription $windowHandle $names[1] -Focusable).EndsWith(($rank -f 2, 3)) -and
                    (Get-UiDescription $windowHandle $names[-1] -Focusable).StartsWith($paused)
            })
        }
    } else { Invoke-Button 'Mover al principio' }
    [void](Wait-Until 'mixed toolbar menu closed' { -not (Named $mixed) })
}

function Test-BlockedQueueSave {
    Mark-Phase 'hold a reader across a rejected move and wait for automatic queue repair'
    $policy = Join-Path $Work 'profile/session/download-queue.json'
    $original = [IO.File]::ReadAllText($policy) | ConvertFrom-Json
    # Deny replacement only in this disposable library. A repair has to write
    # a fresh file even though the accepted order is already in memory.
    $reader = [IO.File]::Open($policy, 'Open', 'Read', 'Read')
    try {
        $revision = [IO.File]::GetLastWriteTimeUtc($policy)
        Open-QueueMenu
        Invoke-Button 'Subir un puesto'
        [void](Wait-Until 'queue command finished with the reader still open' {
            -not (Named 'Subir un puesto') -and (Transfer-Row $names[1]).Current.IsEnabled
        })
        Wait-QueueOrder @(0,3,2,1,4)
    } finally { $reader.Dispose() }
    [void](Wait-Until 'automatic write of the previously accepted queue' {
        [IO.File]::GetLastWriteTimeUtc($policy) -gt $revision
    })
    $repaired = [IO.File]::ReadAllText($policy) | ConvertFrom-Json
    if ($repaired.limit -ne $original.limit -or
        ($repaired.order -join ',') -ne ($original.order -join ',') -or
        ($repaired.active -join ',') -ne ($original.active -join ',')) {
        throw 'Queue repair applied a rejected change'
    }
    Wait-QueueOrder @(0,3,2,1,4)
}

function Invoke-QueueMoveWithBriefReader {
    Mark-Phase 'hold the queue reader through staging and commit a single Move up command'
    [IO.File]::WriteAllText((Join-Path $Work 'queue-reader.request'), '')
    [void](Wait-Until 'queue reader holding the accepted order' {
        Test-Path -LiteralPath (Join-Path $Work 'queue-reader.ready')
    })
    # Retry only the lookup. A second activation could conceal a lost command.
    $move = Wait-Until 'enabled Move up command' {
        $button = Named 'Subir un puesto' -Actionable
        if ($button -and $button.Current.IsEnabled) {
            $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
        }
    }
    $move.Invoke()
    [void](Wait-Until 'the staged order saved by that command' {
        Test-Path -LiteralPath (Join-Path $Work 'queue-reader.checked')
    })
}

function Check-GroupQueueOrder {
    Add-Type -AssemblyName System.Windows.Forms
    if ($Preview) {
        Mark-Phase 'dark translated compact toolbar with two selected transfers'
        $null = Compact-MixedMenu 'group.png'
        return
    }
    Wait-QueueOrder @(0,3,2,1,4)
    Mark-Phase 'keyboard focus in the toolbar menu with two ranked transfers'
    Select-QueueGroup $names[1] $names[3] $false
    Test-QueueMenuKeyboard
    Wait-QueueOrder @(0,3,2,1,4)
    if ($RetrySave) { Test-BlockedQueueSave }
    Mark-Phase 'toolbar: raise Bruma and Delta one place while preserving their global order'
    Open-QueueMenu
    if (Named '2 de 2 con puesto en la cola') { throw 'All-ranked selection shows a mixed-group note' }
    if ($RetrySave) { Invoke-QueueMoveWithBriefReader }
    else { Invoke-Button 'Subir un puesto' }
    Wait-QueueOrder @(3,0,1,2,4)

    Mark-Phase 'all four Alt shortcuts on the same disjoint selection'
    Send-RowShortcut $names[3] 18 0x28 { Wait-QueueOrder @(0,3,2,1,4) } # Down
    Send-RowShortcut $names[3] 18 0x26 { Wait-QueueOrder @(3,0,1,2,4) } # Up
    Send-RowShortcut $names[3] 18 0x23 { Wait-QueueOrder @(0,2,4,3,1) } # End
    Send-RowShortcut $names[3] 18 0x24 { Wait-QueueOrder @(3,1,0,2,4) } # Home

    Mark-Phase 'compact context menu: keyboard focus skips the unavailable upward moves'
    $toolbarRows = @(Compact-MixedMenu 'group-compact.png')
    Test-QueueMenuKeyboard -InContext -ToolbarRows $toolbarRows
    Mark-Phase 'compact context menu: move only the ranked member of a mixed group'
    Send-RowShortcut $names[1] 16 0x79 { Open-QueueMenu -InContext } # Shift+F10
    [void](Wait-Until 'one ranked transfer and the disabled upper boundary' {
        (Named '1 de 2 con puesto en la cola') -and -not (Named 'Subir un puesto').Current.IsEnabled -and
            -not (Named 'Mover al principio').Current.IsEnabled -and (Named 'Mover al final').Current.IsEnabled
    })
    Invoke-Button 'Mover al final'
    # The minimum-height library virtualizes its bottom rows. Restore the wider
    # window to read all six positions before closing and launching a new process.
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 20, 20, 1100, 740, $true)) { throw 'Resize failed' }
    Wait-QueueOrder @(3,0,2,4,1)
    Wait-Group 2 $true $true

    Mark-Phase 'close and reopen the private library, preserving ranks, slot and manual pause'
    Close-TestLibrary
    Open-TestLibrary
    Wait-QueueOrder @(3,0,2,4,1)
}
