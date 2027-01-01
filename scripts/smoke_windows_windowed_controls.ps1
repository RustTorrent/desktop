# Windowed playback on the private desktop. The two blue frames alternate once a second.
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public sealed class WindowedFrame {
    [StructLayout(LayoutKind.Sequential)] struct GuiThreadInfo {
        public int Size; public int Flags;
        public IntPtr Active, Focus, Capture, MenuOwner, MoveSize, Caret;
        public int Left, Top, Right, Bottom;
    }
    [DllImport("user32.dll")] static extern bool GetGUIThreadInfo(uint thread, ref GuiThreadInfo info);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    public static string FocusState(IntPtr hwnd) {
        uint pid;
        var info = new GuiThreadInfo(); info.Size = Marshal.SizeOf(typeof(GuiThreadInfo));
        if (!GetGUIThreadInfo(GetWindowThreadProcessId(hwnd,out pid),ref info)) return "unknown";
        return "active=" + (info.Active==hwnd) + ", focus=" + (info.Focus==hwnd) + ", capture=" + (info.Capture==hwnd);
    }
    public int Width, Height, HeaderInk, FooterInk, GreenPixels, BrightGreen, PeakGreen, CueTop, CueBottom, FrameBlue;
    public WindowedFrame(Bitmap image) {
        Width = image.Width; Height = image.Height; CueTop = Height;
        FrameBlue = image.GetPixel(Width / 2, Height / 2).B;
        HeaderInk = ChromeInk(image, 0, Height / 8);
        FooterInk = ChromeInk(image, Height - Height / 9, Height);
        for (int y = Height * 72 / 100; y < Height * 98 / 100; y++) {
            for (int x = Width / 4; x < 3 * Width / 4; x++) {
                var c = image.GetPixel(x,y);
                if (c.G <= 70 || c.G <= c.R + 27 || c.G <= c.B + 24) continue;
                GreenPixels++; if (c.G > 175) BrightGreen++;
                PeakGreen = Math.Max(PeakGreen, c.G); CueTop = Math.Min(CueTop, y); CueBottom = y;
            }
        }
    }
    int ChromeInk(Bitmap image, int top, int bottom) {
        int count = 0;
        for (int y = top; y < bottom; y++)
            for (int x = Width / 50; x < Width / 5; x++) {
                var c = image.GetPixel(x,y);
                if (Math.Min(Math.Min(c.R,c.G),c.B) >= 145 && Math.Abs(c.R - c.B) < 45) count++;
            }
        return count;
    }
    public bool Bars { get { return HeaderInk >= 12 && FooterInk >= 12; } }
    public bool Clear { get { return HeaderInk <= 2 && FooterInk <= 2 && BrightGreen >= 12 && PeakGreen >= 235; } }
}
'@

function Read-PlayerControls {
    $pixels = Get-WindowBitmap
    try { [WindowedFrame]::new($pixels) } finally { $pixels.Dispose() }
}

function Windowed-Focus {
    $names = @((Controls) | Where-Object { $_.Current.HasKeyboardFocus } | ForEach-Object { $_.Current.Name })
    return ([WindowedFrame]::FocusState($windowHandle) + ', UIA=' + ($names -join ','))
}

function Save-PlayerControls([string]$name) {
    if (-not $Capture) { return }
    $pixels = Get-WindowBitmap -IncludeCaption
    $file = if ($name) { "tracks.$name.png" } else { 'tracks.png' }
    try { $pixels.Save((Join-Path $Work $file), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $pixels.Dispose() }
}

function Record-IdleProblem([string]$problem) {
    $idleFailures.Add($problem)
    [IO.File]::AppendAllText((Join-Path $Work 'idle-problems.txt'), $problem + [Environment]::NewLine)
}

function Record-Controls($view, $state, $frame, $elapsed) {
    [ordered]@{view=$view; state=$state; elapsedMs=$elapsed; width=$frame.Width; height=$frame.Height;
        headerInk=$frame.HeaderInk; footerInk=$frame.FooterInk; greenPixels=$frame.GreenPixels;
        brightGreen=$frame.BrightGreen; peakGreen=$frame.PeakGreen; cueTop=$frame.CueTop; cueBottom=$frame.CueBottom} |
        ConvertTo-Json -Compress | Add-Content -LiteralPath (Join-Path $Work 'controls.jsonl') -Encoding UTF8
}

function Move-PlayerPointer([switch]$Footer) {
    $size = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle,[ref]$size)) { throw 'Missing player window' }
    $x = [int]($size.Right / 2)
    $y = if ($Footer) { $size.Bottom - 14 } else { [int]($size.Bottom / 2) }
    $point = ($y -shl 16) -bor $x
    foreach ($position in ($point + 3),$point) {
        [void][SmokeWindow]::PostMessage($windowHandle,0x200,[IntPtr]::Zero,[IntPtr]$position)
        Start-Sleep -Milliseconds 60
    }
}

