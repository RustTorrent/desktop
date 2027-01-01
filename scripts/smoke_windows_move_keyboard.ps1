# The storage worker opens a private desktop and a paused transfer with 32 matching files.
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')

function Send-InventoryKey([int]$key) {
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16)
    if ($key -in (0x21..0x28) -or $key -eq 0x2e) { $bits = $bits -bor 0x01000000 }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]$key, [IntPtr]$bits)) { throw "Key down failed for $key" }
    try { Start-Sleep -Milliseconds 65 }
    finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000)) }
}

function Inventory-Value([string]$name) {
    $node = Named $name
    if ($node) { $node.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Wait-InventorySearch([string]$query) {
    try {
        $null = Wait-Until "the search editor holds '$query' and keyboard focus" {
            (Named $search).Current.HasKeyboardFocus -and (Inventory-Value $search) -ceq $query
        } 5
    } catch {
        $focus = @(Controls | Where-Object { $_.Current.HasKeyboardFocus } | ForEach-Object { Label $_ })
        throw "$($_.Exception.Message). Current focus: '$($focus -join ' / ')', query: '$(Inventory-Value $search)'"
    }
}

function Wait-KeyboardFile([int]$sector, [string]$keyName) {
    $name = 'Mapas\Sector {0:00}\Curva.txt' -f $sector
    try {
        Wait-Until "$keyName focuses the full result '$name' and scrolls it above the footer" {
            $row = Named $name -Actionable
            if (-not $row -or -not $row.Current.HasKeyboardFocus -or $row.Current.IsOffscreen) { return }
            $rect = $row.Current.BoundingRectangle
            if ($rect.Height -ge 39 -and $rect.Top -ge (Named $order).Current.BoundingRectangle.Bottom -and
                $rect.Bottom -le (Named $schedule).Current.BoundingRectangle.Top -and
                (Get-UiDescription $windowHandle $name -Focusable) -ceq ("Mostrar en su carpeta · {0},0 KiB" -f $sector) -and
                (Named $results) -and (Inventory-Value $search) -ceq 'curva' -and
                (Inventory-Value $order) -ceq 'Mayor tamaño primero') { $rect }
        } 5
    } catch {
        $focused = @(Controls | Where-Object { $_.Current.HasKeyboardFocus } | ForEach-Object { Label $_ })
        throw "$($_.Exception.Message). Current focus: '$($focused -join ' / ')', query: '$(Inventory-Value $search)'"
    }
}

function Count-CompleteKeyboardFiles([double]$rowHeight) {
    $top = (Named $order).Current.BoundingRectangle.Bottom
    $bottom = (Named $schedule).Current.BoundingRectangle.Top
    @(Controls | Where-Object {
        $rect = $_.Current.BoundingRectangle
        (Label $_) -match '^Mapas\\Sector \d{2}\\Curva\.txt$' -and -not $_.Current.IsOffscreen -and
            $rect.Height -ge $rowHeight - 1 -and $rect.Top -ge $top -and $rect.Bottom -le $bottom
    }).Count
}

function Get-KeyboardGap([Nullable[double]]$expected) {
    # The attached editor recentres itself when a two-file folder replaces
    # the long list. Measure the file inside that editor, once its layout settles.
    $sample = [Diagnostics.Stopwatch]::StartNew()
    $stable = [Diagnostics.Stopwatch]::StartNew()
    $last = $null
    do {
        $file = Named 'Mapas\Sector 01\Curva.txt' -Actionable
        $button = Named $schedule -Actionable
        if ($file -and $button -and $file.Current.HasKeyboardFocus -and -not $file.Current.IsOffscreen) {
            $gap = $button.Current.BoundingRectangle.Top - $file.Current.BoundingRectangle.Bottom
            if ($gap -ge 0 -and $gap -eq $last -and $stable.ElapsedMilliseconds -ge 220 -and
                ($null -eq $expected -or [Math]::Abs($gap-$expected) -le 1 -or $sample.ElapsedMilliseconds -ge 2000)) { return $gap }
            if ($gap -ne $last) { $stable.Restart(); $last = $gap }
        } else { $stable.Restart(); $last = $null }
        Start-Sleep -Milliseconds 60
    } while ($sample.Elapsed.TotalSeconds -lt 4)
    throw 'The last file did not settle above the move footer'
}

function Save-KeyboardInventory([string]$stage, [int]$page, [double]$gap) {
    if (-not $Capture) { return }
    if ($stage.EndsWith('-return')) {
        # Show the active-window focus outline in the capture without changing
        # the logical focus established by Escape.
        [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 150
    }
    $row = (Named 'Mapas\Sector 01\Curva.txt' -Actionable).Current.BoundingRectangle
    @{view=$stage; pageSize=$page; pageDownSector=32-$page; lastSector=1; rowHeight=$row.Height; footerGap=$gap} |
        ConvertTo-Json -Compress | Add-Content -LiteralPath (Join-Path $Work 'inventory-keyboard.jsonl') -Encoding UTF8
    if ($stage.StartsWith('attached')) {
        Save-Review
        Copy-Item -LiteralPath (Join-Path $Work 'review.png') -Destination (Join-Path $Work "inventory-keyboard-$stage.png")
    } else {
        $bitmap = Get-WindowBitmap -IncludeCaption
        try { $bitmap.Save((Join-Path $Work "inventory-keyboard-$stage.png"), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $bitmap.Dispose() }
    }
}

function Test-InventoryKeys([string]$view) {
    Phase "Use the search and the list by keyboard in the $view inventory"
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    if ((Inventory-Value $search) -ne '') { Invoke-Button 'Borrar búsqueda' }
    Enter-SearchText $search 'xcurva'
    $null = Wait-Until 'empty results before editing the query using the caret' { Named 'Ningún archivo coincide.' }
    Send-InventoryKey 0x24 # Home stays in the text editor.
    Send-InventoryKey 0x2e # Delete at the start.
    Wait-InventorySearch 'curva'
    Send-InventoryKey 0x23 # End stays in the text editor.
    [TrackerText]::Type($windowHandle, 'x')
    Wait-InventorySearch 'curvax'
    Send-InventoryKey 0x08
    Wait-InventorySearch 'curva'
    $null = Wait-Until '32 matching paths from the full 38-file inventory' { Named $results }

    Send-InventoryKey 0x28
    $null = Wait-KeyboardFile 32 'Down from search'
    Send-InventoryKey 0x26
    Wait-InventorySearch 'curva'
    Send-InventoryKey 0x28
    $null = Wait-KeyboardFile 32 'Down after returning to search'
    Send-InventoryKey 0x28
    $null = Wait-KeyboardFile 31 'Down on the first file'
    Send-InventoryKey 0x26
    $first = Wait-KeyboardFile 32 'Up on the second file'
    $page = Count-CompleteKeyboardFiles $first.Height
    if ($page -lt 2 -or $page -gt 16) { throw "Unexpected visible page of $page complete rows in $view" }
    Send-InventoryKey 0x22
    $null = Wait-KeyboardFile (32 - $page) "Page Down by $page full rows"
    Send-InventoryKey 0x21
    $null = Wait-KeyboardFile 32 'Page Up to the first result'
    Send-InventoryKey 0x23
    $null = Wait-KeyboardFile 1 'End'
    Send-InventoryKey 0x24
    $null = Wait-KeyboardFile 32 'Home'
    Send-InventoryKey 0x23
    $null = Wait-KeyboardFile 1 'End again'
    Send-InventoryKey 0x28
    $null = Wait-KeyboardFile 1 'Down at the last result'
    $before = Get-KeyboardGap
    Save-KeyboardInventory $view $page $before
    Send-InventoryKey 0x0d
    $null = Wait-Until 'Enter reveals the exact folder of the focused result' {
        $row = Named 'Curva.txt'
        $row -and $row.Current.HasKeyboardFocus -and -not $row.Current.IsOffscreen -and
            (Named 'Mapas/Sector 01') -and (Named '2 archivos en disco · 1,5 KiB') -and
            (Named 'Volver a los resultados' -Actionable) -and (Inventory-Value $search) -ceq ''
    }
    Send-InventoryKey 0x28
    $null = Wait-Until 'Down focuses the read-only sibling in the same folder' {
        (Named 'Notas.txt').Current.HasKeyboardFocus -and (Get-UiDescription $windowHandle 'Notas.txt' -Focusable) -ceq '512 B'
    }
    Send-InventoryKey 0x0d
    $null = Wait-Until 'Enter on the read-only sibling preserves the folder and focus' {
        (Named 'Notas.txt').Current.HasKeyboardFocus -and (Named 'Mapas/Sector 01') -and (Named 'Volver a los resultados')
    }
    Send-InventoryKey 0x26
    $null = Wait-Until 'Up returns to the initial file in its own folder' { (Named 'Curva.txt').Current.HasKeyboardFocus }
    Send-InventoryKey 0x1b
    $null = Wait-KeyboardFile 1 'Escape back to the search'
    $after = Get-KeyboardGap $before
    Save-KeyboardInventory "$view-return" $page $after
    if ([Math]::Abs($after-$before) -gt 1) {
        "Returning to the same file changed its gap to the $view footer: $before to $after" |
            Add-Content -LiteralPath (Join-Path $Work 'inventory-layout-problems.txt') -Encoding UTF8
    }
    Invoke-Modified 17 {
        Send-InventoryKey 0x46
        Wait-InventorySearch 'curva'
    }
    $null = Wait-Until 'Ctrl+F selects the complete query in the native text pattern' {
        $selection = (Named $search).GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()
        $selection.Count -eq 1 -and $selection[0].GetText(-1) -ceq 'curva'
    }
    # Use a native text event after releasing Ctrl, so this is a replacement
    # character and cannot be interpreted as the Windows Undo shortcut.
    [TrackerText]::Type($windowHandle, 'z')
    Wait-InventorySearch 'z'
    $null = Wait-Until 'replacing the entire query returns no matches' { Named 'Ningún archivo coincide.' }
    Send-InventoryKey 0x28
    Wait-InventorySearch 'z'
    if (-not (Named 'Ningún archivo coincide.') -or -not (Named '0 de 38 archivos · 0 B') -or (Named $schedule).Current.HasKeyboardFocus) {
        throw 'Down from an empty search moved past the inventory'
    }
}

function Test-KeyboardInventory {
    $search = 'Buscar en los archivos'
    $order = 'Ordenar archivos'
    $schedule = 'Programar traslado'
    $results = '32 de 38 archivos · 528,0 KiB'
    $manager = $windowHandle
    Invoke-Button 'Archivos'
    Invoke-Button 'Ubicación'
    Invoke-Button 'Mover…'
    Choose-Destination $case.root
    Wait-Review $case.root $true
    Invoke-Button 'Ver archivos'
    Set-FileView $order 'Mayor tamaño primero' $order
    Test-InventoryKeys 'attached'
    $script:windowHandle = Detach-MoveReview
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 42, 490, 365, $true)
    Test-InventoryKeys 'detached'
    Invoke-Button 'Cancelar'
    $script:windowHandle = $manager
    $null = Wait-Until 'cancel returns to the same transfer without scheduling its move' {
        (Named 'Atlas de costa') -and (Named 'Ajustes').Current.IsEnabled -and -not (Named 'Reiniciar y trasladar')
    }
    Close-RetryLibrary
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'original library opens after cancelling the keyboard review' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    $null = Wait-Until 'the original transfer is present after restart' { Named 'Atlas de costa' }
    Close-RetryLibrary
}
