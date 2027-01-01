# Exercise both namesakes using native controls, on a private, paused local transfer.
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
public static class MoveFileCaption {
    static bool Ink(Bitmap image, int x, int y, int sampleX) {
        var pixel = image.GetPixel(x, y);
        var fill = image.GetPixel(sampleX, y);
        return Math.Max(Math.Abs(pixel.G - fill.G), Math.Abs(pixel.R - fill.R)) >= 55;
    }
    public static int LastInk(Bitmap image, Rectangle row, int start, int end) {
        for (int y = row.Top + row.Height / 2; y > row.Top + 2; y--) {
            int count = 0;
            for (int x = start; x < end; x++)
                if (Ink(image, x, y, row.Left + 3) && ++count >= 2) return y;
        }
        throw new InvalidOperationException("Missing filename or size ink");
    }
    public static int[] SingleLineInk(Bitmap image, Rectangle row, int start, int end) {
        int top = int.MaxValue, bottom = -1;
        for (int y = row.Top+3; y < row.Bottom-3; y++) {
            int count = 0;
            for (int x = start; x < end; x++) {
                if (!Ink(image, x, y, row.Left+3) || ++count < 2) continue;
                top = Math.Min(top, y);
                bottom = y;
                break;
            }
        }
        return new int[] {top, bottom};
    }
    public static int CueDifference(Bitmap image, Rectangle a, Rectangle b) {
        // Only the second line contains the folder. Ignore icon, size, outline and
        // a device pixel of possible rounding between two neighbouring baselines.
        int score = int.MaxValue;
        int width = Math.Min(a.Width,b.Width) - 10;
        int height = Math.Min(a.Height,b.Height);
        for (int dy = -1; dy <= 1; dy++) {
            int mismatch = 0;
            for (int y = height / 2 + 2; y < height - 3; y++)
                for (int x = 27; x < width; x++)
                    if (Ink(image,a.Left+x,a.Top+y,a.Left+3) != Ink(image,b.Left+x,b.Top+y+dy,b.Left+3))
                        mismatch++;
            score = Math.Min(score,mismatch);
        }
        return score;
    }
}
'@