function Leave-Player {
    [void][SmokeWindow]::PostMessage($windowHandle,0x02a3,[IntPtr]::Zero,[IntPtr]::Zero)
}

function Activate-PlayerWindow {
    # A private desktop has no hardware pointer. Activate only this fixture's HWND.
    [void][SmokeWindow]::PostMessage($windowHandle,0x86,[IntPtr]1,[IntPtr](-1))
    [void][SmokeWindow]::PostMessage($windowHandle,6,[IntPtr]1,[IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle,7,[IntPtr]::Zero,[IntPtr]::Zero)
}

function Windowed-Key([int]$key) {
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey($key,0) -shl 16)
    [void][SmokeWindow]::PostMessage($windowHandle,0x100,[IntPtr]$key,[IntPtr]$bits)
    Start-Sleep -Milliseconds 75
    [void][SmokeWindow]::PostMessage($windowHandle,0x101,[IntPtr]$key,[IntPtr]($bits -bor 0xc0000000))
}

function Wait-VisibleBars {
    Wait-Until 'both playback bars are painted on video' {
        $frame = Read-PlayerControls
        if ($frame.Bars) { $frame }
    } 7
}

function Wait-ClearVideo($view, [switch]$Measure) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $trace = [Collections.Generic.List[string]]::new()
    do {
        $frame = Read-PlayerControls
        if ($trace.Count -le [int][Math]::Floor($clock.Elapsed.TotalSeconds)) {
            $trace.Add("$($clock.ElapsedMilliseconds)/$($frame.HeaderInk)/$($frame.FooterInk)")
        }
        if ($frame.Clear) {
            Start-Sleep -Milliseconds 230
            $frame = Read-PlayerControls
            if ($frame.Clear) { break }
        }
        Start-Sleep -Milliseconds 160
    } while ($clock.Elapsed.TotalSeconds -lt 9)
    if ($Measure) {
        Record-Controls $view 'idle' $frame $clock.ElapsedMilliseconds
        Save-PlayerControls "$view-idle"
        if ($view -eq 'detached') { Save-PlayerControls '' }
    }
    if (-not $frame.Clear) {
        $status = @((Controls) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -match '(Esperando|Error|Preparando|pausa|Cerrar |Reanudar|Pendiente|Continuar )' })
        throw "$view after $($clock.ElapsedMilliseconds) ms: header=$($frame.HeaderInk), footer=$($frame.FooterInk), bright caption pixels=$($frame.BrightGreen), peak green=$($frame.PeakGreen). $(Windowed-Focus). State=$status; trace=$($trace -join ',')."
    }
    return $frame
}

