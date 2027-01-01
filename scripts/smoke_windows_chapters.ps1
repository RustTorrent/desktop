# Run by smoke_windows_chapters.py in an isolated native Windows desktop.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$CaptureTimeline, [switch]$Keyboard, [switch]$CaptureGuide)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$case = Get-Content -LiteralPath (Join-Path $Work 'fixture.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero

function Open-Chapters {
    $play = Wait-Until 'pause acknowledged' { Named 'Reproducir (Espacio)' }
    $play.SetFocus()
    $null = Wait-Until 'keyboard focus in the native player' { (Named 'Reproducir (Espacio)').Current.HasKeyboardFocus }
    Invoke-Modified 17 {
        [SelectionModifier]::ModifierEvent($windowHandle, 0x47, $true)
        try { $null = Wait-Until 'Ctrl+G opens the chapter picker' { Named 'Tiempo y capítulos' } }
        finally { [SelectionModifier]::ModifierEvent($windowHandle, 0x47, $false) }
    }
}

function Chapter-Row($at, $name) {
    (Controls) | Where-Object { $_.Current.Name -match ('^' + [regex]::Escape($at) + '\s+' + [regex]::Escape($name) + '$') } |
        Select-Object -First 1
}

function Check-Frame([int]$time, $colour) {
    $null = Wait-Until "paused decoded $colour scene at $time s" {
        (Playback-Time) -eq $time -and (Named 'Reproducir (Espacio)') -and (Frame-Colour) -eq $colour
    } 30
    Start-Sleep -Milliseconds 1100
    if ((Playback-Time) -ne $time -or -not (Named 'Reproducir (Espacio)') -or (Frame-Colour) -ne $colour) {
        throw "Seeking did not leave the decoded scene paused at $time s"
    }
}

function Activate-ChapterPlayer {
    # UI Automation can focus a widget while its hidden desktop still reports an
    # inactive window. Deliver the Win32 activation/focus sequence to this HWND.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x0086, [IntPtr]1, [IntPtr](-1))
    [void][SmokeWindow]::PostMessage($windowHandle, 0x0006, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x0007, [IntPtr]::Zero, [IntPtr]::Zero)
}

function Invoke-TimelineKey([int]$heldKey, [int]$timelineKey, [int]$targetSeconds) {
    $slider = Named 'Posición de reproducción'
    $slider.SetFocus()
    $null = Wait-Until 'focus on timeline' { (Named 'Posición de reproducción').Current.HasKeyboardFocus }
    Activate-ChapterPlayer
    $before = $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current.Value
    try {
        Invoke-Modified $heldKey {
            # The physical navigation keys carry the extended flag; the keypad
            # uses the same scan codes without it.
            $bits = ([int64][SmokeWindow]::MapVirtualKey($timelineKey, 0) -shl 16) -bor 0x01000001
            [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$timelineKey, [IntPtr]$bits)
            try {
                $null = Wait-Until "shortcut $heldKey+$timelineKey requests $targetSeconds seconds on the timeline" {
                    $range = (Named 'Posición de reproducción').GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
                    [Math]::Abs($range.Current.Value - $targetSeconds * 1000) -le 1
                } 6
            } finally {
                [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$timelineKey, [IntPtr]($bits -bor 0xc0000000L))
            }
        }
    } catch {
        $rail = Named 'Posición de reproducción'
        $range = $rail.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
        $after = $range.Current.Value
        $focused = $rail.Current.HasKeyboardFocus
        $range.SetValue($targetSeconds * 1000)
        Start-Sleep -Milliseconds 1400
        $reference = $range.Current.Value
        throw "Shortcut $heldKey+$timelineKey from $before ms ended at $after ms, expected $targetSeconds s. Rail focus $focused, direct seek $reference ms."
    }
}

