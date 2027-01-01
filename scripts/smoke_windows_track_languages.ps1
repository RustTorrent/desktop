# Native player, independent desktop and temporary local torrents.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$Roles, [switch]$ManyTracks, [switch]$WindowedControls, [switch]$Replay, [switch]$SyncPanel)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$memory = 'Recordar idiomas para este torrent'
$series = 'Cuaderno de costa'
$other = 'Cartas del canal'
$first = '01 - Mareas.mkv'
$second = '02 - Corrientes.mkv'
$third = '03 - Bajamar.mkv'
$radio = [Windows.Automation.PropertyCondition]::new(
    [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::RadioButton)

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System.Drawing;
public static class CoastalFrame {
    public static bool Decoded(Bitmap image) {
        var p = image.GetPixel(image.Width / 2, image.Height / 2);
        return p.B > p.R + 20 && p.G > p.R + 8;
    }
    public static bool Cue(Bitmap image, bool green) {
        int ink = 0;
        for (int y = image.Height * 56 / 100; y < image.Height * 96 / 100; y += 2)
            for (int x = image.Width * 15 / 100; x < image.Width * 85 / 100; x += 3) {
                var p = image.GetPixel(x, y);
                bool match = green ? p.G > 110 && p.G > p.B + 42 && p.G > p.R + 45
                                   : p.R > 150 && p.B > 125 && p.R > p.G + 45 && p.B > p.G + 35;
                if (match && ++ink > 4) return true;
            }
        return false;
    }
    static double Luma(Color color) {
        return 0.2126 * Linear(color.R) + 0.7152 * Linear(color.G) + 0.0722 * Linear(color.B);
    }
    static double Linear(byte channel) {
        double c = channel / 255.0;
        return c <= 0.04045 ? c / 12.92 : System.Math.Pow((c + 0.055) / 1.055, 2.4);
    }
    public static bool ReadableLine(Bitmap image, Rectangle band) {
        return ReadableLine(image, band, 0);
    }
    public static bool ReadableLine(Bitmap image, Rectangle band, int minimumWidth) {
        var background = Luma(image.GetPixel(band.Right - 1, band.Top + band.Height / 2));
        int count = 0, left = band.Right, right = -1;
        for (int y = band.Top; y < band.Bottom; y++) {
            for (int x = band.Left; x < band.Right; x++) {
                var ink = Luma(image.GetPixel(x,y));
                if ((System.Math.Max(ink,background) + 0.05) / (System.Math.Min(ink,background) + 0.05) < 4.5) continue;
                left = System.Math.Min(left, x);
                right = System.Math.Max(right, x);
                if (++count >= 12 && right - left + 1 >= minimumWidth) return true;
            }
        }
        return false;
    }
}
'@

function Step([string]$message) {
    [IO.File]::WriteAllText((Join-Path $Work 'step.txt'), $message)
}

function PlayerRoot {
    $root = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    if ($root.Current.ProcessId -ne $app.Id) { throw 'Window owner changed' }
    return $root
}

# Match captions and text values in the provider. Retrieving every accessible
# property separately over COM is slow while decoded frames update the tree.
function Named($name) {
    $caption = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $name)
    $value = [Windows.Automation.PropertyCondition]::new([Windows.Automation.ValuePattern]::ValueProperty, $name)
    (PlayerRoot).FindFirst($descendants, [Windows.Automation.OrCondition]::new($caption, $value))
}

function Start-Library {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.RedirectStandardError = $true
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $script:app = [Diagnostics.Process]::Start($start)
    $script:stderr = $app.StandardError.ReadToEndAsync()
    $script:windowHandle = Wait-Until 'private library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
}

function Library {
    Step 'Returning to the transfer library'
    Close-Tracks
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'returned to the library' { Named 'Abrir torrent' }
}

function Stop-Library {
    if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not exit normally'
    }
}

function Open-Tracks {
    if (-not (Named 'Añadir desde archivo…')) {
        Invoke-Button 'Pistas'
        $null = Wait-Until 'embedded tracks menu' { Named 'Añadir desde archivo…' }
    }
}

