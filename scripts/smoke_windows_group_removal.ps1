# Interaction and visual checks for group removal on the disposable desktop.
function Check-RemovalInventory([string]$state, [switch]$Descending) {
    [void](Wait-Until 'complete 48 KiB inventory with Keep selected and Delete available' {
        $keep = Named 'Quitar de la biblioteca y conservar archivos'
        $delete = Named 'Eliminar también los archivos del disco'
        $cancel = Named 'Cancelar'
        if (-not $cancel -or -not $keep -or -not $delete -or -not $delete.Current.IsEnabled) { return $false }
        $nodes = @(Controls)
        $choice = [Windows.Automation.SelectionItemPattern]::Pattern
        $keep.GetCurrentPattern($choice).Current.IsSelected -and
            -not $delete.GetCurrentPattern($choice).Current.IsSelected -and
            ($nodes | Where-Object { (Label $_) -ceq $removal.total } | Select-Object -First 1)
    })
    $entries = @($removal.inventory)
    if ($Descending) { [Array]::Reverse($entries) }
    $layout = Wait-Until 'each size, name and destination in table order above the confirmation footer' {
        $nodes = @(Controls)
        $delete = Named 'Eliminar también los archivos del disco'
        $cancel = Named 'Cancelar'
        $nextTop = $delete.Current.BoundingRectangle.Bottom
        $rows = foreach ($entry in $entries) {
            $directory = $nodes | Where-Object {
                (Label $_) -ceq $entry.folder -or $_.Current.HelpText -ceq $entry.folder
            } | Select-Object -First 1
            if (-not $directory) { return $false }
            $box = $directory.Current.BoundingRectangle
            $title = $nodes | Where-Object {
                if ((Label $_) -cne $entry.name) { return $false }
                $heading = $_.Current.BoundingRectangle
                [Math]::Abs($heading.Left - $box.Left) -le 12 -and
                    $heading.Top -lt $box.Top -and $box.Top - $heading.Bottom -le 12
            } | Select-Object -First 1
            $usage = $nodes | Where-Object { (Label $_) -ceq $entry.usage } | Select-Object -First 1
            if (-not $title -or -not $usage) { return $false }
            $h = $title.Current.BoundingRectangle
            $size = $usage.Current.BoundingRectangle
            if ($h.Top -lt $nextTop -or [Math]::Abs(($h.Top + $h.Height / 2) - ($size.Top + $size.Height / 2)) -gt 12 -or
                $size.Left -le $h.Left -or $box.Top -lt $h.Bottom - 1 -or
                $box.Bottom -gt $cancel.Current.BoundingRectangle.Top) { return $false }
            $nextTop = $box.Bottom
            [pscustomobject]@{ name = $entry.name; title = $h; usage = $size; folder = $box }
        }
        return @{ rows = $rows; footer = $cancel.Current.BoundingRectangle.Top }
    }
    # AccessKit may expose the settled rectangles a frame before the GPU paints them.
    Start-Sleep -Milliseconds 350
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Removal window closed' }
    $frame = Get-WindowBitmap
    try {
        $geometry = foreach ($row in $layout.rows) {
            $bases = foreach ($bounds in $row.title, $row.usage) {
                $text = [Drawing.Rectangle]::FromLTRB([int][Math]::Floor($bounds.Left) - $origin.X,
                    [int][Math]::Floor($bounds.Top) - $origin.Y, [int][Math]::Ceiling($bounds.Right) - $origin.X,
                    [int][Math]::Ceiling($bounds.Bottom) - $origin.Y)
                $background = $frame.GetPixel($text.Left - 1, [int]($text.Top + $text.Height / 2))
                Get-TextBaseline $frame $text $background
            }
            [ordered]@{ name = $row.name; titleBaseline = $bases[0]; sizeBaseline = $bases[1];
                folderTop = $row.folder.Top - $origin.Y; folderBottom = $row.folder.Bottom - $origin.Y }
        }
        $record = [ordered]@{ state = $state; theme = $removal.theme; rows = @($geometry); footer = $layout.footer - $origin.Y }
        ($record | ConvertTo-Json -Depth 4 -Compress) | Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'removal-geometry.jsonl')
        if ($Capture) {
            $first, $last = $layout.rows
            $crop = [Drawing.Rectangle]::FromLTRB([int]$first.title.Left - $origin.X - 3, [int]$first.title.Top - $origin.Y - 4,
                [int]$last.usage.Right - $origin.X + 3, [int]$last.folder.Bottom - $origin.Y + 4)
            $bitmap = $frame.Clone($crop, $frame.PixelFormat)
            try { $bitmap.Save((Join-Path $Work "group-$state-rows.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $bitmap.Dispose() }
        }
        foreach ($row in $geometry) {
            if ([Math]::Abs($row.titleBaseline - $row.sizeBaseline) -gt 1) {
                throw "Painted baselines for '$($row.name)' in $state differ: $($row.titleBaseline) and $($row.sizeBaseline)"
            }
        }
    } finally { $frame.Dispose() }
}

function Save-RemovalFrame([string]$state) {
    if (-not $Capture) { return }
    Start-Sleep -Milliseconds 320
    $image = Get-WindowBitmap -IncludeCaption
    try { $image.Save((Join-Path $Work "group-$state.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Removal-Footer([string]$action) {
    $cancel = (Named 'Cancelar' -Actionable).Current.BoundingRectangle
    $confirm = (Named $action -Actionable).Current.BoundingRectangle
    $client = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Removal window closed' }
    if ($cancel.Height -lt 30 -or [Math]::Abs($confirm.Height - $cancel.Height) -gt 1 -or
        [Math]::Abs($confirm.Top - $cancel.Top) -gt 1 -or $cancel.Right -gt $confirm.Left -or
        $cancel.Left -lt $origin.X -or $confirm.Right -gt $origin.X + $client.Right -or
        $confirm.Bottom -gt $origin.Y + $client.Bottom - 4) { throw "Clipped or misaligned removal footer for '$action'" }
    return $cancel.Top
}

function Detach-Removal([int]$height, [string]$title = 'Quitar transferencias · RustTorrent') {
    Invoke-Button (SelectionLabel 'Separar diálogo en una ventana')
    $script:windowHandle = Wait-Until 'detached confirmation and interactive manager' {
        $child = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($child -ne [IntPtr]::Zero -and (Named (SelectionLabel 'Ajustes')).Current.IsEnabled) { $child }
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 60, 50, 490, $height, $true)
}

function Check-GroupRemoval {
    Mark-Phase 'cancel group removal after opting into file deletion'
    Select-Group $names[0] $names[3] 17
    Invoke-Button 'Quitar transferencias…'
    Check-RemovalInventory 'attached'
    [void](Removal-Footer 'Quitar')
    Save-RemovalFrame 'attached'
    Mark-Phase 'review both folders and keep the footer visible in a detached 490 x 350 window'
    $manager = $windowHandle
    Detach-Removal 350
    Check-RemovalInventory 'compact'
    $footer = Removal-Footer 'Quitar'
    Save-RemovalFrame 'compact'
    Invoke-Button 'Eliminar también los archivos del disco'
    [void](Wait-Until 'permanent deletion warning and action visible' {
        (Named 'Los archivos se eliminarán de forma permanente.') -and (Named 'Eliminar archivos' -Actionable)
    })
    if ([Math]::Abs((Removal-Footer 'Eliminar archivos') - $footer) -gt 1) {
        throw 'Displaying the deletion warning moved the compact footer'
    }
    Invoke-Button 'Cancelar'
    $script:windowHandle = $manager
    [void](Wait-Until 'cancellation returned to the selected group' {
        -not (Named 'Eliminar archivos') -and (Named 'Quitar transferencias…').Current.IsEnabled
    })
    Wait-Paused '0101'
    [IO.File]::WriteAllText((Join-Path $Work 'cancelled'), '')
    [void](Wait-Until 'all files and session entries checked after cancellation' {
        Test-Path -LiteralPath (Join-Path $Work 'cancel-checked')
    })

    Mark-Phase "confirm group removal ($RemoveMode)"
    Invoke-Button 'Nombre'
    [void](Wait-Until 'manager now shows Delta before Atlas in descending name order' {
        (Transfer-Row $names[0]).Current.BoundingRectangle.Top -lt (Transfer-Row $names[3]).Current.BoundingRectangle.Top
    })
    Invoke-Button 'Quitar transferencias…'
    Check-RemovalInventory 'descending' -Descending
    $confirm = 'Quitar'
    if ($RemoveMode -eq 'delete') {
        Invoke-Button 'Eliminar también los archivos del disco'
        $confirm = 'Eliminar archivos'
    }
    [void](Wait-Until 'enabled removal confirmation' { (Named $confirm).Current.IsEnabled })
    Save-Capture
    $managerRoot = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    $nameProperty = [Windows.Automation.AutomationElement]::NameProperty
    $managerAction = [Windows.Automation.PropertyCondition]::new($nameProperty, 'Ajustes')
    $cancelAction = [Windows.Automation.PropertyCondition]::new($nameProperty, 'Cancelar')
    $timer = [Diagnostics.Stopwatch]::new()
    if ($HoldSessionReader) {
        [IO.File]::WriteAllText((Join-Path $Work 'arm-reader'), '')
        [void](Wait-Until 'temporary session reader active' { Test-Path -LiteralPath (Join-Path $Work 'reader-ready') })
    }
    Invoke-Button $confirm 14 $timer
    $startedAt = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() - $timer.ElapsedMilliseconds
    [void](Wait-Until 'confirmation released the manager' {
        $managerRoot.FindFirst($descendants, $managerAction).Current.IsEnabled -and
            -not $managerRoot.FindFirst($descendants, $cancelAction)
    })
    $interactive = $timer.ElapsedMilliseconds
    [void](Wait-Until 'only the two unselected torrents remain' {
        if ((Named 'Transferencias retiradas: 1 de 2.') -or (Named 'Transferencias retiradas: 0 de 2.')) {
            throw 'The removal did not commit both transfers'
        }
        (Transfer-Row $names[1]) -and (Transfer-Row $names[2]) -and
            -not (Transfer-Row $names[0]) -and -not (Transfer-Row $names[3])
    } 30)
    "$startedAt,$interactive,$($timer.ElapsedMilliseconds)" | Set-Content -LiteralPath (Join-Path $Work 'removal-times.csv')
    Mark-Phase 'reopen the private library and check the surviving rows'
    Close-TestLibrary
    Open-TestLibrary -Survivors
}

function Show-RemovalFailure {
    $details = Named 'Detalles técnicos'
    if (-not $details) { return }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    $pattern = $null
    if ($details.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        $pattern.Invoke()
    } elseif ($details.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$pattern)) {
        $pattern.Expand()
    }
    Start-Sleep -Milliseconds 400
    $expanded = @(Controls | Where-Object { (Label $_) -match '#\d+:|os error' })
    if (-not $expanded.Count) {
        $details = Named 'Detalles técnicos'
        $bounds = $details.Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return }
        $x = [int]($bounds.Left + $bounds.Width / 2 - $origin.X)
        $y = [int]($bounds.Top + $bounds.Height / 2 - $origin.Y)
        $point = [IntPtr](($y -shl 16) -bor $x)
        foreach ($msg in 0x200, 0x201, 0x202) {
            $flags = if ($msg -eq 0x201) { 1 } else { 0 }
            [void][SmokeWindow]::PostMessage($windowHandle, $msg, [IntPtr]$flags, $point)
            Start-Sleep -Milliseconds 90
        }
    }
    Start-Sleep -Milliseconds 320
}

function Scroll-Removal($x, $y) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Removal window closed' }
    $point = ([int]($y - $origin.Y) -shl 16) -bor [int]($x - $origin.X)
    $screen = ([int]$y -shl 16) -bor [int]$x
    foreach ($step in 0..3) {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point + $step % 2))
        [void][SmokeWindow]::PostMessage($windowHandle, 0x20a, [IntPtr](-120 -shl 16), [IntPtr]$screen)
        Start-Sleep -Milliseconds 35
    }
}