function Check-ChapterList {
    $heading = (Named 'Capítulos').Current.BoundingRectangle
    $rows = @(Chapter-Row '0:57' 'El islote'; Chapter-Row '1:00' 'Cabo de Gata'; Chapter-Row '1:03' 'Bahía azul')
    if ($rows.Count -ne 3) { throw 'Expected both adjacent chapters around the current chapter' }
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client bounds' }
    $bitmap = Get-WindowBitmap
    try {
        # The red test frame makes the bottom edge of the dark native dialog observable.
        # The list ends inside its 16 px padding. UI Automation can also expose overscan rows.
        $first = $rows[0].Current.BoundingRectangle
        $x = [int]($first.Left - $origin.X - 8)
        $bottom = [int]($heading.Bottom - $origin.Y)
        while ($bottom -lt $bitmap.Height) {
            $pixel = $bitmap.GetPixel($x, $bottom)
            if ([int]$pixel.R - [int]$pixel.G -gt 28) { break }
            $bottom++
        }
        if ($bottom -eq $bitmap.Height) { throw 'Could not locate the native chapter dialog bottom' }
        foreach ($row in $rows) {
            $bounds = $row.Current.BoundingRectangle
            if ($bounds.Width -lt 150 -or $bounds.Height -lt 16 -or $bounds.Top -lt $heading.Bottom -or
                $bounds.Bottom - $origin.Y -gt $bottom - 12) {
                throw "Chapter row '$($row.Current.Name)' is clipped: $bounds, heading $heading, panel bottom $bottom"
            }
        }
        if ($Capture) { $bitmap.Save((Join-Path $Work 'chapters.png'), [Drawing.Imaging.ImageFormat]::Png) }
    } finally { $bitmap.Dispose() }
}