function Check-WindowedPlayer([string]$view) {
    Step "Checking actual caption and playback bars in the $view window"
    $min = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle,40,32,$min.X,$min.Y,$true)) { throw 'Could not resize player' }
    Move-PlayerPointer
    $shown = Wait-Until 'video and a green caption with the transport visible' {
        $frame = Read-PlayerControls
        if ($frame.Bars -and $frame.GreenPixels -gt 12) { $frame }
    }
    $null = Wait-Until "$view window reports its normal (non-fullscreen) playback controls" {
        Named 'Pantalla completa (F)'
    } 6
    Record-Controls $view 'shown' $shown 0
    Save-PlayerControls "$view-shown"
    Move-PlayerPointer
    if ($view -eq 'detached') { Leave-Player } # Attached also exercises a still pointer on the image.
    try { $idle = Wait-ClearVideo $view -Measure } catch {
        Record-IdleProblem $_.Exception.Message
        if ($view -eq 'attached') {
            Leave-Player
            try { $null = Wait-ClearVideo 'attached-outside' -Measure } catch {
                [IO.File]::AppendAllText((Join-Path $Work 'idle-problems.txt'), $_.Exception.Message + [Environment]::NewLine)
            }
        }
        return $false
    }
    if ($idle.Width -ne $shown.Width -or $idle.Height -ne $shown.Height -or
        [Math]::Abs($idle.CueTop-$shown.CueTop) -gt 3 -or [Math]::Abs($idle.CueBottom-$shown.CueBottom) -gt 3) {
        throw "The $view video or subtitle changed position when the bars disappeared"
    }
    $null = Wait-Until 'decoded picture advances behind the unobstructed green caption' {
        $next = Read-PlayerControls
        $next.Clear -and [Math]::Abs($next.FrameBlue-$idle.FrameBlue) -gt 22
    } 5
    if (-not (Named 'Pausar (Espacio)').Current.IsEnabled -or -not (Named 'Pistas').Current.IsEnabled) {
        throw 'The idle transport must remain available to Windows accessibility'
    }
    Step "Checking keyboard focus, plain pointer movement and pause in $view"
    Activate-PlayerWindow
    (Named 'Pistas').SetFocus()
    $null = Wait-Until 'the playing track button receives explicit focus' { (Named 'Pistas').Current.HasKeyboardFocus }
    $null = Wait-VisibleBars
    $before = Windowed-Focus
    Start-Sleep -Milliseconds 4000
    if (-not (Named 'Pistas').Current.HasKeyboardFocus -or -not (Read-PlayerControls).Bars) {
        Record-IdleProblem "$view focused playback control or bars disappeared. Before: $before. After: $(Windowed-Focus)."
        Save-PlayerControls "$view-focus"
    }
    Move-PlayerPointer
    Leave-Player
    $null = Wait-ClearVideo $view
    Windowed-Key 0x09
    $null = Wait-VisibleBars
    $null = Wait-Until 'Tab focuses a named player control outside the video surface' {
        (Controls) | Where-Object {
            $_.Current.HasKeyboardFocus -and $_.Current.Name -and $_.Current.Name -ne 'Superficie de vídeo'
        } | Select-Object -First 1
    }
    Move-PlayerPointer
    Leave-Player
    $null = Wait-ClearVideo $view
    Move-PlayerPointer
    $null = Wait-VisibleBars
    Leave-Player
    $null = Wait-ClearVideo $view
    # The unshown desktop forwards WM_MOUSELEAVE when its hardware pointer is
    # elsewhere. Exercise the actual entry and departure without moving it.
    Move-PlayerPointer -Footer
    $null = Wait-VisibleBars
    # The last keyboard target was a toolbar button. Once hidden, Space must
    # control playback again without a fresh UI Automation focus request.
    Leave-Player
    $null = Wait-ClearVideo $view
    try {
        $null = Wait-Until 'a hidden toolbar returns keyboard focus to the video' {
            (Named 'Superficie de vídeo').Current.HasKeyboardFocus
        } 3
    } catch {
        Record-IdleProblem "$view hidden toolbar focus before Space: $(Windowed-Focus)."
    }
    Windowed-Key 0x20
    try {
        $null = Wait-Until 'Space pauses from the hidden transport' { Named 'Reproducir (Espacio)' }
    } catch {
        $labels = @((Controls) | Where-Object { $_.Current.Name -in @('Velocidad','Pausar (Espacio)','Reproducir (Espacio)','Añadir desde archivo…') } |
            ForEach-Object { $_.Current.Name })
        throw "$view Space with the transport hidden did not pause. $(Windowed-Focus). State=$labels."
    }
    $null = Wait-VisibleBars
    $range = [Windows.Automation.RangeValuePattern]::Pattern
    $time = (Named 'Posición de reproducción').GetCurrentPattern($range).Current.Value
    Start-Sleep -Milliseconds 4000
    if (-not (Read-PlayerControls).Bars -or (Named 'Posición de reproducción').GetCurrentPattern($range).Current.Value -ne $time) {
        throw 'Paused transport or media position changed without input'
    }
    Invoke-Button 'Reproducir (Espacio)'
    Move-PlayerPointer
    Open-Tracks
    Leave-Player
    Start-Sleep -Milliseconds 4000
    if (-not (Named 'Añadir desde archivo…') -or -not (Read-PlayerControls).Bars) { throw 'The open track menu faded' }
    Close-Tracks
    Invoke-Button 'Imagen'
    Invoke-Button 'Estadísticas de reproducción'
    Leave-Player
    Start-Sleep -Milliseconds 4000
    if (-not (Named 'Cerrar estadísticas') -or -not (Read-PlayerControls).Bars) { throw 'Playback statistics lost the transport' }
    Invoke-Button 'Cerrar estadísticas'
    return $true
}