function Measure-MoveCues([string]$size) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing move inventory coordinates' }
    $rows = @(foreach ($file in $northFile,$southFile) {
        $b = (Named $file -Actionable).Current.BoundingRectangle
        [Drawing.Rectangle]::FromLTRB([int]$b.Left - $origin.X, [int]$b.Top - $origin.Y,
            [int]$b.Right - $origin.X, [int]$b.Bottom - $origin.Y)
    })
    Start-Sleep -Milliseconds 260
    $image = Get-WindowBitmap
    try {
        if ($rows[0].Height -lt 30 -or [Math]::Abs($rows[0].Height - $rows[1].Height) -gt 1) { throw "Clipped result rows in $size" }
        $diff = [MoveFileCaption]::CueDifference($image,$rows[0],$rows[1])
        if ($diff -lt 14) { throw "Duplicate filenames have indistinguishable painted folder captions at $size ($diff pixels)" }
        $metrics = @(foreach ($r in $rows) {
            $name = [MoveFileCaption]::LastInk($image,$r,$r.Left+28,$r.Left+51)
            $unit = [MoveFileCaption]::LastInk($image,$r,$r.Right-23,$r.Right-8)
            if ([Math]::Abs($name - $unit) -gt 1) { throw "Filename and size baselines differ at $size ($name / $unit)" }
            @{filename=$name; size=$unit}
        })
        @{view=$size; folderInkDifference=$diff; baselines=$metrics} | ConvertTo-Json -Compress |
            Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'inventory-location.jsonl')
        if ($Capture) {
            $area = [Drawing.Rectangle]::Union($rows[0],$rows[1])
            $detail = $image.Clone($area, $image.PixelFormat)
            try { $detail.Save((Join-Path $Work "inventory-location-$size-rows.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $detail.Dispose() }
        }
    } finally { $image.Dispose() }
}

function Move-FieldValue([string]$label) {
    $field = Named $label
    if ($field) {
        $v = $field.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
        if ($v -is [string]) { return $v }
    }
}

function Test-MoveOrigin([string]$query, [string]$count, [string]$focused) {
    $first = Named $northFile -Actionable
    $second = Named $southFile -Actionable
    if (-not $first -or -not $second -or $first.Current.IsOffscreen -or $second.Current.IsOffscreen) { return $false }
    if ($first.Current.BoundingRectangle.Bottom -gt $second.Current.BoundingRectangle.Top + 1) { return $false }
    if ($focused -and -not (Named $focused -Actionable).Current.HasKeyboardFocus) { return $false }
    (Move-FieldValue 'Buscar en los archivos') -ceq $query -and
        (Move-FieldValue 'Ordenar archivos') -ceq 'Mayor tamaño primero' -and (Named $count)
}

function Open-MoveFile([string]$name, [string]$size, [switch]$ByEnter, [switch]$ByMouse) {
    $row = Wait-Until "full path for the actionable file '$name'" { Named $name -Actionable }
    if ((Get-UiDescription $windowHandle $name -Focusable) -cne "Mostrar en su carpeta · $size") {
        throw "Missing action or incorrect size on '$name'"
    }
    if ($ByEnter) {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
        $row.SetFocus()
        $null = Wait-Until "keyboard focus on '$name'" { (Named $name -Actionable).Current.HasKeyboardFocus }
        [TrackerText]::Press($windowHandle, 13)
    } elseif ($ByMouse) {
        # Click the painted folder caption in the second line of the result.
        $rect = $row.Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing inventory origin for click' }
        $x = [int]($rect.Left - $origin.X + 55)
        $y = [int]($rect.Bottom - $origin.Y - 10)
        $point = [IntPtr](($y -shl 16) -bor $x)
        [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point.ToInt64() + 1))
        foreach ($message in 0x200,0x201,0x202) {
            $flags = if ($message -eq 0x201) { 1 } else { 0 }
            if (-not [SmokeWindow]::PostMessage($windowHandle, $message, [IntPtr]$flags, $point)) { throw 'Windows did not receive the file click' }
        }
    } else {
        Invoke-Button $name
    }
}

