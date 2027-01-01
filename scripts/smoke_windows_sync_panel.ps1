# Exercise the timing panel on the same local MKV as the language checks.
# Compare individual subtitle pixels with a frame free of player overlays.
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System.Collections.Generic;
using System.Drawing;
public sealed class SyncCaption {
    [System.Runtime.InteropServices.DllImport("user32.dll")]
    public static extern uint GetDpiForWindow(System.IntPtr window);
    readonly List<Point> ink = new List<Point>();
    public int Count { get { return ink.Count; } }
    public readonly int Width, Height;
    static bool Green(Color c) {
        return c.G > 70 && c.G > c.R + 27 && c.G > c.B + 24;
    }
    public SyncCaption(Bitmap image) {
        Width = image.Width;
        Height = image.Height;
        for (int y = Height * 65 / 100; y < Height * 96 / 100; y++)
            for (int x = Width * 15 / 100; x < Width * 85 / 100; x++)
                if (Green(image.GetPixel(x, y))) ink.Add(new Point(x, y));
    }
    public int Visible(Bitmap image) {
        if (image.Width != Width || image.Height != Height)
            throw new System.InvalidOperationException("Opening synchronization resized the video.");
        int visible = 0;
        foreach (var p in ink)
            if (Green(image.GetPixel(p.X, p.Y))) visible++;
        return visible;
    }
    public static Rectangle Sign(Bitmap image, Rectangle button) {
        // Ignore the focus outline and rounded corners. Measure the painted
        // glyph against the button fill, independently from its hit target.
        button.Inflate(-4, -4);
        var fill = image.GetPixel(button.Left, button.Top);
        int left = button.Right, right = -1, top = button.Bottom, bottom = -1;
        for (int y = button.Top; y < button.Bottom; y++)
            for (int x = button.Left; x < button.Right; x++) {
                var c = image.GetPixel(x, y);
                if (System.Math.Abs(c.G - fill.G) < 64) continue;
                left = System.Math.Min(x, left); right = System.Math.Max(x, right);
                top = System.Math.Min(y, top); bottom = y;
            }
        if (right < left) throw new System.InvalidOperationException("Missing painted timing sign");
        return Rectangle.FromLTRB(left, top, right + 1, bottom + 1);
    }
}
'@

function Get-SyncBounds([string]$name, [switch]$Button) {
    $control = Named $name
    if (-not $control) { throw "Missing accessible name '$name'" }
    $info = $control.Current
    $pattern = $null
    if ($Button -and (-not $info.IsKeyboardFocusable -or -not $info.IsEnabled -or
        -not $control.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern))) {
        throw "The '$name' button cannot receive focus and activation through UI Automation"
    }
    $rect = $info.BoundingRectangle
    $box = [Drawing.Rectangle]::new([int]$rect.X - $origin.X, [int]$rect.Y - $origin.Y,
        [int]$rect.Width, [int]$rect.Height)
    if ($box.Width -le 0 -or $box.Height -le 0 -or $box.Left -lt 0 -or $box.Top -lt 0 -or
        $box.Right -gt $frame.Width -or $box.Bottom -gt $frame.Height / 2) {
        throw "'$name' at $box must fit in the upper half of the video"
    }
    return $box
}

function Read-SyncRow($title, $earlier, $offset, $later, $reset) {
    $label = Get-SyncBounds $title
    $minus = Get-SyncBounds $earlier -Button
    $value = Get-SyncBounds $offset
    $plus = Get-SyncBounds $later -Button
    $clear = Get-SyncBounds $reset -Button
    $center = $minus.Y + $minus.Height / 2
    foreach ($item in $label,$value,$plus,$clear) {
        if ([Math]::Abs($item.Y + $item.Height / 2 - $center) -gt 1) {
            throw "$title row is not centred at y=$center ($item)"
        }
    }
    if ($minus.Width -ne $minus.Height -or $plus.Size -ne $minus.Size -or $clear.Height -ne $minus.Height) {
        throw "$title button sizes differ ($minus, $plus, $clear)"
    }
    $signs = foreach ($target in $minus,$plus) {
        $ink = [SyncCaption]::Sign($frame,$target)
        if ([Math]::Abs($ink.X + $ink.Width / 2 - $target.X - $target.Width / 2) -gt 1 -or
            [Math]::Abs($ink.Y + $ink.Height / 2 - $center) -gt 1 -or $ink.Width -lt 8 * $scale -or
            ($target -eq $minus -and $ink.Height -gt 3 * $scale) -or
            ($target -eq $plus -and [Math]::Abs($ink.Height - $ink.Width) -gt 1)) {
            $problems.Add("$view $title timing sign $ink is missing or off centre within $target")
        }
        $ink.ToString()
    }
    $gaps = @(($minus.Left - $label.Right), ($value.Left - $minus.Right), ($plus.Left - $value.Right),
        ($clear.Left - $plus.Right))
    if (($gaps | Measure-Object -Minimum).Minimum -lt 6 * $scale) {
        throw "$title control insets are too tight ($gaps)"
    }
    $baselines = foreach ($item in $label,$value,$clear) {
        $x = if ($item -eq $clear) { $item.Left + 5 } else { $item.Left - 2 }
        $background = $frame.GetPixel($x, [int]$center)
        Get-TextBaseline $frame $item $background
    }
    $range = $baselines | Measure-Object -Minimum -Maximum
    if ($range.Maximum - $range.Minimum -gt 1) { $problems.Add("$view $title text baselines differ ($baselines)") }
    return [ordered]@{y=$center; height=$minus.Height; baselines=$baselines; gaps=$gaps; signs=$signs
        columns=@($label.Left,$minus.Left,$plus.Left,$clear.Left,$clear.Right)}
}