function Check-ManagerFocus([IntPtr]$manager, [IntPtr]$player) {
    Step 'Reading the transfer library while the detached video becomes idle'
    $windowHandle = $player
    Move-PlayerPointer
    Leave-Player
    $windowHandle = $manager
    Activate-PlayerWindow
    (Named 'Abrir torrent').SetFocus()
    $null = Wait-Until 'the library has focus before the player fades' { (Named 'Abrir torrent').Current.HasKeyboardFocus }
    $null = & {
        $windowHandle = $player
        Wait-ClearVideo 'background player'
    }
    if (-not (Named 'Abrir torrent').Current.HasKeyboardFocus) {
        throw "Hiding the detached player controls moved library focus. $(Windowed-Focus)."
    }
}

function Test-WindowedControls {
    $idleFailures = [Collections.Generic.List[string]]::new()
    Step 'Opening windowed playback with locally decoded, recurring green captions'
    Play-LibraryFile $series $first
    Wait-Playing $first
    $null = Check-WindowedPlayer 'attached'
    Move-PlayerPointer
    $manager = $windowHandle
    Invoke-Button 'Reproducir en una ventana separada'
    $script:windowHandle = Wait-Until 'separate native player' {
        $handle = [SmokeWindow]::FindTitle($app.Id, "$first · RustTorrent")
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    if (Check-WindowedPlayer 'detached') { Check-ManagerFocus $manager $windowHandle }
    Move-PlayerPointer
    Step 'Keeping the controls visible and reopening the same media'
    Invoke-Button 'Imagen'
    if ($idleFailures.Count) {
        try { $null = Wait-Until 'windowed control visibility option' { Named 'Mantener los controles visibles' } 3 }
        catch { throw ($idleFailures -join [Environment]::NewLine) }
    }
    Invoke-Button 'Mantener los controles visibles'
    Start-Sleep -Milliseconds 220
    if (-not (Named 'Mantener los controles visibles')) { Invoke-Button 'Imagen' }
    $null = Wait-Until 'Picture menu shows the saved check mark' { Selected (Named 'Mantener los controles visibles') }
    Save-PlayerControls 'pinned-menu'
    Windowed-Key 0x1b
    $null = Wait-Until 'closed the checked Picture menu' { -not (Named 'Mantener los controles visibles') }
    Move-PlayerPointer
    Leave-Player
    Start-Sleep -Milliseconds 4000
    if (-not (Read-PlayerControls).Bars) { throw 'Pinned controls disappeared during playback' }
    [void][SmokeWindow]::PostMessage($windowHandle,16,[IntPtr]::Zero,[IntPtr]::Zero)
    $script:windowHandle = $manager
    $null = Wait-Until 'the detached playback window closes' { [SmokeWindow]::FindTitle($app.Id,"$first · RustTorrent") -eq [IntPtr]::Zero }
    Stop-Library
    Start-Library
    Play-LibraryFile $series $first
    Move-PlayerPointer
    # Opening a file starts playback; the play icon can briefly appear while
    # the decoder is opening. Wait for its settled, playing state.
    $null = Wait-Until 'playing the reopened video' { Named 'Pausar (Espacio)' }
    Move-PlayerPointer
    Leave-Player
    Start-Sleep -Milliseconds 4000
    if (-not (Read-PlayerControls).Bars) { throw 'Reopening the player lost the pinned controls' }
    Invoke-Button 'Imagen'
    $null = Wait-Until 'the saved visibility preference remains checked after restarting RustTorrent' {
        Selected (Named 'Mantener los controles visibles')
    }
    Invoke-Button 'Mantener los controles visibles'
    if (Named 'Mantener los controles visibles') { Windowed-Key 0x1b }
    Move-PlayerPointer
    Leave-Player
    $null = Wait-ClearVideo 'unpinned'
    Move-PlayerPointer
    Library
    if ($idleFailures.Count) { throw ($idleFailures -join [Environment]::NewLine) }
}
