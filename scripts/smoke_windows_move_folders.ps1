# Runs inside the storage worker on a private desktop, using a paused local fixture.
function Confirm-MoveSearchBaseline([string]$backLabel, [string]$view, [switch]$PassThru) {
    $sample = Get-StableMoveRow $backLabel -fieldName 'Buscar en los archivos'
    $back, $search, $origin, $frame = $sample.summary, $sample.selector, $sample.origin, $sample.frame
    try {
        $scale = [StorageWindow]::GetDpiForWindow($windowHandle) / 96.0
        if ($scale -le 0 -or [Math]::Abs($back.Height - 32 * $scale) -gt 1 -or
            [Math]::Abs($back.Top - $search.Top) -gt 1 -or [Math]::Abs($back.Bottom - $search.Bottom) -gt 1 -or
            $search.Left -le $back.Right) { throw "Move toolbar has mismatched control bounds in $view ($back, $search)" }

        $baseline = foreach ($control in @($back, $search)) {
            # Sample the text inside each control. Skip the magnifier, field
            # border and clear action, which have their own vertical centres.
            $inset = if ($control -eq $search) { 32 } else { 5 }
            $text = [Drawing.Rectangle]::FromLTRB([int]($control.Left - $origin.X + $inset * $scale),
                [int]($control.Top - $origin.Y + 3 * $scale), [int]($control.Right - $origin.X - 5 * $scale),
                [int]($control.Bottom - $origin.Y - 3 * $scale))
            # An empty field paints the caret at the text's first pixel.
            $background = $frame.GetPixel($text.Right-1, $text.Top)
            Get-TextBaseline $frame $text $background
        }
        $cancel = (Named 'Cancelar' -Actionable).Current.BoundingRectangle
        $schedule = (Named 'Programar traslado' -Actionable).Current.BoundingRectangle
        $clear = Named 'Borrar búsqueda' -Actionable
        # With a query the editor and its clear button share the field. The
        # button is centred half a field-height in from the trailing edge.
        $field = $search
        if ($clear) {
            $clearBounds = $clear.Current.BoundingRectangle
            $field.Width = $clearBounds.Left + ($clearBounds.Width + $search.Height) / 2 - $search.Left
        }
        $controls = [ordered]@{back=$back; search=$field; cancel=$cancel; schedule=$schedule}
        $bounds = [ordered]@{}
        foreach ($name in $controls.Keys) {
            $rect = $controls[$name]
            $bounds[$name] = @($rect.Left, $rect.Top, $rect.Right, $rect.Bottom)
        }
        if ($Capture) {
            $area = [Drawing.Rectangle]::FromLTRB([int]$back.Left-$origin.X, [int]$back.Top-$origin.Y,
                [int]$field.Right-$origin.X, [int]$field.Bottom-$origin.Y)
            $crop = $frame.Clone($area, $frame.PixelFormat)
            try { $crop.Save((Join-Path $Work "inventory-toolbar-$view.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $crop.Dispose() }
            @{view=$view; scale=$scale; bounds=$bounds; backBaseline=$baseline[0]; searchBaseline=$baseline[1];
                buttonHeight=$back.Height; searchHeight=$search.Height} | ConvertTo-Json -Compress |
                Add-Content -LiteralPath (Join-Path $Work 'inventory-toolbar.jsonl') -Encoding UTF8
        }
        if ([Math]::Abs($baseline[0] - $baseline[1]) -gt 1) {
            throw "In $view the button text ends at y=$($baseline[0]) and search text at y=$($baseline[1])"
        }
        if ($PassThru) { return $bounds }
    } finally { $frame.Dispose() }
}

function Test-MoveFolders {
    Phase 'Open the move review and choose a destination'
    Invoke-Button 'Archivos'
    Invoke-Button 'Ubicación'
    Invoke-Button 'Mover…'
    Choose-Destination $case.root
    if (Test-Path -LiteralPath (Join-Path $Work 'measure-reference-row')) {
        Test-MoveReferenceRow
        return
    }
    Wait-Review $case.root $true
    $total = '6 archivos en disco · 289,5 KiB'
    Phase 'Read the flat file count beside the size selector'
    Invoke-Button 'Ver archivos'
    $positions = [ordered]@{}
    $positions['placeholder'] = Confirm-MoveSearchBaseline 'Volver al resumen' 'attached-placeholder' -PassThru
    Enter-SearchText 'Buscar en los archivos' 'costa'
    $null = Wait-Until 'three matching files in the flat list' { Named '3 de 6 archivos · 288,0 KiB' }
    $positions['filtered'] = Confirm-MoveSearchBaseline 'Volver al resumen' 'attached-input' -PassThru
    $null = Wait-Until 'focus in the filtered move search' { (Named 'Buscar en los archivos').Current.HasKeyboardFocus }
    [TrackerText]::Type($windowHandle, 'x')
    $null = Wait-Until 'the search has no matching files' {
        (Named 'Ningún archivo coincide.') -and (Named '0 de 6 archivos · 0 B') -and (Named 'Buscar en los archivos').Current.HasKeyboardFocus
    }
    $positions['empty'] = Confirm-MoveSearchBaseline 'Volver al resumen' 'attached-empty' -PassThru
    if ($Capture) {
        Save-Review
        Copy-Item -LiteralPath (Join-Path $Work 'review.png') -Destination (Join-Path $Work 'inventory-empty.png')
    }
    Invoke-Button 'Borrar búsqueda'
    $null = Wait-Until 'all files return to the flat list' { (Named $total) -and (Named 'Buscar en los archivos').Current.HasKeyboardFocus }
    $positions['cleared'] = Confirm-MoveSearchBaseline 'Volver al resumen' 'attached-cleared' -PassThru
    foreach ($state in 'filtered','empty','cleared') {
        foreach ($control in $positions.placeholder.Keys) {
            for ($edge = 0; $edge -lt 4; $edge++) {
                $before = $positions.placeholder[$control][$edge]
                $after = $positions[$state][$control][$edge]
                if ([Math]::Abs($after - $before) -gt 1) {
                    throw "Filtering moved the $control edge $edge from $before to $after in the $state state"
                }
            }
        }
    }
    $alphabetical = @('Cartas\Leyenda.txt', 'Notas.txt', 'Sonido\Costa.flac')
    $orders = @(
        @{ label='Por ruta'; sample='files-path'; names=$alphabetical },
        @{ label='Menor tamaño primero'; sample='files-smallest'; names=$alphabetical[1,0,2] },
        @{ label='Mayor tamaño primero'; sample='files'; names=$alphabetical[2,0,1] }
    )
    $reference = $null
    foreach ($order in $orders) {
        Set-FileView 'Ordenar archivos' $order.label 'Ordenar archivos'
        $null = Wait-Until "the visible rows follow '$($order.label)'" {
            $top = foreach ($name in $order.names) {
                $row = Named $name
                if (-not $row) { return $false }
                $row.Current.BoundingRectangle.Top
            }
            return $top[0] -lt $top[1] -and $top[1] -lt $top[2]
        }
        $measured = Confirm-MoveTextBaseline $total -captureName $order.sample -PassThru
        if ($null -eq $reference) { $reference = $measured }
        Confirm-StableMoveSort $reference $measured $order.label
    }
    if (Test-Path -LiteralPath (Join-Path $Work 'measure-zoom')) {
        . (Join-Path $PSScriptRoot 'smoke_windows_move_zoom.ps1')
        Test-MoveZoom $total
    }
    if ($Capture) {
        Save-Review
        Copy-Item -LiteralPath (Join-Path $Work 'review.png') -Destination (Join-Path $Work 'inventory-files.png')
    }
    Open-FileView 'Ordenar archivos'
    $null = Wait-Until 'three full-width sort choices' {
        $choices = @('Por ruta', 'Mayor tamaño primero', 'Menor tamaño primero') | ForEach-Object { Named $_ -Actionable }
        if ($choices.Count -ne 3) { return $false }
        $bounds = $choices[0].Current.BoundingRectangle
        $field = (Named 'Ordenar archivos').Current.BoundingRectangle
        foreach ($choice in $choices) {
            $row = $choice.Current.BoundingRectangle
            if ([Math]::Abs($row.Left - $bounds.Left) -gt 1 -or [Math]::Abs($row.Right - $bounds.Right) -gt 1 -or
                [Math]::Abs($row.Height - $field.Height) -gt 1) { return $false }
        }
        return $bounds.Width -ge $field.Width * 0.85
    }
    if ($Capture) {
        $stable = Get-StableMoveRow $total -WithMenu
        $stable.frame.Dispose()
        Save-Review
        Copy-Item -LiteralPath (Join-Path $Work 'review.png') -Destination (Join-Path $Work 'inventory-order-menu.png')
    }
    Invoke-Button 'Por ruta'
    Invoke-Button 'Volver al resumen'
    Phase 'Read and sort the root inventory'
    Invoke-Button 'Ver carpetas'
    $null = Wait-Until 'recursive size and file count of both visible folders' {
        (Get-UiDescription $windowHandle 'Cartas' -Focusable) -eq '3 archivos · 193,0 KiB' -and
            (Get-UiDescription $windowHandle 'Sonido' -Focusable) -eq '1 archivo · 96,0 KiB' -and
            (Get-UiDescription $windowHandle 'Borradores' -Focusable) -eq '1 archivo · 0 B' -and (Named $total)
    }
    Set-FileView 'Ordenar archivos' 'Menor tamaño primero' 'Ordenar archivos'
    $null = Wait-Until 'root file, smaller folder, larger folder' {
        (Named 'Notas.txt').Current.BoundingRectangle.Top -lt (Named 'Sonido').Current.BoundingRectangle.Top -and
            (Named 'Sonido').Current.BoundingRectangle.Top -lt (Named 'Cartas').Current.BoundingRectangle.Top
    }
    Set-FileView 'Ordenar archivos' 'Mayor tamaño primero' 'Ordenar archivos'
    $null = Wait-Until 'largest folder first' {
        (Named 'Cartas').Current.BoundingRectangle.Top -lt (Named 'Sonido').Current.BoundingRectangle.Top -and
            (Named 'Notas.txt').Current.BoundingRectangle.Top -lt (Named 'Borradores').Current.BoundingRectangle.Top
    }
    Confirm-MoveTextBaseline $total -captureName 'folders'
    if ($Capture) {
        Save-Review
        Copy-Item -LiteralPath (Join-Path $Work 'review.png') -Destination (Join-Path $Work 'inventory-attached.png')
    }
    $manager = $windowHandle
    Phase 'Open the nested folders in a separate window'
    $script:windowHandle = Detach-MoveReview
    [void][SmokeWindow]::MoveWindow($windowHandle, 80, 40, 490, 365, $true)
    Invoke-Button 'Cartas'
    $subtotal = '3 archivos en disco · 193,0 KiB'
    $null = Wait-Until 'two child folders and one direct file' {
        (Named $subtotal) -and (Named 'Leyenda.txt') -and (Named $case.north) -and (Named $case.south) -and -not (Named 'Sonido')
    }
    Confirm-MoveTextBaseline $subtotal -captureName 'detached'
    Confirm-MoveSearchBaseline 'Subir un nivel' 'detached-placeholder'
    if ($Capture) {
        $image = Get-WindowBitmap -IncludeCaption
        try { $image.Save((Join-Path $Work 'inventory-detached.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $image.Dispose() }
    }
    $lineHeight = (Named $subtotal).Current.BoundingRectangle.Height
    [void][SmokeWindow]::MoveWindow($windowHandle, 80, 40, 360, 365, $true)
    Confirm-MoveTextBaseline $subtotal $lineHeight -captureName 'wrapped'
    if ($Capture) {
        $image = Get-WindowBitmap -IncludeCaption
        try { $image.Save((Join-Path $Work 'inventory-wrapped.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $image.Dispose() }
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 80, 40, 490, 365, $true)
    Enter-SearchText 'Buscar en los archivos' 'costa'
    Phase 'Check matching filenames and restore keyboard focus'
    $null = Wait-Until 'same filename in two descendants, excluding the other root folder' {
        (Named '2 de 3 archivos · 192,0 KiB') -and (Named "Cartas\$($case.north)\Costa.txt") -and
            (Named "Cartas\$($case.south)\Costa.txt") -and -not (Named 'Sonido\Costa.flac')
    }
    Confirm-MoveTextBaseline '2 de 3 archivos · 192,0 KiB' -captureName 'search'
    Confirm-MoveSearchBaseline 'Subir un nivel' 'detached-input'
    if ($Capture) {
        $image = Get-WindowBitmap -IncludeCaption
        try { $image.Save((Join-Path $Work 'inventory-search.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $image.Dispose() }
    }
    Press-ReviewEscape { (Named $case.north) -and (Named $case.south) -and (Named $subtotal) }
    Invoke-Button $case.north
    $null = Wait-Until 'one local file in the selected subfolder' { (Named 'Costa.txt') -and (Named '1 archivo en disco · 128,0 KiB') }
    Press-ReviewEscape { (Named $case.north -Actionable).Current.HasKeyboardFocus }
    Invoke-Button 'Subir un nivel'
    $null = Wait-Until 'keyboard focus returned to the root folder' { (Named 'Cartas' -Actionable).Current.HasKeyboardFocus }
    Invoke-Button 'Sonido'
    Enter-SearchText 'Buscar en los archivos' 'flac'
    $null = Wait-Until 'only the audio branch is visible' { Named '1 de 1 archivo · 96,0 KiB' }
    Invoke-Button 'Programar traslado'
    Finish-InventoryMove $manager
}

function Confirm-StableMoveSort($reference, $measured, [string]$choice) {
    foreach ($property in 'fieldLeft', 'fieldRight', 'fieldHeight', 'controlCentre', 'countBaseline', 'sortBaseline') {
        if ([Math]::Abs($reference[$property] - $measured[$property]) -gt 1) {
            throw "Selecting '$choice' moved $property from $($reference[$property]) to $($measured[$property])"
        }
    }
}

function Measure-CompactMoveFields([string]$stage) {
    $sample = Get-StableMoveRow 'Buscar en los archivos'
    $search, $sort, $origin, $frame = $sample.summary, $sample.selector, $sample.origin, $sample.frame
    try {
        $scale = [StorageWindow]::GetDpiForWindow($windowHandle) / 96.0
        $clear = Named 'Borrar búsqueda' -Actionable
        if ([bool]$clear -ne ($stage -eq 'typed')) { throw "Unexpected clear action in the $stage search field" }
        $fieldRight = $search.Right
        $clearLeft = $null
        if ($clear) {
            $hit = $clear.Current.BoundingRectangle
            $clearLeft = $hit.Left-$origin.X
            if ($hit.Left -lt $search.Right-1 -or $hit.Right -ge $sort.Left -or
                    [Math]::Abs(($hit.Top+$hit.Bottom-$search.Top-$search.Bottom)/2) -gt 1) {
                throw "The clear action intrudes on the editable text or neighbouring sort: $search / $hit / $sort"
            }
            $fieldRight = ($hit.Left+$hit.Right+$search.Height)/2
        }
        $sortInk = [Drawing.Rectangle]::Empty
        $text = foreach ($bounds in @($search, $sort)) {
            $leftInset, $rightInset = if ($bounds -eq $search) { 32,5 } else { 5,25 }
            $area = [Drawing.Rectangle]::FromLTRB([int]($bounds.Left-$origin.X+$leftInset*$scale),
                [int]($bounds.Top-$origin.Y+4*$scale), [int]($bounds.Right-$origin.X-$rightInset*$scale),
                [int]($bounds.Bottom-$origin.Y-4*$scale))
            $bg = $frame.GetPixel($area.Right-1,$area.Top)
            if ($bounds -eq $sort) { $sortInk = [StorageWindow]::InkBounds($frame,$area,$bg) }
            Get-TextBaseline $frame $area $bg
        }
        $right = $sort.Right - $origin.X
        $mid = ($sort.Top+$sort.Bottom)/2 - $origin.Y
        $arrowBounds = Get-MoveSortArrowBounds $frame $sort $origin $scale
        $arrow = ($arrowBounds.Top+$arrowBounds.Bottom)/2
        $sortInkCentre = ($sortInk.Top+$sortInk.Bottom)/2
        $metrics = [ordered]@{state=$stage; scale=$scale; clientWidth=$frame.Width; clientHeight=$frame.Height
            searchHeight=$search.Height; sortHeight=$sort.Height; searchTop=$search.Top-$origin.Y
            sortTop=$sort.Top-$origin.Y; sortRight=$right; searchLeft=$search.Left-$origin.X; searchRight=$fieldRight-$origin.X
            editRight=$search.Right-$origin.X; clearLeft=$clearLeft; searchBaseline=$text[0]; sortBaseline=$text[1]
            controlCentre=$mid; arrowCentre=$arrow; sortInkCentre=$sortInkCentre
            topInkInset=$sortInk.Top-($sort.Top-$origin.Y); bottomInkInset=$sort.Bottom-$origin.Y-$sortInk.Bottom}
        if ($Capture) {
            $frame.Save((Join-Path $Work "inventory-short-$stage.png"),[Drawing.Imaging.ImageFormat]::Png)
            $metrics | ConvertTo-Json -Compress | Add-Content (Join-Path $Work 'inventory-short-toolbar.jsonl') -Encoding UTF8
        }
        if ($frame.Height/$scale -ge 260 -or $sort.Left -le $search.Right -or
                [Math]::Abs($search.Height-32*$scale) -gt 1 -or [Math]::Abs($sort.Height-$search.Height) -gt 1 -or
                [Math]::Abs($search.Top-$sort.Top) -gt 1 -or [Math]::Abs($search.Bottom-$sort.Bottom) -gt 1 -or
                [Math]::Abs($text[0]-$text[1]) -gt 1 -or [Math]::Abs($arrow-$mid) -gt 1 -or
                [Math]::Abs($sortInkCentre-$mid) -gt [Math]::Max(1.,$scale)) {
            throw "Misaligned search and sort in short move editor: $($metrics | ConvertTo-Json -Compress)"
        }
        return $metrics
    } finally { $frame.Dispose() }
}

function Test-MoveReferenceRow {
    $summary = '5 archivos en disco · 512,0 KiB'
    $problems = [Collections.Generic.List[string]]::new()
    Invoke-Button 'Ver archivos'
    $null = Wait-Until 'the exact five on-disk files and size from the Windows report' { Named $summary }
    foreach ($stage in 'attached', 'detached') {
        if ($stage -eq 'detached') { $script:windowHandle = Detach-MoveReview }
        $reference = $null
        foreach ($order in @(@('Por ruta','path'), @('Menor tamaño primero','smallest'), @('Mayor tamaño primero','largest'))) {
            Set-FileView 'Ordenar archivos' $order[0] 'Ordenar archivos'
            $sample = "$stage-$($order[1])"
            $null = Wait-Until "closed sort field and expected first file for $sample" {
                if (Named 'Por ruta' -Actionable) { return $false }
                $first = foreach ($path in 'Apendice.txt','Resumen.txt','Mapas\Costa.txt','Mapas\Estuario.txt','Mapas\Reserva.txt') {
                    $node = Named $path -Actionable
                    if (-not $node) { return $false }
                    [pscustomobject]@{Name=$path; Top=$node.Current.BoundingRectangle.Top}
                }
                $name = ($first | Sort-Object Top | Select-Object -First 1).Name
                switch ($order[1]) {
                    path { $name -ceq 'Apendice.txt' }
                    smallest { $name.StartsWith('Mapas\') }
                    largest { $name -ceq 'Resumen.txt' }
                }
            }
            try {
                $measured = Confirm-MoveTextBaseline $summary -captureName $sample -SaveWindow:($order[1] -eq 'largest') -PassThru
                if ($null -eq $reference) { $reference = $measured }
                Confirm-StableMoveSort $reference $measured $order[0]
            }
            catch { $problems.Add("$sample - $($_.Exception.Message)") }
        }
        # Leave the size order active while filtering changes the adjacent text.
        foreach ($filter in @(
            @{ caption='1 de 5 archivos · 384,0 KiB'; state='one-match' },
            @{ caption='0 de 5 archivos · 0 B'; state='no-matches' },
            @{ caption=$summary; state='cleared' }
        )) {
            switch ($filter.state) {
                'one-match' { Enter-SearchText 'Buscar en los archivos' 'resumen' }
                'no-matches' { [TrackerText]::Type($windowHandle, 'x') }
                'cleared' { Invoke-Button 'Borrar búsqueda' }
            }
            $null = Wait-Until "updated count for $stage-$($filter.state)" { Named $filter.caption }
            try {
                $measured = Confirm-MoveTextBaseline $filter.caption -captureName "$stage-$($filter.state)" -PassThru
                if ($null -ne $reference) { Confirm-StableMoveSort $reference $measured $filter.state }
            } catch { $problems.Add("$stage-$($filter.state) - $($_.Exception.Message)") }
        }
    }
    Phase 'Measure the short detached search and sort fields on one row'
    [void][SmokeWindow]::MoveWindow($windowHandle,72,48,490,265,$true)
    $null = Wait-Until 'short layout places the search beside the sort field' {
        $search = (Named 'Buscar en los archivos').Current.BoundingRectangle
        $sort = (Named 'Ordenar archivos').Current.BoundingRectangle
        $search.Height -gt 0 -and $sort.Left -gt $search.Right -and [Math]::Abs($sort.Top-$search.Top) -le 2
    }
    $empty = Measure-CompactMoveFields 'placeholder'
    Enter-SearchText 'Buscar en los archivos' 'resumen'
    $null = Wait-Until 'the short editor filters the inventory to the 384 KiB file' {
        (Named '1 de 5 archivos · 384,0 KiB') -and (Named 'Resumen.txt' -Actionable)
    }
    $typed = Measure-CompactMoveFields 'typed'
    Invoke-Button 'Borrar búsqueda'
    $null = Wait-Until 'clearing restores the original five files in the short editor' { Named $summary }
    $cleared = Measure-CompactMoveFields 'cleared'
    foreach ($state in $typed,$cleared) {
        foreach ($edge in 'sortRight','searchLeft','searchRight') {
            if ([Math]::Abs($empty[$edge]-$state[$edge]) -gt 1) { throw "Filtering moved $edge in the short toolbar" }
        }
    }
    Invoke-Button 'Cancelar'
    if ($problems.Count) {
        $problems | Set-Content -LiteralPath (Join-Path $Work 'inventory-layout-problems.txt') -Encoding UTF8
        throw ($problems -join [Environment]::NewLine)
    }
}

function Finish-InventoryMove($manager) {
    Phase 'Restart and verify the full move'
    $script:windowHandle = $manager
    $null = Wait-Until 'complete transfer scheduled while viewing one file' { Named 'Reiniciar y trasladar' }
    Close-RetryLibrary
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'library reopened after moving the complete inventory' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    $null = Wait-Until 'original paused transfer after restart' { Named 'Atlas de costa' }
    Close-RetryLibrary
}