function Close-Tracks {
    if (Named 'Añadir desde archivo…') {
        Invoke-Button 'Pistas'
        $null = Wait-Until 'closed tracks menu' { -not (Named 'Añadir desde archivo…') }
    }
}

function Track([string]$name) {
    (PlayerRoot).FindAll($descendants, $radio) | Where-Object { $_.Current.Name -like "*$name*" } | Select-Object -First 1
}

function Selected($node) {
    if (-not $node) { return $false }
    $pattern = $null
    if ($node.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) {
        return $pattern.Current.IsSelected
    }
    if ($node.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
        return $pattern.Current.ToggleState -eq [Windows.Automation.ToggleState]::On
    }
    throw "No selection state exposed for '$($node.Current.Name)'"
}

function Choose([string]$name) {
    Step "Selecting $name"
    Open-Tracks
    Invoke-Control "choose $name" { Track $name }
    # UIA returns as soon as the selection event is submitted. The next command
    # must open a new popup, after the previous one has actually closed.
    $null = Wait-Until "track menu closed after selecting $name" { -not (Named 'Añadir desde archivo…') }
}

function Wait-Tracks([string]$audio, [string]$subtitle) {
    Step "Reading selections for $audio / $subtitle"
    Open-Tracks
    $null = Wait-Until "selected track $audio and subtitle $subtitle" {
        $rows = (PlayerRoot).FindAll($descendants, $radio)
        $audioSelected = $false
        $subtitleSelected = -not $subtitle
        foreach ($row in $rows) {
            $title = $row.Current.Name
            if ($title -like "*$audio*") { $audioSelected = Selected $row }
            if ($subtitle -and $title -like "*$subtitle*") { $subtitleSelected = Selected $row }
        }
        $audioSelected -and $subtitleSelected
    } 25
}

function Wait-Memory([bool]$enabled) {
    Step "Checking per-torrent memory ($enabled)"
    Open-Tracks
    $null = Wait-Until "per-torrent memory set to $enabled" {
        $control = Named $memory
        $control -and (Selected $control) -eq $enabled
    }
}

function Wait-Cue([bool]$green) {
    Step "Checking the decoded subtitle pixels (green caption = $green)"
    Close-Tracks
    $null = Wait-Until "decoded video with green caption = $green" {
        $frame = Get-WindowBitmap
        try {
            return [CoastalFrame]::Decoded($frame) -and [CoastalFrame]::Cue($frame,$true) -eq $green
        } finally { $frame.Dispose() }
    } 24
}

function Wait-Playing([string]$file) {
    $null = Wait-Until "decoding $file" {
        if (-not (Named $file) -or -not (Named 'Pausar (Espacio)')) { return $false }
        $image = Get-WindowBitmap
        try { return [CoastalFrame]::Decoded($image) } finally { $image.Dispose() }
    } 35
}

function Save-TrackMenu {
    Open-Tracks
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Player closed' }
    # AccessKit can publish controls a frame before they appear on screen.
    $frame = Wait-Until 'painted track menu' {
        $bounds = (Named $memory).Current.BoundingRectangle
        $image = Get-WindowBitmap
        $painted = $false
        try {
            $left = [int]($bounds.Left - $origin.X + 2)
            $right = [int]($bounds.Right - $origin.X - 2)
            for ($y = [int]($bounds.Top - $origin.Y + 2); $y -lt $bounds.Bottom - $origin.Y - 2; $y += 2) {
                for ($x = $left; $x -lt $right; $x += 2) {
                    if ($image.GetPixel($x, $y).GetBrightness() -gt .65) {
                        $painted = $true
                        return $image
                    }
                }
            }
        } finally { if (-not $painted) { $image.Dispose() } }
    }
    try { $frame.Save((Join-Path $Work 'tracks.png'), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Next-Episode([string]$name) {
    Close-Tracks
    $scan = [SmokeWindow]::MapVirtualKey(0x22, 0)
    $down = 1 -bor ($scan -shl 16) -bor (1 -shl 24)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]0x22, [IntPtr]$down)) { throw 'Page Down failed' }
    Start-Sleep -Milliseconds 75
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]0x22, [IntPtr]($down -bor 0xc0000000))) {
        throw 'Page Down release failed'
    }
    $null = Wait-Until "next file $name" { (Named $name) -and (Named 'Pausar (Espacio)') } 30
}