function Check-RemovalScroll {
    $first = $removal.inventory[0]
    $last = $removal.inventory[-1]
    Mark-Phase 'select seven adjacent rows in the manager and detach their confirmation'
    Select-Group $first.name $last.name 16 $names.Count
    Invoke-Button 'Quitar transferencias…'
    $manager = $windowHandle
    Detach-Removal 350
    $top = Wait-Until 'complete inventory with its first destination visible' {
        $firstPath = Named $first.folder
        $delete = Named 'Eliminar también los archivos del disco' -Actionable
        $keep = Named 'Quitar de la biblioteca y conservar archivos' -Actionable
        if (-not $firstPath -or $firstPath.Current.IsOffscreen -or -not $delete -or -not $delete.Current.IsEnabled -or
            -not $keep -or -not (Named $removal.total)) { return $false }
        if (-not $keep.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected) {
            throw 'The seven-item confirmation did not start in Keep mode'
        }
        $firstPath.Current.BoundingRectangle
    }
    $footer = Removal-Footer 'Quitar'
    $lastPath = Named $last.folder
    if ($lastPath -and -not $lastPath.Current.IsOffscreen -and $lastPath.Current.BoundingRectangle.Bottom -le $footer) {
        throw 'The last row was already visible before scrolling'
    }
    Save-RemovalFrame 'scroll-top'
    Mark-Phase 'scroll to the seventh destination and read its own name, folder and 64 KiB'
    [void](Wait-Until 'last folder and associated totals above the fixed footer' {
        $label = Named $last.name
        $path = Named $last.folder
        $usage = Named $last.usage
        if ($label -and $path -and $usage -and -not $path.Current.IsOffscreen) {
            $h = $label.Current.BoundingRectangle
            $p = $path.Current.BoundingRectangle
            $s = $usage.Current.BoundingRectangle
            if ($h.Height -ge 12 -and $p.Height -ge 12 -and [Math]::Abs($s.Top - $h.Top) -le 2 -and
                $p.Top -ge $h.Bottom - 1 -and $p.Top - $h.Bottom -le 12 -and $p.Bottom -le $footer - 3) {
                return $true
            }
        }
        Scroll-Removal ($top.Left + 32) $top.Top
        return $false
    })
    if ([Math]::Abs((Removal-Footer 'Quitar') - $footer) -gt 1) { throw 'Scrolling moved the confirmation footer' }
    Save-RemovalFrame 'scroll-bottom'
    Invoke-Button 'Cancelar'
    $script:windowHandle = $manager
    [void](Wait-Until 'all original rows remain selected after cancellation' { Named "$($names.Count) transferencias seleccionadas" })
    Close-TestLibrary
    Mark-Phase 'reopen the seven original transfers'
    Open-TestLibrary
}
