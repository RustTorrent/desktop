# UI worker for the native Windows storage recovery smoke test.
param([string]$Application, [string]$Work, [switch]$FromInspector, [switch]$RetryInPlace, [switch]$Capture,
      [switch]$CaptureIssue, [switch]$CaptureFiles, [switch]$CaptureNotices, [switch]$BrowseFolders, [switch]$FileLocation,
      [switch]$KeyboardInventory)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class StorageWindow {
    [DllImport("kernel32.dll", SetLastError=true)] public static extern bool GetExitCodeProcess(IntPtr process, out uint code);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);

    private static bool HasInk(Color pixel, Color background) {
        return Math.Max(Math.Abs(pixel.R - background.R),
            Math.Max(Math.Abs(pixel.G - background.G), Math.Abs(pixel.B - background.B))) >= 48;
    }

    public static uint RowFingerprint(Bitmap frame, Rectangle row) {
        uint hash = 2166136261u;
        var data = frame.LockBits(row, System.Drawing.Imaging.ImageLockMode.ReadOnly,
            System.Drawing.Imaging.PixelFormat.Format32bppArgb);
        try {
            // Read scanlines in bulk; GetPixel would enter GDI+ once for each pixel
            // while waiting for two identical frames, even on an idle window.
            var bytes = new byte[checked(row.Width * 4)];
            for (int y = 0; y < row.Height; y++) {
                Marshal.Copy(IntPtr.Add(data.Scan0, y * data.Stride), bytes, 0, bytes.Length);
                foreach (byte value in bytes) hash = unchecked((hash ^ value) * 16777619u);
            }
        } finally { frame.UnlockBits(data); }
        return hash;
    }

    // In the compact Spanish row the first line ends in "disco". A stranded
    // middle dot would be the last isolated mark and sit well above the baseline.
    public static int FinalMarkBottom(Bitmap frame, Rectangle text, Color background) {
        int bottom = -1;
        for (int x = text.Right - 1; x >= text.Left; x--) {
            bool empty = true;
            for (int y = text.Top; y < text.Bottom; y++) {
                if (!HasInk(frame.GetPixel(x, y), background)) continue;
                empty = false;
                bottom = Math.Max(bottom, y);
            }
            if (empty && bottom >= 0) break;
        }
        return bottom;
    }

    public static Rectangle InkBounds(Bitmap frame, Rectangle area, Color background) {
        int left = area.Right, right = area.Left, top = area.Bottom, bottom = area.Top;
        for (int y = area.Top; y < area.Bottom; y++) {
            for (int x = area.Left; x < area.Right; x++) {
                if (!HasInk(frame.GetPixel(x, y), background)) continue;
                left = Math.Min(left, x);
                right = Math.Max(right, x + 1);
                top = Math.Min(top, y);
                bottom = y + 1;
            }
        }
        if (top >= bottom) throw new InvalidOperationException("No painted content in " + area);
        return Rectangle.FromLTRB(left, top, right, bottom);
    }

    public static double ArrowCentre(Bitmap frame, Rectangle area, Color background) {
        Rectangle ink = InkBounds(frame, area, background);
        return (ink.Top + ink.Bottom) / 2.0;
    }
}
'@
$profileDir = Join-Path $Work 'profile'
$app = $null
$windowHandle = [IntPtr]::Zero
$picker = [IntPtr]::Zero
$case = Get-Content -LiteralPath (Join-Path $Work 'review.json') -Raw -Encoding UTF8 | ConvertFrom-Json
function Phase([string]$label) { [IO.File]::WriteAllText((Join-Path $Work 'phase.txt'), $label) }

function Close-RetryLibrary {
    if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'The in-place recovery session did not close normally'
    }
}

function Open-TransferHistory([string]$filter) {
    if (Named 'Cerrar detalle') { Invoke-Button 'Cerrar detalle' }
    Invoke-Button $filter
    $null = Wait-Until 'the chosen library filter hides the transfer' { -not (Named 'Atlas de costa') }
    Invoke-Button 'Notificaciones'
}

function Check-LockNotice {
    Open-TransferHistory 'Completadas'
    Invoke-Button 'Todos'
    $cause = 'Otro proceso está usando un archivo de la descarga.'
    $null = Wait-Until 'one unresolved lock in the complete history' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        @($labels -ceq $cause).Count -eq 1 -and 'Resuelto' -notin $labels
    }
    Invoke-Button 'Pendientes'
    $null = Wait-Until 'the pending lock identifies the transfer' { (Named $cause) -and (Named 'Atlas de costa') }
    $clear = Named 'Borrar avisos anteriores'
    if (-not $clear -or $clear.Current.IsEnabled) { throw 'The only unresolved write error could be cleared' }
    $header = $clear.Current.BoundingRectangle
    $filter = (Named 'Todos').Current.BoundingRectangle
    $transfer = (Named 'Atlas de costa').Current.BoundingRectangle
    if ((Get-UiDescription $windowHandle 'Atlas de costa') -ne 'Ver transferencia' -or
            $transfer.Width -lt ($header.Right - $filter.Left) * 0.75 -or $transfer.Height + 1 -lt $filter.Height) {
        throw 'The transfer action must describe its destination and provide a full-size hit target'
    }
    $noticeImage = Join-Path $Work 'pending-notice.png'
    if ($CaptureNotices -and -not [IO.File]::Exists($noticeImage)) {
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Cannot locate the notification center' }
        $image = Get-WindowBitmap
        try {
            $rect = [Drawing.Rectangle]::FromLTRB(
                [Math]::Max(0, [int]$filter.Left - $origin.X - 10), [Math]::Max(0, [int]$header.Top - $origin.Y - 10),
                [Math]::Min($image.Width, [int]$header.Right - $origin.X + 10), [Math]::Min($image.Height, [int]$transfer.Bottom - $origin.Y + 10))
            $crop = $image.Clone($rect, $image.PixelFormat)
            try { $crop.Save($noticeImage, [Drawing.Imaging.ImageFormat]::Png) } finally { $crop.Dispose() }
        } finally { $image.Dispose() }
    }
    Invoke-Button 'Atlas de costa'
    $null = Wait-Until 'the notice reveals the transfer outside the previous library filter' {
        (Named 'Cerrar detalle') -and -not (Named 'Pendientes')
    }
}