function Test-Languages {
    Step 'Choosing Spanish audio and captions in the first episode'
    Play-LibraryFile $series $first
    Wait-Playing $first
    Wait-Tracks 'Harbour voices' ''
    Wait-Memory $false
    Step 'Enabling language memory'
    Invoke-Button $memory
    Wait-Memory $true
    Choose 'Voces del puerto'
    Choose 'Cartelas del puerto'
    Wait-Tracks 'Voces del puerto' 'Cartelas del puerto'
    Wait-Cue $true

    Step 'Checking the reordered tracks in the second episode'
    Next-Episode $second
    Wait-Tracks 'Voces del puerto' 'Cartelas del puerto'
    Wait-Cue $true
    if ($Capture) { Save-TrackMenu }
    Step 'Playing an episode with neither requested language'
    Next-Episode $third
    Wait-Tracks 'Voix du port' ''
    Library
    Stop-Library

    Step 'Checking preferences after a full restart'
    Start-Library
    Play-LibraryFile $series $second
    Wait-Tracks 'Voces del puerto' 'Cartelas del puerto'
    Wait-Memory $true
    Wait-Cue $true
    Choose 'Desactivados'
    Wait-Tracks 'Voces del puerto' 'Desactivados'
    Wait-Cue $false
    Library

    Step 'Opening the same media in another torrent'
    Play-LibraryFile $other $second
    Wait-Tracks 'Harbour voices' ''
    Wait-Memory $false
    Library
    Step 'Checking remembered subtitle off, then disabling language memory'
    Play-LibraryFile $series $first
    Wait-Tracks 'Voces del puerto' 'Desactivados'
    Wait-Cue $false
    Open-Tracks
    Invoke-Button $memory
    Wait-Memory $false
    Next-Episode $second
    Wait-Tracks 'Harbour voices' ''
    Library
}

function Selected-Names {
    $rows = (PlayerRoot).FindAll($descendants, $radio)
    foreach ($row in $rows) {
        if (Selected $row) { $row.Current.Name }
    }
}

function Test-NarrowTrackMenu {
    Step 'Checking focus and selection in a narrow player'
    $original = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$original)) { throw 'Player closed' }
    try {
        if (-not [SmokeWindow]::MoveWindow($windowHandle, 30, 30, 740, 580, $true)) { throw 'Player resize failed' }
        Wait-Tracks 'Voz guía - Audio description' 'Sonidos - SDH / Forced'
        $row = Track 'Voz guía - Audio description'
        $row.SetFocus()
        $null = Wait-Until 'selected Spanish audio and subtitle formats, with focus on the mono PCM row' {
            $voice = Track 'Voz guía - Audio description'
            $captions = Track 'Sonidos - SDH / Forced'
            if (-not $voice -or -not $captions -or -not $voice.Current.HasKeyboardFocus) { return }
            if (-not (Selected $voice) -or -not (Selected $captions)) { return }
            $bounds = $voice.Current.BoundingRectangle
            $window = (PlayerRoot).Current.BoundingRectangle
            $voice.Current.Name -ceq 'Voz guía - Audio description · Español · 1 canal · PCM U8' -and
                $captions.Current.Name -ceq 'Sonidos - SDH / Forced · Español · Subtítulos de texto' -and
                $bounds.Width -gt 0 -and $bounds.Height -gt 0 -and
                $bounds.Left -ge $window.Left -and $bounds.Right -le $window.Right -and
                $bounds.Top -ge $window.Top -and $bounds.Bottom -le $window.Bottom
        }
        if ($Capture) { Save-TrackMenu }
    } finally {
        Close-Tracks
        [void][SmokeWindow]::MoveWindow($windowHandle, $original.Left, $original.Top,
            $original.Right - $original.Left, $original.Bottom - $original.Top, $true)
    }
}