function Test-MoveParent([string]$folder, [string]$otherFile, [string]$hidden, [string]$total, [string]$back) {
    $file = Named 'Costa.txt'
    if (-not $file -or $file.Current.IsOffscreen -or -not $file.Current.HasKeyboardFocus) { return $false }
    ((Named $folder) -or (Named ($folder.Replace('\','/')))) -and (Named $otherFile) -and -not (Named $hidden) -and (Named $total) -and
        (Named $back -Actionable) -and (Move-FieldValue 'Buscar en los archivos') -ceq ''
}

function Save-LocationView([string]$id, [switch]$Attached) {
    if (-not $Capture) { return }
    Start-Sleep -Milliseconds 240
    if ($Attached) {
        Save-Review
        Copy-Item -LiteralPath (Join-Path $Work 'review.png') -Destination (Join-Path $Work "inventory-location-$id.png")
    } else {
        $image = Get-WindowBitmap -IncludeCaption
        try { $image.Save((Join-Path $Work "inventory-location-$id.png"), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
}

function Check-PreferredMoveWindow([IntPtr]$manager, [string]$lastFile, [string]$count, [string]$size) {
    $script:windowHandle = Detach-MoveReview
    $null = Wait-Until "first row, count and footer at the initial size for $size" {
        (Named $northFile -Actionable) -and (Named $count) -and (Named 'Programar traslado' -Actionable)
    }
    Start-Sleep -Milliseconds 250
    $frame = Move-ReviewRect
    $height = $frame.Bottom - $frame.Top
    $first = (Named $northFile -Actionable).Current.BoundingRectangle
    $last = Named $lastFile -Actionable
    $lastHeight = 0
    $gap = $null
    if ($last -and -not $last.Current.IsOffscreen) {
        $b = $last.Current.BoundingRectangle
        $lastHeight = $b.Height
        $gap = (Named 'Programar traslado' -Actionable).Current.BoundingRectangle.Top - $b.Bottom
    }
    if ($lastHeight -lt 32 -or [Math]::Abs($first.Height - $lastHeight) -gt 1 -or $gap -lt 0) {
        "The last $size row is clipped: first=$($first.Height), last=$lastHeight, footer gap=$gap, window=$height" |
            Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'inventory-layout-problems.txt')
    } elseif ($gap -gt $first.Height) {
        "The $size inventory leaves room for another full row between the last file and the footer ($gap px)" |
            Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'inventory-layout-problems.txt')
    }
    @{view=$size; windowHeight=$height; firstFileHeight=$first.Height; lastFileHeight=$lastHeight; lastRowToFooter=$gap} | ConvertTo-Json -Compress |
        Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'inventory-location.jsonl')
    Save-LocationView "preferred-$size"
    Invoke-Button 'Acoplar diálogo a la biblioteca'
    $script:windowHandle = $manager
    $null = Wait-Until "reattached inventory with $size" { (Named $count) -and (Named 'Separar diálogo en una ventana') }
    return $height
}

function Check-MinimumMoveLocation([string]$rowName = 'Costa.txt', [switch]$InResults, [switch]$Repeat) {
    # The configured minimum is a client size. MoveWindow takes the complete
    # frame and can force the HWND smaller than Windows permits by dragging.
    if ($Repeat) {
        # Activate the isolated child window while leaving the file focus
        # untouched. Windows can otherwise paint it as a background window.
        [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 100
    }
    $before = (Named $rowName).Current
    $expectedHeight = $before.BoundingRectangle.Height
    $focusedBefore = $before.HasKeyboardFocus
    $backName = if ($InResults) { 'Subir un nivel' } else { 'Volver a los resultados' }
    $view = if ($InResults) { '360-minimum-results' } else { '360-minimum' }
    if ($Repeat) { $view += '-repeat' }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 64, 42, $minimum.X, $minimum.Y, $true)) {
        throw 'Could not resize the detached inventory to its native minimum'
    }
    $null = Wait-Until 'Windows applies the reported minimum frame' {
        $frame = Move-ReviewRect
        ($frame.Right - $frame.Left) -eq $minimum.X -and ($frame.Bottom - $frame.Top) -eq $minimum.Y
    }
    Start-Sleep -Milliseconds 280
    $client = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing minimum frame coordinates' }
    $buttons = @($backName,'Cancelar','Programar traslado') | ForEach-Object { Named $_ -Actionable }
    $b,$c,$m = @($buttons | ForEach-Object { $_.Current.BoundingRectangle })
    do {
        $file = Named $rowName
        $f = $file.Current.BoundingRectangle
        $ready = $file -and -not $file.Current.IsOffscreen -and $file.Current.HasKeyboardFocus -and
            $f.Height -ge [Math]::Max(30, $expectedHeight - 1) -and $f.Top -ge $b.Bottom -and $f.Bottom -le $c.Top
        if ($ready -or $clock.ElapsedMilliseconds -ge 2000) { break }
        Start-Sleep -Milliseconds 100
    } while ($true)
    $checkedMs = $clock.ElapsedMilliseconds
    Save-LocationView $view
    if (-not $ready -or $buttons.Count -ne 3 -or -not $buttons[2].Current.IsEnabled -or
        $b.Top -lt $origin.Y -or $c.Right -ge $m.Left -or [Math]::Abs($c.Top - $m.Top) -gt 1 -or
        $m.Bottom -gt $origin.Y + $client.Bottom -or $m.Height -lt 30) {
        $focusNow = @(Controls | Where-Object { $_.Current.HasKeyboardFocus } | ForEach-Object { Label $_ }) -join ' / '
        $rowsNow = @(foreach ($path in $northFile,$southFile) {
            $node = Named $path
            if ($node) { "$($node.Current.BoundingRectangle), offscreen=$($node.Current.IsOffscreen)" }
            else { 'missing' }
        })
        "$view after $checkedMs ms, minimum frame ($($minimum.X)x$($minimum.Y)), client ($($client.Right)x$($client.Bottom)): expected a full $expectedHeight px file row and footer; got $($f.Height) px, Schedule height=$($m.Height); focus before=$focusedBefore, now='$focusNow'; North/South=$($rowsNow -join ' / ')" |
            Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'inventory-layout-problems.txt')
        return
    }
    $r = [Drawing.Rectangle]::FromLTRB([int]$f.Left-$origin.X, [int]$f.Top-$origin.Y, [int]$f.Right-$origin.X, [int]$f.Bottom-$origin.Y)
    $search = (Named 'Buscar en los archivos').Current.BoundingRectangle
    $order = (Named 'Ordenar archivos').Current.BoundingRectangle
    if ([Math]::Abs($search.Top - $order.Top) -gt 1 -or [Math]::Abs($search.Bottom - $order.Bottom) -gt 1 -or $search.Right -gt $order.Left) {
        throw "The compact inventory search and sort controls are not aligned side by side: $search, $order"
    }
    Start-Sleep -Milliseconds 260
    $image = Get-WindowBitmap
    try {
        # Compare the bottoms of the opening glyphs (Bus/co and Ma) independently
        # of the magnifier, descenders in the rest of the choice and the arrow.
        $edit = [Drawing.Rectangle]::FromLTRB([int]$search.Left-$origin.X,[int]$search.Top-$origin.Y,[int]$search.Right-$origin.X,[int]$search.Bottom-$origin.Y)
        $choice = [Drawing.Rectangle]::FromLTRB([int]$order.Left-$origin.X,[int]$order.Top-$origin.Y,[int]$order.Right-$origin.X,[int]$order.Bottom-$origin.Y)
        $searchInk = [MoveFileCaption]::SingleLineInk($image,$edit,$edit.Left+32,$edit.Left+50)
        $sortInk = [MoveFileCaption]::SingleLineInk($image,$choice,$choice.Left+10,$choice.Left+26)
        $arrow = [Drawing.Rectangle]::FromLTRB($choice.Right-25,$choice.Top+3,$choice.Right-6,$choice.Bottom-3)
        $centre = $choice.Top + $choice.Height / 2
        $arrowCentre = [StorageWindow]::ArrowCentre($image,$arrow,$image.GetPixel($choice.Right-5,[int]$centre))
        if ($searchInk[1] -lt 0 -or $sortInk[1] -lt 0 -or [Math]::Abs($searchInk[1]-$sortInk[1]) -gt 1 -or
            [Math]::Abs($centre-$arrowCentre) -gt 1) {
            throw "Compact field ink is misaligned: search=$searchInk, sort=$sortInk, arrow=$arrowCentre in field centred on $centre"
        }
        $title = $r
        if ($InResults) {
            $title = [Drawing.Rectangle]::new($r.Left,$r.Top,$r.Width,[Math]::Ceiling($r.Height / 2) + 2)
            $caption = [Drawing.Rectangle]::FromLTRB($r.Left,$r.Top+$title.Height-3,$r.Right,$r.Bottom)
            $folderInk = [MoveFileCaption]::SingleLineInk($image,$caption,$r.Left+28,$r.Right-8)
            if ($folderInk[1] -lt 0 -or $folderInk[1] - $folderInk[0] -lt 6) {
                throw 'The folder caption of the focused result is clipped at the native minimum'
            }
        }
        $filenameInk = [MoveFileCaption]::SingleLineInk($image,$title,$r.Left+28,$r.Left+55)
        $sizeInk = [MoveFileCaption]::SingleLineInk($image,$title,$r.Right-21,$r.Right-7)
    } finally { $image.Dispose() }
    $description = if ($InResults) { 'Mostrar en su carpeta · 64,0 KiB' } else { '64,0 KiB' }
    if ($filenameInk[1] -lt 0 -or $sizeInk[1] -lt 0 -or $filenameInk[1]-$filenameInk[0] -lt 7 -or
        $sizeInk[1]-$sizeInk[0] -lt 7 -or [Math]::Abs($filenameInk[1]-$sizeInk[1]) -gt 1 -or
        (Get-UiDescription $windowHandle $rowName -Focusable) -cne $description) {
        throw "The focused filename or its size was clipped at the native minimum: $filenameInk / $sizeInk"
    }
    @{view=$view; frameWidth=$minimum.X; frameHeight=$minimum.Y; clientWidth=$client.Right; clientHeight=$client.Bottom;
        rowHeight=$f.Height; filenameInk=$filenameInk; sizeInk=$sizeInk; searchBaseline=$searchInk[1]; sortBaseline=$sortInk[1];
        arrowCentre=$arrowCentre; fieldCentre=$centre; observedAfterMs=$checkedMs} |
        ConvertTo-Json -Compress | Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'inventory-location.jsonl')
}

function Test-MoveFileLocation {
    $northFile = Join-Path $case.north_path 'Costa.txt'
    $southFile = Join-Path $case.south_path 'Costa.txt'
    $total = '8 archivos en disco · 292,5 KiB'
    Phase 'Open the complete flat inventory with the two namesakes in size order'
    $manager = $windowHandle
    Invoke-Button 'Archivos'
    Invoke-Button 'Ubicación'
    Invoke-Button 'Mover…'
    Choose-Destination $case.root
    Wait-Review $case.root $true
    Invoke-Button 'Ver archivos'
    Set-FileView 'Ordenar archivos' 'Mayor tamaño primero' 'Ordenar archivos'
    $null = Wait-Until 'both same-named files are separate full-path buttons in size order' { Test-MoveOrigin '' $total }
    $fullHeight = Check-PreferredMoveWindow $manager 'Borradores\Apuntes.txt' $total 'eight-files'
    Open-MoveFile $southFile '64,0 KiB' -ByEnter
    $null = Wait-Until 'opening the second namesake focuses the southern file and shows its own sibling' {
        Test-MoveParent $case.south_path 'Canal sur.txt' 'Canal norte.txt' '2 archivos en disco · 66,0 KiB' 'Volver a los archivos'
    }
    Save-LocationView 'attached-south' -Attached
    Set-FileView 'Ordenar archivos' 'Por ruta' 'Ordenar archivos'
    Press-ReviewEscape { Test-MoveOrigin '' $total $southFile }

    Phase 'Open the northern namesake from the global search and return with its button'
    Enter-SearchText 'Buscar en los archivos' 'costa.txt'
    $globalCount = '2 de 8 archivos · 192,0 KiB'
    $null = Wait-Until 'only the two matching file paths across the entire inventory' { Test-MoveOrigin 'costa.txt' $globalCount }
    Save-LocationView 'attached-results' -Attached
    $filteredHeight = Check-PreferredMoveWindow $manager $southFile $globalCount 'two-matches'
    if ($fullHeight - $filteredHeight -lt 120) {
        "Removing six rows did not shorten the initial detached inventory sufficiently: $fullHeight -> $filteredHeight" |
            Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'inventory-layout-problems.txt')
    }
    Open-MoveFile $northFile '128,0 KiB'
    $null = Wait-Until 'the other namesake opens a different parent and file count' {
        Test-MoveParent $case.north_path 'Canal norte.txt' 'Canal sur.txt' '2 archivos en disco · 129,0 KiB' 'Volver a los resultados'
    }
    $script:windowHandle = Detach-MoveReview
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 42, 490, 365, $true)
    $null = Wait-Until 'detaching an already open location keeps focus on the same northern file' {
        Test-MoveParent $case.north_path 'Canal norte.txt' 'Canal sur.txt' '2 archivos en disco · 129,0 KiB' 'Volver a los resultados'
    }
    Save-LocationView '490-just-detached'
    Invoke-Button 'Volver a los resultados'
    $null = Wait-Until 'the northern row, global search, size order and global count return together' {
        Test-MoveOrigin 'costa.txt' $globalCount $northFile
    }
    Save-LocationView '490-global-restored'
    Invoke-Button 'Borrar búsqueda'
    Invoke-Button 'Volver al resumen'
    Invoke-Button 'Ver carpetas'
    Invoke-Button 'Cartas'

    Phase 'Read disambiguating folders at 490 and 360 pixels in the detached scoped results'
    Set-FileView 'Ordenar archivos' 'Mayor tamaño primero' 'Ordenar archivos'
    Enter-SearchText 'Buscar en los archivos' 'costa.txt'
    $scopedCount = '2 de 5 archivos · 192,0 KiB'
    $null = Wait-Until 'results stay inside Cartas after detaching' { Test-MoveOrigin 'costa.txt' $scopedCount }
    Measure-MoveCues '490'
    Save-LocationView '490-results'
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 42, 360, 365, $true)
    $null = Wait-Until 'both results are reachable beside the compact sort and count' {
        (Test-MoveOrigin 'costa.txt' $scopedCount) -and (Named 'Programar traslado').Current.IsEnabled
    }
    Measure-MoveCues '360'
    Save-LocationView '360-results'
    Open-MoveFile $southFile '64,0 KiB' -ByMouse
    $null = Wait-Until 'the compact southern location identifies the correct common final folder' {
        Test-MoveParent $case.south_path 'Canal sur.txt' 'Canal norte.txt' '2 archivos en disco · 66,0 KiB' 'Volver a los resultados'
    }
    Save-LocationView '360-south'
    Check-MinimumMoveLocation
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 42, 360, 365, $true)
    Press-ReviewEscape { Test-MoveOrigin 'costa.txt' $scopedCount $southFile }
    Check-MinimumMoveLocation $southFile -InResults
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 42, 360, 365, $true)
    $null = Wait-Until 'expanding the results leaves both namesakes visible and focus on the southern row' {
        Test-MoveOrigin 'costa.txt' $scopedCount $southFile
    }
    Check-MinimumMoveLocation $southFile -InResults -Repeat
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 42, 490, 365, $true)
    Open-MoveFile $northFile '128,0 KiB' -ByEnter
    $null = Wait-Until 'the compact northern location contains its own sibling' {
        Test-MoveParent $case.north_path 'Canal norte.txt' 'Canal sur.txt' '2 archivos en disco · 129,0 KiB' 'Volver a los resultados'
    }
    Save-LocationView '490-north'
    Enter-SearchText 'Buscar en los archivos' 'canal'
    $null = Wait-Until 'a new query inside Mapas shows just the northern sibling' {
        (Named (Join-Path $case.north_path 'Canal norte.txt') -Actionable) -and (Named '1 de 2 archivos · 1,0 KiB')
    }
    Invoke-Modified 18 {
        $bits = 0x01000001 -bor ([SmokeWindow]::MapVirtualKey(0x25, 0) -shl 16)
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]0x25, [IntPtr]$bits)
        try {
            $null = Wait-Until 'Alt+Left replaces the inner query with the scoped results, sort and original focused file' {
                Test-MoveOrigin 'costa.txt' $scopedCount $northFile
            }
        } finally {
            [void][SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]0x25, [IntPtr]($bits -bor 0xc0000000))
        }
    }
    Invoke-Button 'Programar traslado'
    Finish-InventoryMove $manager
}