function Choose-Destination([string]$expected) {
    Phase "Choose $([IO.Path]::GetFileName($expected)) in the native picker"
    $script:picker = Wait-Until 'native folder picker' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'Mover descarga a otra carpeta')
        if ($handle -ne [IntPtr]::Zero) { return $handle }
    } 25
    $leaf = [IO.Path]::GetFileName($expected)
    $null = Wait-Until "select $leaf in the native folder list" {
        $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
        $condition = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::AutomationIdProperty, 'listview')
        $list = $dialog.FindFirst($descendants, $condition)
        if (-not $list) { return $false }
        $condition = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::NameProperty, $leaf)
        $item = $list.FindFirst($descendants, $condition)
        if (-not $item) { return $false }
        $item.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
        return $true
    }
    $null = Wait-Until "native shell acknowledges $leaf before accepting" {
        $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
        $condition = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::AutomationIdProperty, '1152')
        $entry = $dialog.FindFirst($descendants, $condition)
        $entry -and (Label $entry) -in @($leaf, $expected)
    }
    if (-not [SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]1, [IntPtr]::Zero)) { throw 'Folder approval failed' }
    # Some Windows shell versions enter the selected directory on the first
    # activation. Accept the current directory only after checking its address.
    $null = Wait-Until 'folder chooser entered the selected destination' {
        if ([SmokeWindow]::FindTitle($app.Id, 'Mover descarga a otra carpeta') -eq [IntPtr]::Zero) { return $true }
        $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
        $controls = $dialog.FindAll($descendants, $all)
        $inside = $false
        foreach ($control in $controls) {
            if ($control.Current.AutomationId -eq '1001' -and ([string](Label $control)).EndsWith($expected, [StringComparison]::OrdinalIgnoreCase)) { $inside = $true }
        }
        if (-not $inside) { return $false }
        # The split OK button can lose its UIA InvokePattern after navigation.
        # Send its standard IDOK command to this exact private native dialog.
        if (-not [SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]1, [IntPtr]::Zero)) { throw 'Folder approval failed' }
        return $false
    }
}

function Wait-Review([string]$root, [bool]$available) {
    Phase "Review destination $([IO.Path]::GetFileName($root))"
    $target = Join-Path $root $case.hash
    $null = Wait-Until 'move review of the actual source and final transfer folder' {
        $action = Named 'Programar traslado'
        $action -and $action.Current.IsEnabled -eq $available -and
            (Get-UiDescription $windowHandle 'Carpeta actual') -eq $case.old -and
            (Get-UiDescription $windowHandle 'Destino del traslado') -eq $target
    } 25
    if ($available) {
        $physical = [IO.File]::ReadAllText((Join-Path $Work 'physical.txt'))
        $null = Wait-Until 'move method, actual files on disk and available destination space' {
            if (-not (Named 'Mover en la misma unidad') -or -not (Named $physical)) { return $false }
            foreach ($node in (Controls)) {
                if ((Label $node) -match '^[\d,.]+ (B|KiB|MiB|GiB|TiB) libres en el destino$') { return $true }
            }
            return $false
        }
    } else {
        $null = Wait-Until 'occupied target explains why scheduling is blocked' {
            (Named 'Ya existe una carpeta con esta descarga en el destino.') -and (Named 'Cambiar destino…')
        }
    }
}

function Save-Review($title = 'Trasladar descarga', $commit = 'Programar traslado') {
    $bounds = (Named $title).Current.BoundingRectangle
    $schedule = Named $commit
    foreach ($node in @((Named 'Cerrar diálogo'), $schedule, (Named 'Cancelar'))) {
        $bounds.Union($node.Current.BoundingRectangle)
    }
    $margin = [Math]::Round($schedule.Current.BoundingRectangle.Height / 2)
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Window closed during capture' }
    $rect = [Drawing.Rectangle]::FromLTRB(
        [int]$bounds.Left - $origin.X - $margin, [int]$bounds.Top - $origin.Y - $margin,
        [int]$bounds.Right - $origin.X + $margin, [int]$bounds.Bottom - $origin.Y + $margin)
    $image = Get-WindowBitmap
    try {
        $cut = $image.Clone($rect, $image.PixelFormat)
        try { $cut.Save((Join-Path $Work 'review.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $cut.Dispose() }
    } finally { $image.Dispose() }
}

function Move-ReviewRect {
    $rect = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$rect)) { throw 'Detached review window closed' }
    return $rect
}

function Press-ReviewEscape([scriptblock]$confirmed) {
    $down = 1 -bor ([SmokeWindow]::MapVirtualKey(27, 0) -shl 16)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]27, [IntPtr]$down)) { throw 'Escape key down failed' }
    try { $null = Wait-Until 'Escape updates the detached file review' $confirmed }
    finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]27, [IntPtr]($down -bor 0xc0000000)) }
}