function Check-SyncFrame($view, $reference) {
    $frame = Read-SyncFrame
    try {
        if ($Capture) {
            $frame.Save((Join-Path $Work "tracks.$view.sync.png"), [Drawing.Imaging.ImageFormat]::Png)
            if ($view -eq 'attached') { $frame.Save((Join-Path $Work 'tracks.png'), [Drawing.Imaging.ImageFormat]::Png) }
            $window = Get-WindowBitmap -IncludeCaption
            try { $window.Save((Join-Path $Work "tracks.$view.window.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $window.Dispose() }
        }
        $visible = $reference.Visible($frame)
        if ($visible -lt 0.98 * $reference.Count) {
            throw "$view preserved only $visible / $($reference.Count) green subtitle pixels"
        }
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Player closed' }
        $scale = [SyncCaption]::GetDpiForWindow($windowHandle) / 96
        $heading = Get-SyncBounds 'Sincronización'
        $close = Get-SyncBounds 'Cerrar sincronización' -Button
        $audio = Read-SyncRow 'Audio' 'Adelantar el audio 50 ms' '+50 ms' 'Retrasar el audio 50 ms' 'Restablecer el desfase del audio'
        $subs = Read-SyncRow 'Subtítulos' 'Adelantar los subtítulos 50 ms' '-50 ms' 'Retrasar los subtítulos 50 ms' 'Restablecer el desfase de los subtítulos'
        if ([Math]::Abs($close.Width - 32 * $scale) -gt 1 -or $close.Height -ne $close.Width -or
            [Math]::Abs($heading.Top + $heading.Height / 2 - $close.Top - $close.Height / 2) -gt 1 -or
            $heading.Left -ne $audio.columns[0] -or $close.Right -ne $audio.columns[-1] -or
            $close.Height -ne $audio.height -or $audio.y - $audio.height / 2 - $close.Bottom -lt 6 * $scale -or
            $subs.height -ne $audio.height -or ($subs.columns -join ',') -ne ($audio.columns -join ',') -or
            $subs.y - $audio.y - $audio.height -lt 6 * $scale -or
            [Math]::Abs($audio.columns[0] + $audio.columns[-1] - $frame.Width) -gt 2) {
            $problems.Add("$view timing columns or spacing differ ($heading, $close, $($audio.columns), $($subs.columns))")
        }
        [ordered]@{view=$view; width=$frame.Width; height=$frame.Height; scale=$scale; green=$reference.Count; visible=$visible
            close=$close.ToString(); audio=$audio; subtitles=$subs} |
            ConvertTo-Json -Compress -Depth 4 | Add-Content -LiteralPath (Join-Path $Work 'controls.jsonl') -Encoding UTF8
    } finally { $frame.Dispose() }
}

function Wait-SyncClosed([string]$method) {
    $null = Wait-Until "$method returns focus to Pistas" {
        -not (Named 'Cerrar sincronización') -and -not (Named 'Añadir desde archivo…') -and
            (Named 'Pistas').Current.HasKeyboardFocus
    }
    # Allow the video surface to handle any accidental delayed single click.
    Start-Sleep -Milliseconds 400
    if (-not (Named 'Reproducir (Espacio)') -or (Playback-Time) -ne $paused) {
        throw "Closing synchronization via $method moved or resumed playback"
    }
}

function Click-OutsideSync {
    # Post a click directly to this fixture's HWND. Never move the desktop pointer.
    $point = [IntPtr]([int]($reference.Height * .60) -shl 16 -bor [int]($reference.Width / 4))
    foreach ($message in 0x200,0x201,0x202) {
        $keys = [IntPtr][int]($message -eq 0x201)
        if (-not [SmokeWindow]::PostMessage($windowHandle, $message, $keys, $point)) { throw 'Video click failed' }
    }
}

function Check-SyncWindow([string]$view) {
    Step "Reading the unobstructed Spanish caption in the $view player"
    Activate-PlayerWindow
    Move-PlayerPointer
    Leave-Player
    $null = Wait-ClearVideo $view
    $frame = Wait-Until "full $view reference caption without controls" {
        $image = Get-WindowBitmap
        # PrintWindow can briefly shift the client origin and leave a white
        # right margin during a title bar repaint on an isolated desktop.
        if ($image.GetPixel($image.Width - 1, [int]($image.Height / 2)).G -lt 100 -and
            [WindowedFrame]::new($image).Clear) { return $image }
        $image.Dispose()
    }
    try {
        $reference = [SyncCaption]::new($frame)
        if ($reference.Count -lt 100) { throw "The $view reference caption is missing" }
        if ($Capture) { $frame.Save((Join-Path $Work "tracks.$view.clear.png"), [Drawing.Imaging.ImageFormat]::Png) }
    } finally { $frame.Dispose() }
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused playback' { Named 'Reproducir (Espacio)' }
    $paused = Playback-Time
    if ($paused -lt 0) { throw 'No playback clock' }

    Step "Checking the timing panel, caption and controls in the $view player"
    Open-Sync
    Wait-ZeroOffsets
    $null = Wait-Until 'the first audio control gets initial focus' {
        (Named 'Adelantar el audio 50 ms').Current.HasKeyboardFocus
    }
    Windowed-Key 0x09
    $null = Wait-Until 'Tab focuses the second audio control' {
        (Named 'Retrasar el audio 50 ms').Current.HasKeyboardFocus
    }
    Windowed-Key 0x0d
    $null = Wait-Until 'delayed audio' { Named '+50 ms' }
    Invoke-Button 'Adelantar los subtítulos 50 ms'
    Wait-Delays
    Check-SyncFrame $view $reference
    Windowed-Key 0x1b
    Wait-SyncClosed 'Escape'

    Step "Reopening the $view panel and reversing both adjustments"
    Open-Sync
    Wait-Delays
    Invoke-Button 'Adelantar el audio 50 ms'
    $null = Wait-Until 'audio reset alone' { (Named '0 ms') -and (Named '-50 ms') }
    Invoke-Button 'Retrasar los subtítulos 50 ms'
    Wait-ZeroOffsets
    Invoke-Button 'Adelantar el audio 50 ms'
    $null = Wait-Until 'advanced audio' { Named '-50 ms' }
    Invoke-Button 'Retrasar los subtítulos 50 ms'
    $null = Wait-Until 'delayed captions' { Named '+50 ms' }
    Invoke-Button 'Restablecer el desfase de los subtítulos'
    $null = Wait-Until 'captions reset alone' { (Named '0 ms') -and (Named '-50 ms') }
    Invoke-Button 'Restablecer el desfase del audio'
    Wait-ZeroOffsets
    Close-Sync
    Wait-SyncClosed 'X'
    Open-Sync
    Wait-ZeroOffsets
    Click-OutsideSync
    Wait-SyncClosed 'click outside'
    Invoke-Button 'Reproducir (Espacio)'
    Wait-Playing $first
}

function Test-SyncPanel {
    $problems = [Collections.Generic.List[string]]::new()
    Play-LibraryFile $series $first
    Wait-Playing $first
    Choose 'Voces del puerto'
    Choose 'Cartelas del puerto'
    Wait-Cue $true
    Check-SyncWindow 'attached'
    $manager = $windowHandle
    Invoke-Button 'Reproducir en una ventana separada'
    $script:windowHandle = Wait-Until 'detached player' {
        $handle = [SmokeWindow]::FindTitle($app.Id, "$first · RustTorrent")
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    Wait-Playing $first
    Check-SyncWindow 'detached'
    $min = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle,40,32,$min.X,$min.Y,$true)) { throw 'Player resize failed' }
    Check-SyncWindow 'compact'
    [void][SmokeWindow]::PostMessage($windowHandle,16,[IntPtr]::Zero,[IntPtr]::Zero)
    $script:windowHandle = $manager
    $null = Wait-Until 'detached player returns to the library' {
        [SmokeWindow]::FindTitle($app.Id, "$first · RustTorrent") -eq [IntPtr]::Zero -and (Named 'Abrir torrent')
    }
    if ($problems.Count) { throw ($problems -join [Environment]::NewLine) }
}