function Check-TimelineMarks([int]$time) {
    $slider = Named 'Posición de reproducción'
    $range = $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current
    if ($range.Maximum -ne 84000) { throw "Unexpected native duration $($range.Maximum)" }
    $bounds = $slider.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client bounds' }
    $inset = $bounds.Height / 2.5
    $x = [int][Math]::Round($bounds.Left - $origin.X + $inset + ($bounds.Width - 2*$inset) * $time / $range.Maximum)
    $y = [int][Math]::Round($bounds.Top - $origin.Y + $bounds.Height/2)
    $bitmap = Get-WindowBitmap
    try {
        $chapter = $false
        $bookmark = $false
        for ($dx = -4; $dx -le 4; $dx++) {
            for ($dy = 2; $dy -le 6; $dy++) {
                $upper = $bitmap.GetPixel($x + $dx, $y - $dy)
                $lower = $bitmap.GetPixel($x + $dx, $y + $dy)
                if ($upper.R -gt 100 -and [Math]::Abs([int]$upper.R - [int]$upper.B) -le 30) { $chapter = $true }
                if ($lower.R -gt 145 -and $lower.R -gt $lower.G + 40 -and $lower.G -gt $lower.B + 20) { $bookmark = $true }
            }
        }
        if (-not ($chapter -and $bookmark)) {
            throw "Missing native marks at ${time}ms around $x,$y (chapter=$chapter, saved scene=$bookmark)"
        }
        if ($CaptureTimeline) {
            $top = [int]($bounds.Top - $origin.Y - 6)
            $rect = [Drawing.Rectangle]::FromLTRB(0, $top, $bitmap.Width, $bitmap.Height)
            $bar = $bitmap.Clone($rect, $bitmap.PixelFormat)
            try { $bar.Save((Join-Path $Work 'timeline.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $bar.Dispose() }
        }
    } finally { $bitmap.Dispose() }
}

function Select-VisibleSceneMark {
    Activate-ChapterPlayer
    $slider = Named 'Posición de reproducción'
    $rect = $slider.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing timeline bounds' }
    $inset = $rect.Height / 2.5
    # Dársena and Canal de entrada share a single painted tick at this width.
    $x = [int][Math]::Round($rect.Left - $origin.X + $inset + ($rect.Width - 2 * $inset) * 24 / 84) + 1
    $y = [int][Math]::Round($rect.Top - $origin.Y + $rect.Height / 2) + 3
    $point = [IntPtr](($y -shl 16) -bor $x)
    foreach ($event in 0x0200, 0x0201, 0x0202) {
        [void][SmokeWindow]::PostMessage($windowHandle, $event, [IntPtr][int]($event -eq 0x0201), $point)
    }
    $null = Wait-Until 'the painted bookmark selects its own timestamp at 24000 ms' {
        (Named 'Posición de reproducción').GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current.Value -eq 24000
    } 6
    Check-Frame 24 'red'
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'private Windows library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 34, 30, 960, 655, $true)
    Play-LibraryFile $case.title $case.video
    $null = Wait-Until 'opening red video decoded' { (Playback-Time) -ge 1 -and (Frame-Colour) -eq 'red' } 30
    Invoke-Button 'Pausar (Espacio)'
    Seek-Timeline 61
    Check-Frame 61 'red'
    if ($Keyboard) {
        Invoke-TimelineKey 17 0x22 63
        Check-Frame 63 'blue'
        Invoke-TimelineKey 16 0x27 64
        Check-Frame 64 'blue'
        Invoke-TimelineKey 17 0x21 63
        Check-Frame 63 'blue'
        Invoke-TimelineKey 17 0x21 60
        Check-Frame 60 'red'
        Invoke-TimelineKey 16 0x25 59
        Check-Frame 59 'red'
        Seek-Timeline 61
        Check-Frame 61 'red'
    }
    Open-Chapters
    $null = Wait-Until 'embedded chapters present in the file' { Named 'Capítulos' }
    $null = Wait-Until 'current chapter 21 and next chapter visible without scrolling' {
        (Chapter-Row '1:00' 'Cabo de Gata') -and (Chapter-Row '1:03' 'Bahía azul') -and -not (Chapter-Row '0:00' 'Prólogo')
    } 6
    Check-ChapterList
    Invoke-Control 'next embedded chapter' { Chapter-Row '1:03' 'Bahía azul' }
    Check-Frame 63 'blue'
    $null = Wait-Until 'current chapter reported by the playback slider' {
        (Get-UiDescription $windowHandle 'Posición de reproducción') -like '*Bahía azul*'
    }
    Check-TimelineMarks 24000
    if ($Keyboard) {
        Select-VisibleSceneMark
        Open-Chapters
        Invoke-Button 'Escenas guardadas'
        Invoke-Button 'Ir a 0:24 · Canal de entrada'
        $null = Wait-Until 'list selects the second saved scene exactly seventy milliseconds later' {
            (Named 'Posición de reproducción').GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current.Value -eq 24070
        }
        Check-Frame 24 'red'
    }
    Open-Chapters
    Invoke-Button 'Escenas guardadas'
    Invoke-Button 'Ir a 0:24 · Dársena'
    Check-Frame 24 'red'
    $null = Wait-Until 'the exact saved time and coincident chapter are exposed by the slider' {
        $slider = Named 'Posición de reproducción'
        $range = $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current
        $range.Value -eq 24000 -and (Get-UiDescription $windowHandle 'Posición de reproducción') -like '*Marea baja*'
    }
    if ($CaptureGuide) {
        [void][SmokeWindow]::MoveWindow($windowHandle, 80, 40, 640, 390, $true)
        Invoke-Button 'Guía rápida (F1)'
        foreach ($hint in @('*mantén Mayús*', '*Ctrl+AvPág*')) {
            $null = Wait-Until "guide text $hint above its navigation" {
                $text = (Controls) | Where-Object { (Label $_) -like $hint } | Select-Object -First 1
                $next = Named 'Siguiente'
                $text -and $next -and $text.Current.BoundingRectangle.Height -gt 0 -and
                    $text.Current.BoundingRectangle.Bottom -le $next.Current.BoundingRectangle.Top -and -not $next.Current.IsOffscreen
            }
            if ($hint -eq '*mantén Mayús*') { Invoke-Button 'Siguiente' }
        }
        $bitmap = Get-WindowBitmap
        try { $bitmap.Save((Join-Path $Work 'guide.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $bitmap.Dispose() }
        Invoke-Button 'Cerrar guía'
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'back in native library' { (Named 'Abrir torrent').Current.IsEnabled }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not close normally'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