function Get-StableMoveRow([string]$summaryText, [switch]$WithMenu, [string]$fieldName = 'Ordenar archivos') {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $unchanged = [Diagnostics.Stopwatch]::StartNew()
    $previous = $null
    while ($clock.Elapsed.TotalSeconds -lt 10) {
        $summary = (Named $summaryText).Current.BoundingRectangle
        $selector = (Named $fieldName).Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Could not locate the move review' }
        $region = [Drawing.Rectangle]::FromLTRB([int]$summary.Left - $origin.X - 2, [int][Math]::Min($summary.Top, $selector.Top) - $origin.Y,
            [int]$selector.Right - $origin.X, [int][Math]::Max($summary.Bottom, $selector.Bottom) - $origin.Y)
        if ($WithMenu) {
            foreach ($name in @('Por ruta', 'Mayor tamaño primero', 'Menor tamaño primero')) {
                $option = (Named $name -Actionable).Current.BoundingRectangle
                $row = [Drawing.Rectangle]::FromLTRB([int]$option.Left - $origin.X, [int]$option.Top - $origin.Y,
                    [int]$option.Right - $origin.X, [int]$option.Bottom - $origin.Y)
                $region = [Drawing.Rectangle]::Union($region, $row)
            }
        }
        $frame = Get-WindowBitmap
        try {
            $screen = [Drawing.Rectangle]::new(0, 0, $frame.Width, $frame.Height)
            if ($region.Width -gt 0 -and $region.Height -gt 0 -and $screen.Contains($region)) {
                # UIA can expose the final controls before the opening animation has painted them.
                $identity = "$summary/$selector/$region/$([StorageWindow]::RowFingerprint($frame, $region))"
                if ($identity -ne $previous) {
                    $previous = $identity
                    $unchanged.Restart()
                } elseif ($unchanged.ElapsedMilliseconds -ge 250) {
                    return @{summary=$summary; selector=$selector; origin=$origin; frame=$frame.Clone()}
                }
            } else { $previous = $null }
        } finally { $frame.Dispose() }
        Start-Sleep -Milliseconds 80
    }
    if ($Capture -or $CaptureFiles) {
        $frame = Get-WindowBitmap -IncludeCaption
        try { $frame.Save((Join-Path $Work 'inventory-unsettled.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $frame.Dispose() }
    }
    throw "The painted move inventory row did not settle (caption: $summary, selector: $selector, client: $screen, sample: $region, last: $previous)"
}

function Get-MoveSortArrowBounds($frame, $selector, $origin, [double]$scale) {
    $right = $selector.Right - $origin.X
    $mid = ($selector.Top + $selector.Bottom) / 2 - $origin.Y
    $arrow = [Drawing.Rectangle]::FromLTRB([int]($right - 25 * $scale), [int]($selector.Top - $origin.Y + 3 * $scale),
        [int]($right - 6 * $scale), [int]($selector.Bottom - $origin.Y - 3 * $scale))
    $fill = $frame.GetPixel([int]($right - 5 * $scale), [int]$mid)
    [StorageWindow]::InkBounds($frame, $arrow, $fill)
}

function Confirm-MoveTextBaseline([string]$summaryText, [double]$wrappedLineHeight = 0, [string]$captureName, [switch]$PassThru, [switch]$SaveWindow) {
    if (-not $summaryText) { $summaryText = [IO.File]::ReadAllText((Join-Path $Work 'physical.txt')) }
    $sample = Get-StableMoveRow $summaryText
    $summary, $selector, $origin = $sample.summary, $sample.selector, $sample.origin
    $searchHeight = (Named 'Buscar en los archivos').Current.BoundingRectangle.Height
    $scale = $searchHeight / 32
    $frame = $sample.frame
    try {
        if ($Capture -and $captureName) {
            if ($SaveWindow) {
                $frame.Save((Join-Path $Work "inventory-$captureName.png"), [Drawing.Imaging.ImageFormat]::Png)
            }
            # Use the very frame measured below so a scaled image viewer and the AccessKit coordinates describe the same row.
            $region = [Drawing.Rectangle]::FromLTRB([int]$summary.Left - $origin.X - 8,
                [int][Math]::Min($summary.Top, $selector.Top) - $origin.Y - 6,
                [int]$selector.Right - $origin.X + 8, [int][Math]::Max($summary.Bottom, $selector.Bottom) - $origin.Y + 6)
            $region = [Drawing.Rectangle]::Intersect($region, [Drawing.Rectangle]::new(0, 0, $frame.Width, $frame.Height))
            $crop = $frame.Clone($region, $frame.PixelFormat)
            try { $crop.Save((Join-Path $Work "inventory-$captureName-row.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $crop.Dispose() }
        }
        if ($wrappedLineHeight -gt 0 -and $summary.Height -lt 1.5 * $wrappedLineHeight) {
            throw "The compact move count should occupy two lines: $summary"
        }
        # A shallow selector can align its letters and arrow while its surface
        # still sits high. Compare its bounds to the search field and the first
        # caption line, including when the file size wraps below that line.
        $lineHeight = if ($wrappedLineHeight -gt 0) { $wrappedLineHeight } else { $summary.Height }
        $lineCentre = $summary.Top + $lineHeight / 2 - $origin.Y
        $mid = ($selector.Top + $selector.Bottom) / 2 - $origin.Y
        if ([Math]::Abs($selector.Height - $searchHeight) -gt 1) {
            throw "The sort field is $($selector.Height) px high and the search field is $searchHeight px"
        }
        # Sample the flat fill in the leading inset, clear of text, rounded corners and the focus ring.
        # AccessKit reports the target even when only part of it has been painted.
        $fillX = [int][Math]::Round($selector.Left - $origin.X + 6 * $scale)
        $surfaceTop = [int][Math]::Floor($mid)
        $surfaceBottom = $surfaceTop + 1
        $fill = $frame.GetPixel($fillX, $surfaceTop).ToArgb()
        while ($surfaceTop -gt 0 -and $frame.GetPixel($fillX, $surfaceTop - 1).ToArgb() -eq $fill) { $surfaceTop-- }
        while ($surfaceBottom -lt $frame.Height -and $frame.GetPixel($fillX, $surfaceBottom).ToArgb() -eq $fill) { $surfaceBottom++ }
        $targetTop = $selector.Top - $origin.Y
        $targetBottom = $selector.Bottom - $origin.Y
        if ([Math]::Abs($surfaceTop - $targetTop) -gt 1 -or [Math]::Abs($surfaceBottom - $targetBottom) -gt 1) {
            throw "Sort field fill spans y=$surfaceTop..$surfaceBottom, but its click target spans y=$targetTop..$targetBottom"
        }
        $surfaceCentre = ($surfaceTop + $surfaceBottom) / 2
        $ink = [Collections.Generic.List[Drawing.Rectangle]]::new()
        $baseline = foreach ($bounds in @($summary, $selector)) {
            $left = [int][Math]::Floor($bounds.Left - $origin.X)
            $right = [int][Math]::Ceiling($bounds.Right - $origin.X)
            $top = [int][Math]::Floor($bounds.Top - $origin.Y)
            $bottom = [int][Math]::Ceiling($bounds.Bottom - $origin.Y)
            if ($bounds -eq $summary -and $wrappedLineHeight -gt 0) {
                $bottom = $top + [int][Math]::Ceiling($wrappedLineHeight)
            }
            $sampleX = $left - 2
            if ($bounds -eq $selector) {
                $left += [int](5 * $scale)
                $sampleX = $left
                $right -= [int](25 * $scale)
                $top += 2
                $bottom -= 2
            }
            $background = $frame.GetPixel($sampleX, [int](($top + $bottom) / 2))
            $text = [Drawing.Rectangle]::FromLTRB($left, $top, $right, $bottom)
            $ink.Add([StorageWindow]::InkBounds($frame, $text, $background))
            $base = Get-TextBaseline $frame $text $background
            if ($bounds -eq $summary -and $wrappedLineHeight -gt 0) {
                $lastMark = [StorageWindow]::FinalMarkBottom($frame, $text, $background)
                if ($lastMark -lt $base - [Math]::Max(1, [Math]::Round($scale))) {
                    throw "A separator ends the wrapped count at y=$lastMark, above its text baseline y=$base"
                }
            }
            $base
        }
        if ([Math]::Abs($baseline[0] - $baseline[1]) -gt [Math]::Max(1, [Math]::Round($scale))) {
            throw "Move summary text is at y=$($baseline[0]), sort value at y=$($baseline[1])"
        }
        $arrow = Get-MoveSortArrowBounds $frame $selector $origin $scale
        $centre = ($arrow.Top + $arrow.Bottom) / 2
        if ([Math]::Abs($centre - $surfaceCentre) -gt [Math]::Max(1, $scale)) {
            throw "Move sort arrow is at y=$centre inside a selector painted at y=$surfaceCentre"
        }
        $countCentre = ($ink[0].Top + $ink[0].Bottom) / 2
        $sortCentre = ($ink[1].Top + $ink[1].Bottom) / 2
        $upper = $ink[1].Top - $surfaceTop
        $lower = $surfaceBottom - $ink[1].Bottom
        $leading = $ink[1].Left - ($selector.Left-$origin.X)
        $trailing = $selector.Right-$origin.X - $arrow.Right
        if ($Capture -or $CaptureFiles -or $PassThru) {
            $metrics = [ordered]@{ text = $summaryText; scale = $scale; wrapped = ($wrappedLineHeight -gt 0); countBaseline = $baseline[0]
                sortBaseline = $baseline[1]; arrowCentre = $centre; controlCentre = $mid; sample = $captureName
                fieldLeft = $selector.Left - $origin.X; fieldRight = $selector.Right - $origin.X
                surfaceTop = $surfaceTop; surfaceBottom = $surfaceBottom
                fieldHeight = $selector.Height; searchHeight = $searchHeight; firstLineCentre = $lineCentre
                countInkCentre=$countCentre; sortInkCentre=$sortCentre; topInkInset=$upper; bottomInkInset=$lower
                leadingInkInset=$leading; trailingArrowInset=$trailing; clientWidth=$frame.Width; clientHeight=$frame.Height }
            if ($Capture -or $CaptureFiles) {
                $metrics | ConvertTo-Json -Compress | Add-Content -LiteralPath (Join-Path $Work 'inventory-alignment.jsonl') -Encoding UTF8
            }
        }
        # A line box contains unpainted space above the font. Measure the visible
        # letters inside the surface, including only the first line if the size wraps.
        $tolerance = [Math]::Max(1., $scale)
        if ([Math]::Abs($countCentre-$surfaceCentre) -gt $tolerance -or [Math]::Abs($sortCentre-$surfaceCentre) -gt $tolerance -or
                [Math]::Abs($upper-$lower) -gt 2*$tolerance) {
            throw "Painted count at $countCentre and value at $sortCentre in a field painted at $surfaceCentre; top/bottom ink margins $upper/$lower"
        }
        # SORT_INSET is ten logical pixels. Glyph bearings and the chevron's
        # stroke may add a few more physical pixels to the painted margins.
        if ($leading -lt 9*$scale -or $leading -gt 13*$scale -or $trailing -lt 9*$scale -or
                $trailing -gt 14*$scale -or $ink[1].Right -gt $arrow.Left-3*$scale) {
            throw "Sort label and chevron margins are $leading/$trailing; text ends at $($ink[1].Right), arrow starts at $($arrow.Left)"
        }
        if ($PassThru) { return $metrics }
    } catch {
        if ($CaptureFiles) { $frame.Save((Join-Path $Work 'move-files.png'), [Drawing.Imaging.ImageFormat]::Png) }
        throw
    } finally { $frame.Dispose() }
}

function Confirm-MoveSizeOrder($expected, [bool]$largestFirst) {
    $choice = if ($largestFirst) { 'Mayor tamaño primero' } else { 'Menor tamaño primero' }
    Set-FileView 'Ordenar archivos' $choice 'Ordenar archivos'
    $null = Wait-Until "rows follow $choice" {
        if (Named $choice -Actionable) { return $false }
        $byHeight = foreach ($file in $expected) {
            $row = Named $file.path
            if (-not $row -or $row.Current.IsOffscreen) { return $false }
            [PSCustomObject]@{ Top = $row.Current.BoundingRectangle.Top; Bytes = $file.bytes }
        }
        $byHeight = @($byHeight | Sort-Object Top)
        for ($i = 1; $i -lt $byHeight.Count; $i++) {
            $previous = $byHeight[$i - 1]
            $current = $byHeight[$i]
            if ($previous.Top -ge $current.Top) { return $false }
            if ($largestFirst -and $previous.Bytes -lt $current.Bytes) { return $false }
            if (-not $largestFirst -and $previous.Bytes -gt $current.Bytes) { return $false }
        }
        return $true
    }
}

function Confirm-MoveFiles([switch]$Detached, [switch]$Compact, [switch]$Search, [switch]$CaptureList) {
    $expected = Get-Content -LiteralPath (Join-Path $Work 'physical-files.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $null = Wait-Until 'review lists physical files from the source folder' {
        $labels = @((Controls) | ForEach-Object { if (Label $_) { (Label $_).Replace('/', '\') } })
        if ('Volver al resumen' -notin $labels) { return $false }
        if ($Compact) { return 'Apendice.txt' -in $labels }
        foreach ($row in $expected) {
            if ($row.path -notin $labels) { return $false }
            if ($Detached) {
                $node = Named $row.path
                $footer = Named 'Cancelar'
                if (-not $node -or $node.Current.IsOffscreen -or
                    $node.Current.BoundingRectangle.Bottom -gt $footer.Current.BoundingRectangle.Top) { return $false }
            }
        }
        return $true
    }
    if ($CaptureList) {
        $searchBounds = (Named 'Buscar en los archivos').Current.BoundingRectangle
        $sortBounds = (Named 'Ordenar archivos').Current.BoundingRectangle
        if ([Math]::Abs($sortBounds.Height - $searchBounds.Height) -gt 2 -or
            [Math]::Abs($sortBounds.Right - $searchBounds.Right) -gt 2) {
            throw "Move search and sort do not share their height and right edge: $searchBounds, $sortBounds"
        }
        Confirm-MoveSizeOrder $expected $false
        Confirm-MoveSizeOrder $expected $true
        if ($CaptureFiles) {
            $image = Get-WindowBitmap
            try { $image.Save((Join-Path $Work 'move-files.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $image.Dispose() }
        }
    }
    Confirm-MoveTextBaseline
    if ($Search) {
        $file = $expected | Where-Object { $_.path -eq 'Resumen.txt' } | Select-Object -First 1
        if (-not $file) { throw 'Missing expected file in the source folder' }
        $subtotal = "1 de $($expected.Count) archivos · $($file.size)"
        Enter-SearchText 'Buscar en los archivos' 'resumen'
        $null = Wait-Until 'filter lists just the matching path and its actual file size' {
            $labels = @((Controls) | ForEach-Object { if (Label $_) { (Label $_).Replace('/', '\') } })
            if ($file.path -notin $labels -or $subtotal -notin $labels) { return $false }
            $description = Get-UiDescription $windowHandle $file.path -Focusable
            if ($description -ne "Mostrar en su carpeta · $($file.size)") { return $false }
            foreach ($row in $expected) {
                if ($row.path -ne $file.path -and $row.path -in $labels) { return $false }
            }
            return $true
        }
        Confirm-MoveTextBaseline $subtotal
    }
}

function Detach-MoveReview {
    Invoke-Button 'Separar diálogo en una ventana'
    Wait-Until 'independent native move review and responsive library' {
        $h = [SmokeWindow]::FindTitle($app.Id, 'Trasladar descarga · Atlas de costa · RustTorrent')
        if ($h -ne [IntPtr]::Zero -and (Named 'Ajustes').Current.IsEnabled) { $h }
    }
}

function Test-DetachedRecoveryDraft {
    $manager = $windowHandle
    $path = $case.failed_file
    $other = 'Resumen.txt'
    $title = 'Elegir archivos · Atlas de costa · RustTorrent'
    Invoke-Button 'Archivos'
    Invoke-Button 'Elegir archivos…'
    Invoke-Button 'Separar diálogo en una ventana'
    $child = Wait-Until 'separate native file editor for the failed transfer' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    try {
        $script:windowHandle = $child
        Invoke-Button "Seleccionar $other"
        Enter-SearchText 'Buscar en los archivos' 'resumen'
        $null = Wait-Until 'draft excludes a different file and hides the failed file with a search' {
            $box = Named "Seleccionar $other"
            $box -and $box.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq [Windows.Automation.ToggleState]::Off -and
                -not (Named "Seleccionar $path")
        }
        $script:windowHandle = $manager
        Invoke-Button 'Trackers'
        $null = Wait-Until 'the manager switched to the tracker inspector' { Named 'Editar trackers…' }
        Invoke-Button 'Revisar archivo…'
        $script:windowHandle = $child
        $null = Wait-Until 'the same native editor shows the failed file' {
            $target = Named "Seleccionar $path"
            [SmokeWindow]::FindTitle($app.Id, $title) -eq $child -and $target -and -not $target.Current.IsOffscreen
        }
        $null = Wait-Until 'the failed file has keyboard focus and remains included' {
            $target = Named "Seleccionar $path"
            $target.Current.HasKeyboardFocus -and
                $target.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq [Windows.Automation.ToggleState]::On
        }
        # The detached editor virtualizes rows outside its viewport.
        Enter-SearchText 'Buscar en los archivos' 'resumen'
        $null = Wait-Until 'the detached draft preserves its unsaved exclusion' {
            $box = Named "Seleccionar $other"
            $box -and $box.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq [Windows.Automation.ToggleState]::Off
        }
        Invoke-Button 'Cancelar'
    } finally {
        $script:windowHandle = $manager
    }
    $null = Wait-Until 'cancel discards the detached draft and leaves the tracker inspector active' {
        [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero -and
            (Named 'Editar trackers…') -and (Named 'Revisar archivo…') -and -not (Named 'Guardar')
    }
}

function Review-FileFailure {
    Test-DetachedRecoveryDraft
    Invoke-Button 'Trackers'
    $path = $case.failed_file
    $null = Wait-Until 'the tracker inspector identifies the exact failing file and its edit action' {
        (Named 'Archivo afectado') -and (Named $path) -and
            (Get-UiDescription $windowHandle 'Revisar archivo…') -eq $path -and (Named 'Editar trackers…')
    }
    if ($CaptureIssue) {
        $tab = (Named 'Archivos').Current.BoundingRectangle
        $close = (Named 'Cerrar detalle').Current.BoundingRectangle
        $action = (Named 'Revisar archivo…').Current.BoundingRectangle
        $details = (Named 'Detalles técnicos').Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Window closed during capture' }
        $image = Get-WindowBitmap
        try {
            $crop = [Drawing.Rectangle]::FromLTRB(
                [Math]::Max(0, [int]($tab.Left - $origin.X - 6)),
                [Math]::Max(0, [int]([Math]::Min($tab.Top, $close.Top) - $origin.Y - 5)),
                [Math]::Min($image.Width, [int]($close.Right - $origin.X + 6)),
                [Math]::Min($image.Height, [int]([Math]::Max($action.Bottom, $details.Bottom) - $origin.Y + 8)))
            $panel = $image.Clone($crop, $image.PixelFormat)
            try { $panel.Save((Join-Path $Work 'issue.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $panel.Dispose() }
        } finally { $image.Dispose() }
    }
    Invoke-Button 'Revisar archivo…'
    $null = Wait-Until 'the failing manifest file is expanded, visible, focused and still wanted' {
        $file = Named "Seleccionar $path"
        $file -and $file.Current.HasKeyboardFocus -and -not $file.Current.IsOffscreen -and
            $file.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
                [Windows.Automation.ToggleState]::On -and (Named "Prioridad alta · $path")
    }
    if ($Capture) { Save-Review 'Elegir archivos' 'Guardar' }
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'cancel preserves the tracker tab, failed transfer and recovery actions' {
        (Named 'Editar trackers…') -and (Named 'Reintentar') -and (Named 'Revisar archivo…') -and -not (Named 'Guardar')
    }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { return $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 48, 1010, 700, $true)
    Invoke-Button 'Atlas de costa' 25
    if ($KeyboardInventory) {
        . (Join-Path $PSScriptRoot 'smoke_windows_move_keyboard.ps1')
        Test-KeyboardInventory
        exit 0
    }
    if ($BrowseFolders -or $FileLocation) {
        . (Join-Path $PSScriptRoot 'smoke_windows_move_folders.ps1')
        if ($FileLocation) {
            . (Join-Path $PSScriptRoot 'smoke_windows_move_file_location.ps1')
            Test-MoveFileLocation
        } else { Test-MoveFolders }
        exit 0
    }
    Invoke-Button 'Reanudar'
    $null = Wait-Until 'failed write and recovery controls' { (Named 'Mover descarga…') -and (Named 'Reintentar') } 30
    $null = Wait-Until 'localized cause, selected destination, volume space and honest selection size' {
        $space = $false
        foreach ($node in (Controls)) { if ((Label $node) -match '^\d.* libres de \d') { $space = $true; break } }
        $space -and (Named 'Otro proceso está usando un archivo de la descarga.') -and
            (Named (Join-Path $profileDir 'downloads')) -and
            ((Named 'Selección de 1,5 MiB') -or (Named '1,0 MiB por descargar'))
    }
    if (Named 'Localizar carpeta…') { throw 'A locked file was treated as a disconnected volume' }
    if ($RetryInPlace) { Review-FileFailure }
    Invoke-Button 'Detalles técnicos'
    $null = Wait-Until 'Windows file lock error code' {
        foreach ($node in (Controls)) { if ((Label $node) -like '*os error 33*') { return $true } }
    }
    if ($RetryInPlace) {
        if (Named 'Reintentar al liberar espacio') { throw 'A file lock was treated as a disk-full error' }
        [IO.File]::WriteAllText((Join-Path $Work 'retry-locked'), '')
        $null = Wait-Until 'peer ready to withhold the next response' { Test-Path -LiteralPath (Join-Path $Work 'retry-ready') }
        Invoke-Button 'Reintentar'
        $null = Wait-Until 'new peer connection requested a different piece' { Test-Path -LiteralPath (Join-Path $Work 'retry-requested') } 30
        $null = Wait-Until 'active transfer during retry before the peer responds' {
            (Named 'Pausar') -and -not (Named 'Reintentar')
        }
        Check-LockNotice
        [IO.File]::WriteAllText((Join-Path $Work 'serve-locked'), '')
        $null = Wait-Until 'second write failed while the lock remained' {
            (Named 'Otro proceso está usando un archivo de la descarga.') -and (Named 'Reintentar')
        } 30
        Check-LockNotice
    }
    [IO.File]::WriteAllText((Join-Path $Work 'saw-error'), '')
    $null = Wait-Until 'file unlocked' { Test-Path -LiteralPath (Join-Path $Work 'released') }
    if ($RetryInPlace) {
        Invoke-Button 'Reintentar'
        $null = Wait-Until 'all selected bytes restored in the original folder' { Test-Path -LiteralPath (Join-Path $Work 'downloaded') } 40
        Invoke-Button 'Completadas'
        $null = Wait-Until 'completed transfer with no active recovery actions' {
            (Named 'Atlas de costa') -and -not (Named 'Reintentar')
        }
        Open-TransferHistory 'En pausa'
        Invoke-Button 'Pendientes'
        $null = Wait-Until 'verified recovery clears the pending view' { Named 'No hay incidencias pendientes.' }
        Invoke-Button 'Todos'
        $null = Wait-Until 'the original write error is resolved in the history' {
            $labels = @((Controls) | ForEach-Object { Label $_ })
            @($labels -ceq 'Otro proceso está usando un archivo de la descarga.').Count -eq 1 -and
                @($labels -ceq 'Resuelto').Count -eq 1
        }
        Invoke-Button 'Borrar avisos anteriores'
        $null = Wait-Until 'clearing history removes the recovered error' { Named 'No hay avisos recientes.' }
        Close-RetryLibrary
        $app = [Diagnostics.Process]::Start($start)
        $windowHandle = Wait-Until 'restored native library window' {
            $handle = [SmokeWindow]::Find($app.Id)
            if ($handle -ne [IntPtr]::Zero) { $handle }
        } 30
        Invoke-Button 'Completadas'
        Invoke-Button 'Atlas de costa' 30
        $null = Wait-Until 'restored file inspector has no storage failure' { (Named 'Archivos') -and -not (Named 'Reintentar') }
        Close-RetryLibrary
        exit 0
    }
    if (-not $FromInspector) {
        Invoke-Button 'Cerrar detalle'
        Invoke-Button 'Completadas'
        $null = Wait-Until 'failed transfer hidden by completed filter' { -not (Named 'Atlas de costa') }
        Invoke-Button 'Notificaciones'
        Invoke-Button 'Atlas de costa'
        $null = Wait-Until 'transfer revealed by the notification' {
            (Named 'Cerrar detalle') -and (Named 'Mover descarga…')
        }
    }
    Invoke-Button 'Mover descarga…'
    Choose-Destination $case.unused
    Wait-Review $case.unused $true
    Invoke-Button 'Ver archivos'
    Confirm-MoveFiles
    $library = $windowHandle
    $windowHandle = Detach-MoveReview
    Confirm-MoveFiles -Detached
    Invoke-Button 'Volver al resumen'
    Wait-Review $case.unused $true
    Invoke-Button 'Acoplar diálogo a la biblioteca'
    $windowHandle = $library
    Wait-Review $case.unused $true
    $windowHandle = Detach-MoveReview
    Wait-Review $case.unused $true
    $summary = Move-ReviewRect
    $summaryHeight = $summary.Bottom - $summary.Top
    Invoke-Button 'Ver archivos'
    Confirm-MoveFiles -Detached -CaptureList
    $expanded = Move-ReviewRect
    if ($expanded.Bottom - $expanded.Top -le $summaryHeight) { throw 'The detached summary did not grow for its file list' }
    Invoke-Button 'Volver al resumen'
    Wait-Review $case.unused $true
    $null = Wait-Until 'the detached summary recovers its original height' {
        $bounds = Move-ReviewRect
        [Math]::Abs(($bounds.Bottom - $bounds.Top) - $summaryHeight) -le 2
    }
    $width = $summary.Right - $summary.Left + 36
    $height = $summaryHeight + 12
    if (-not [SmokeWindow]::MoveWindow($windowHandle, $summary.Left, $summary.Top, $width, $height, $true)) {
        throw 'Could not resize the detached test dialog'
    }
    $null = Wait-Until 'manually chosen dialog size' {
        $bounds = Move-ReviewRect
        ($bounds.Right - $bounds.Left -eq $width) -and ($bounds.Bottom - $bounds.Top -eq $height)
    }
    Invoke-Button 'Ver archivos'
    Confirm-MoveFiles -Compact -Search
    $manual = Move-ReviewRect
    if ($manual.Right - $manual.Left -ne $width -or $manual.Bottom - $manual.Top -ne $height) {
        throw 'Opening the file list replaced the manually chosen window size'
    }
    Press-ReviewEscape {
        $field = Named 'Buscar en los archivos'
        $field -and $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq '' -and
            (Named 'Apendice.txt')
    }
    Press-ReviewEscape { (Named 'Ver archivos') -and -not (Named 'Volver al resumen') }
    Wait-Review $case.unused $true
    Invoke-Button 'Acoplar diálogo a la biblioteca'
    $windowHandle = $library
    Wait-Review $case.unused $true
    [IO.File]::WriteAllText((Join-Path $Work 'preview-ready'), '')
    $null = Wait-Until 'destination occupied after reading the preview' { Test-Path -LiteralPath (Join-Path $Work 'collision-created') }
    if ($FromInspector) {
        Invoke-Button 'Programar traslado'
    } else {
        Invoke-Button 'Volver a comprobar'
    }
    Wait-Review $case.unused $false
    [IO.File]::WriteAllText((Join-Path $Work 'stale-preview-refused'), '')
    $null = Wait-Until 'destination available again' { Test-Path -LiteralPath (Join-Path $Work 'collision-cleared') }
    Invoke-Button 'Volver a comprobar'
    Wait-Review $case.unused $true
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'cancelled review returns to the selected transfer' {
        (Named 'Cerrar detalle') -and -not (Named 'Programar traslado') -and -not (Named 'Reiniciar y trasladar')
    }
    [IO.File]::WriteAllText((Join-Path $Work 'move-cancelled'), '')
    $null = Wait-Until 'original bytes and journal after cancellation' { Test-Path -LiteralPath (Join-Path $Work 'cancel-verified') }
    Phase 'Open Files after cancelling the move'
    Invoke-Button 'Archivos'
    Phase 'Open the Location menu'
    Invoke-Button 'Ubicación'
    Phase 'Open the Move command'
    Invoke-Button 'Mover…'
    Choose-Destination $case.occupied
    Wait-Review $case.occupied $false
    Invoke-Button 'Cambiar destino…'
    Choose-Destination $case.root
    Wait-Review $case.root $true
    if ($Capture) { Save-Review }
    Invoke-Button 'Programar traslado'
    $null = Wait-Until 'move scheduled' { Named 'Reiniciar y trasladar' }
    [IO.File]::WriteAllText((Join-Path $Work 'move-scheduled'), '')
    $null = Wait-Until 'peer ready for restart' { Test-Path -LiteralPath (Join-Path $Work 'ready-to-restart') }
    Invoke-Button 'Reiniciar y trasladar'
    if (-not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'Application did not restart normally' }

    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $windowHandle = [SmokeWindow]::FindTitle(0, 'RustTorrent')
        if ($windowHandle -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 120
    } while ($timer.Elapsed.TotalSeconds -lt 30)
    if ($windowHandle -eq [IntPtr]::Zero) { throw 'The restarted process did not open on its private desktop' }
    $owner = 0
    [void][SmokeWindow]::GetWindowThreadProcessId($windowHandle, [ref]$owner)
    $app = [Diagnostics.Process]::GetProcessById($owner)
    if ($app.MainModule.FileName -ne $Application) { throw 'Unexpected owner of the restarted window' }
    # Pin a queryable handle while this re-launched child is still alive. The
    # .NET Framework Process.ExitCode property can otherwise be null for a PID
    # attached with GetProcessById after the creating process has exited.
    $processHandle = $app.Handle
    $null = Wait-Until 'bytes recovered in the new folder' { Test-Path -LiteralPath (Join-Path $Work 'downloaded') } 35
    Invoke-Button 'Completadas'
    $null = Wait-Until 'recovered download in completed filter' { Named 'Atlas de costa' }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)) { throw 'Close message failed' }
    if (-not $app.WaitForExit(12000)) { throw 'RustTorrent did not exit after closing its restarted window' }
    [uint32]$exitCode = 0
    if (-not [StorageWindow]::GetExitCodeProcess($processHandle, [ref]$exitCode) -or $exitCode -ne 0) {
        throw "The restarted RustTorrent exited abnormally (code $exitCode)"
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    Phase $details
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        if (($FileLocation -or $KeyboardInventory) -and $Capture) {
            try {
                $frame = Get-WindowBitmap -IncludeCaption
                $name = if ($KeyboardInventory) { 'inventory-keyboard-failed.png' } else { 'inventory-location-failed.png' }
                try { $frame.Save((Join-Path $Work $name), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $frame.Dispose() }
            } catch {}
        }
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
        if ($picker -ne [IntPtr]::Zero) {
            try {
                $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
                $details += [Environment]::NewLine + (($dialog.FindAll($descendants, $all) | ForEach-Object {
                    "$($_.Current.AutomationId) $(Label $_)"
                }) -join ' | ')
            } catch { }
        }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