function Test-Roles {
    Step 'Measuring the default tracks before enabling memory'
    Play-LibraryFile $series $third
    Wait-Playing $third
    Wait-Tracks 'Diálogo del muelle' ''
    $defaults = Wait-Until 'both decoder defaults' {
        $selected = @(Selected-Names)
        if ($selected.Count -eq 2) { $selected -join ' | ' }
    }
    Library

    Play-LibraryFile $series $first
    Wait-Playing $first
    Wait-Tracks 'Sonido de sala' ''
    Wait-Memory $false
    Invoke-Button $memory
    Wait-Memory $true
    Close-Tracks
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'player paused' { Named 'Reproducir (Espacio)' }
    $frozen = Playback-Time
    if ($frozen -lt 0) { throw 'Paused playback clock unavailable' }
    Choose 'Narración - Audio-Description'
    Choose 'Ambiente - Forced SDH'
    Wait-Tracks 'Narración - Audio-Description' 'Ambiente - Forced SDH'
    Close-Tracks
    if (-not (Named 'Reproducir (Espacio)') -or (Playback-Time) -ne $frozen) {
        throw 'Choosing embedded tracks moved or resumed the paused episode'
    }
    Invoke-Button 'Reproducir (Espacio)'
    Wait-Cue $true

    Next-Episode $second
    Wait-Tracks 'Voz guía - Audio description' 'Sonidos - SDH / Forced'
    Wait-Cue $true
    Test-NarrowTrackMenu
    Next-Episode $third
    Wait-Tracks 'Diálogo del muelle' ''
    $null = Wait-Until "unchanged fallback tracks ($defaults)" { ((Selected-Names) -join ' | ') -eq $defaults }
    Library
    Stop-Library

    Step 'Restoring the selected roles after closing the application'
    Start-Library
    Play-LibraryFile $series $second
    Wait-Playing $second
    Wait-Memory $true
    Wait-Tracks 'Voz guía - Audio description' 'Sonidos - SDH / Forced'
    Wait-Cue $true
    Library
    Play-LibraryFile $other $second
    Wait-Playing $second
    Wait-Memory $false
    Wait-Tracks 'Mezcla original' ''
    Wait-Cue $false
    Library
}

$result = 1
try {
    Start-Library
    if ($SyncPanel) {
        . (Join-Path $PSScriptRoot 'smoke_windows_replay.ps1')
        . (Join-Path $PSScriptRoot 'smoke_windows_windowed_controls.ps1')
        . (Join-Path $PSScriptRoot 'smoke_windows_sync_panel.ps1')
        Test-SyncPanel
    } elseif ($Replay) {
        . (Join-Path $PSScriptRoot 'smoke_windows_replay.ps1')
        Test-Replay
    } elseif ($WindowedControls) {
        . (Join-Path $PSScriptRoot 'smoke_windows_windowed_controls.ps1')
        Test-WindowedControls
    } elseif ($ManyTracks) {
        . (Join-Path $PSScriptRoot 'smoke_windows_many_tracks.ps1')
        Test-ManyTracks
    } elseif ($Roles) { Test-Roles } else { Test-Languages }
    Stop-Library
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        if ($ManyTracks -and $Capture) {
            try { Save-ManyTracks '.failure' } catch {}
        }
        if ($WindowedControls -and $Capture) {
            try { Save-PlayerControls 'failure' } catch {}
        }
        if (($Replay -or $SyncPanel) -and $Capture) {
            try { Save-Replay 'failure' } catch {}
        }
        try { $details += [Environment]::NewLine + 'Selected tracks: ' + ((Selected-Names) -join ' | ') } catch {}
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
    if ($result) {
        if ($stderr -and $stderr.Wait(4000)) { $details += [Environment]::NewLine + $stderr.Result }
        $log = Join-Path $Work 'profile/diagnostics/debug.log'
        if (Test-Path -LiteralPath $log) { $details += [Environment]::NewLine + ((Get-Content $log -Tail 12) -join [Environment]::NewLine) }
        $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    }
}
exit $result
