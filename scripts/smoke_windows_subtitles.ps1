# Windows UI Automation worker on its own unshown desktop and temporary profile.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$CaptureCue, [switch]$CaptureWait,
      [switch]$PausedOnly, [switch]$Editions, [switch]$ExternalReplay)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

public static class SubtitleFrame {
    public static int CueLines(Bitmap frame, bool french) {
        var rect = new Rectangle(frame.Width / 7, frame.Height / 2, frame.Width * 5 / 7, frame.Height * 45 / 100);
        var image = frame.LockBits(rect, ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
        try {
            var row = new byte[rect.Width * 4];
            int bands = 0, previous = -100;
            for (int y = 0; y < rect.Height; y++) {
                Marshal.Copy(IntPtr.Add(image.Scan0, y * image.Stride), row, 0, row.Length);
                int count = 0;
                for (int x = 0; x < row.Length; x += 4) {
                    int b = row[x], g = row[x + 1], r = row[x + 2];
                    bool ink = french
                        ? r > 135 && b > 135 && r > g + 38 && b > g + 50
                        : g > 115 && g > r + 35 && g > b + 28;
                    if (ink) count++;
                }
                if (count < Math.Max(4, frame.Width / 175)) continue;
                // Upscaling separates descenders from the body of a line by
                // several pixels. The gap between distinct cues is larger.
                if (y - previous > Math.Max(2, frame.Height / 140)) bands++;
                previous = y;
            }
            return bands;
        } finally { frame.UnlockBits(image); }
    }
}
'@

function Open-Picker {
    Invoke-Button 'Pistas'
    Invoke-Button 'Subtítulos del torrent…'
    $null = Wait-Until 'torrent subtitle picker' { (Named 'Subtítulos del torrent') -and (Named 'Cerrar') }
}

function Play-Episode([string]$name) {
    if ($PausedOnly -or $Editions -or $ExternalReplay) { Invoke-Button 'Todas' } else { Invoke-Button 'Completadas' }
    Invoke-Button $case.title 40
    Invoke-Button 'Archivos'
    if (-not (Named $name)) { Invoke-Button 'Videos' }
    Play-FileRow $name
}

function Close-Picker {
    # The native window caption also has a "Cerrar" button. The modal's
    # footer is below its heading and the Win32 caption is above it.
    Invoke-Control 'close the subtitle picker' {
        $title = (Named 'Subtítulos del torrent').Current.BoundingRectangle
        $buttons = @((Controls) | Where-Object { $_.Current.Name -ceq 'Cerrar' })
        $global:closeDiagnostic = "Title=$title, close candidates=" + (($buttons | ForEach-Object {
            $_.Current.ClassName + ' ' + $_.Current.AutomationId + ' ' + $_.Current.BoundingRectangle.ToString()
        }) -join ' / ')
        $buttons | Where-Object {
            $_.Current.Name -ceq 'Cerrar' -and $_.Current.BoundingRectangle.Top -gt $title.Bottom
        } | Select-Object -First 1
    }
    $null = Wait-Until 'subtitle picker closed' { -not (Named 'Subtítulos del torrent') }
}

function Wait-State($name, $state) {
    $null = Wait-Until "'$name' in state '$state'" {
        (Get-UiDescription $windowHandle $name -Focusable).Contains($state)
    } 25
}

function Check-Wait([string]$status) {
    $countText = "$($case.verified) de $($case.total) bytes verificados"
    $null = Wait-Until 'verified bytes match the on-disk subtitle prefix while its final piece is withheld' {
        (Named $countText) -and (Named $status) -and (Named 'Cancelar espera').Current.IsEnabled
    }
    if ((Get-UiDescription $windowHandle $case.missing -Focusable).Contains('En uso')) {
        throw 'The incomplete subtitle was handed to the decoder before its final piece arrived'
    }
    if ($CaptureWait) { Save-Picker 'wait.png' $countText }
}

function Quit-Player {
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'back in the library' { (Named 'Abrir torrent').Current.IsEnabled }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Library did not exit normally' }
}

function Wait-Cue([int]$green, [int]$purple = 0, [switch]$Save) {
    $bitmap = Wait-Until "$green Spanish and $purple French subtitle lines in the decoded video" {
        $frame = Get-WindowBitmap
        $matched = $false
        try {
            $gotGreen = [SubtitleFrame]::CueLines($frame, $false)
            $gotPurple = [SubtitleFrame]::CueLines($frame, $true)
            $script:lastReading = "Decoded frame: $gotGreen green bands and $gotPurple magenta bands."
            $matched = $gotGreen -eq $green -and $gotPurple -eq $purple
            if ($matched) { return $frame }
        } finally { if (-not $matched) { $frame.Dispose() } }
    } 25
    try {
        if ($Save) { $bitmap.Save((Join-Path $Work 'cue.png'), [Drawing.Imaging.ImageFormat]::Png) }
    } finally { $bitmap.Dispose() }
}

function Text-Painted($frame, $bounds, $origin) {
    # A menu can update the UIA tree one frame before PrintWindow catches up.
    # Look for legible foreground and background in the expected label area.
    $low = 1.
    $high = 0.
    for ($y = [int]($bounds.Top - $origin.Y + 2); $y -lt [int]($bounds.Bottom - $origin.Y - 2); $y += 2) {
        for ($x = [int]($bounds.Left - $origin.X + 3); $x -lt [int]($bounds.Right - $origin.X - 3); $x += 2) {
            $light = $frame.GetPixel($x, $y).GetBrightness()
            $low = [Math]::Min($light, $low)
            $high = [Math]::Max($light, $high)
            if ($high - $low -gt .36) { return $true }
        }
    }
    return $false
}

function Save-Picker([string]$filename = 'picker.png', [string]$detail = $case.english) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Window closed' }
    $title = (Named 'Subtítulos del torrent').Current.BoundingRectangle
    $candidate = (Named $detail).Current.BoundingRectangle
    $image = Wait-Until 'painted picker heading and subtitle rows' {
        $frame = Get-WindowBitmap
        $matched = $false
        try {
            $matched = (Text-Painted $frame $title $origin) -and (Text-Painted $frame $candidate $origin)
            if ($matched) { return $frame }
        } finally { if (-not $matched) { $frame.Dispose() } }
    }
    try { $image.Save((Join-Path $Work $filename), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Confirm-Edition([string]$expected) {
    Open-Picker
    foreach ($path in $case.spanish, $case.french, $case.tie) {
        Wait-State $path 'Listo'
        $suggested = (Get-UiDescription $windowHandle $path -Focusable).Contains('Para este archivo')
        if ($suggested -ne ($path -ceq $expected)) { throw "Wrong subtitle recommendation for $path" }
    }
    $first = (Named $expected -Actionable).Current.BoundingRectangle
    foreach ($path in $case.spanish, $case.french, $case.tie) {
        $bounds = (Named $path -Actionable).Current.BoundingRectangle
        if ($bounds.IsEmpty -or $bounds.Top -lt $first.Top) { throw "Expected $expected above $path" }
    }
}

function Test-Editions {
    Confirm-Edition $case.french
    if ($Capture) { Save-Picker 'picker.png' $case.spanish }
    Invoke-Button $case.spanish
    Wait-State $case.spanish 'En uso'
    Close-Picker
    Wait-Cue 2 -Save:$CaptureCue
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'back in the library' { (Named 'Abrir torrent').Current.IsEnabled }
    Play-Episode $case.secondVideo
    $null = Wait-Until 'playing the brown edition' {
        if (-not (Named 'Pausar (Espacio)')) { return $false }
        $frame = Get-WindowBitmap
        try {
            $p = $frame.GetPixel([int]($frame.Width / 2), [int]($frame.Height / 2))
            return $p.R -gt 70 -and $p.R -gt $p.G + 12 -and $p.G -gt $p.B + 12
        } finally { $frame.Dispose() }
    } 40
    Wait-Cue 0
    Confirm-Edition $case.spanish
    if ($Capture) { Save-Picker 'owner.png' $case.spanish }
    Close-Picker
    Quit-Player
}

function Add-LocalCaption([string]$path) {
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused before selecting a file' { Named 'Reproducir (Espacio)' }
    Invoke-Button 'Pistas'
    Invoke-Button 'Añadir desde archivo…'
    # Address only the filename field in this process's dialog. Do not read
    # the folder listing or capture any frame while the shell picker is open.
    $picker = Wait-Until 'native subtitle picker' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'Añadir subtítulos')
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 25
    Set-SmokePickerName $picker $path
    if (-not [SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]1, [IntPtr]::Zero)) {
        throw 'Could not accept the temporary subtitle file'
    }
    $null = Wait-Until 'closed native subtitle picker' {
        [SmokeWindow]::FindTitle($app.Id, 'Añadir subtítulos') -eq [IntPtr]::Zero
    }
    Invoke-Button 'Reproducir (Espacio)'
}

function Test-ExternalReplay {
    . (Join-Path $PSScriptRoot 'smoke_windows_file_picker.ps1')
    Add-LocalCaption (Join-Path $Work 'first/caption.srt')
    Wait-Cue 2
    $active = Join-Path $Work 'second/caption.srt'
    Add-LocalCaption $active
    Wait-Cue 0 1
    $replay = 'Volver a reproducir (Espacio)'
    $null = Wait-Until 'natural end with the second subtitle selected' { Named $replay } 30
    # The end event can precede the release of libVLC's Windows file handle.
    $null = Wait-Until 'moving only the second subtitle after playback' {
        try {
            [IO.File]::Move($active, (Join-Path $Work 'second/moved.srt'))
            return $true
        } catch [IO.IOException] {
            if (($_.Exception.HResult -band 0xffff) -ne 32) { throw }
        }
    }
    Invoke-Button $replay
    $notice = 'El archivo de subtítulos ya no está disponible.'
    $null = Wait-Until 'playing again with a dismissible missing-subtitle notice' {
        (Named $notice) -and (Named 'Cerrar aviso').Current.IsEnabled -and (Named 'Pausar (Espacio)')
    }
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Player closed' }
    # The orange scene starts five seconds into the replay, after the native
    # catalogue has settled. A black opening frame cannot satisfy this check.
    $null = Wait-Until 'painted private notice above the second scene without either cue' {
        $bounds = (Named $notice).Current.BoundingRectangle
        if (-not $bounds -or $bounds.IsEmpty) { return }
        $frame = Get-WindowBitmap
        try {
            $p = $frame.GetPixel([int]($frame.Width / 2), [int]($frame.Height / 2))
            if ($p.R -lt 80 -or $p.R -le $p.G + 15 -or $p.G -le $p.B + 15) { return }
            if (-not (Text-Painted $frame $bounds $origin)) { return }
            if ([SubtitleFrame]::CueLines($frame, $true) -or [SubtitleFrame]::CueLines($frame, $false)) {
                throw 'A different subtitle took over after replay'
            }
            if ($Capture) { $frame.Save((Join-Path $Work 'notice.png'), [Drawing.Imaging.ImageFormat]::Png) }
            return $true
        } finally { $frame.Dispose() }
    }
    Invoke-Button 'Cerrar aviso'
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'notice dismissed and replay paused' {
        -not (Named $notice) -and (Named 'Reproducir (Espacio)')
    }
    Invoke-Button 'Pistas'
    Invoke-Control 'manually select the only remaining track with subtitles initially off' {
        # The generated AVI has no embedded audio or subtitle tracks.
        $rows = @((Controls) | Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::RadioButton })
        if ($rows.Count -ne 2 -or $rows[0].Current.Name -cne 'Desactivados') { return }
        $state = $null
        if ($rows[0].TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$state)) {
            if (-not $state.Current.IsSelected) { throw 'Off was not selected' }
        } elseif ($rows[0].TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$state)) {
            if ($state.Current.ToggleState -ne [Windows.Automation.ToggleState]::On) { throw 'Off was not selected' }
        }
        return $rows[1]
    }
    $null = Wait-Until 'track menu closed' { -not (Named 'Añadir desde archivo…') }
    Invoke-Button 'Reproducir (Espacio)'
    Wait-Cue 2 -Save:$CaptureCue
    Quit-Player
}

function Loaded-Subtitle {
    $tracks = @()
    $inTracks = $false
    foreach ($node in (Controls)) {
        $name = $node.Current.Name
        if ($name -ceq 'Desactivados') { $inTracks = $true; continue }
        if (-not $inTracks) { continue }
        if ($name -ceq 'Subtítulos del torrent…') { break }
        if ($name) { $tracks += $node }
    }
    if ($tracks.Count -ne 1) { return $false }
    $track = $tracks[0]
    $pattern = $null
    if ($track.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) {
        return $pattern.Current.IsSelected
    }
    if ($track.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
        return $pattern.Current.ToggleState -eq [Windows.Automation.ToggleState]::On
    }
    # Some backends expose only Invoke. The earlier two rendered lines and
    # their disappearance after disabling below verify which track was active.
    return $track.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.RedirectStandardError = $true
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $stderr = $app.StandardError.ReadToEndAsync()
    $windowHandle = Wait-Until 'private library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    if ($ExternalReplay) {
        # Letterbox the wide picture so the transport leaves both cues clear.
        [void][SmokeWindow]::MoveWindow($windowHandle, 24, 20, 1024, 768, $true)
    }
    Play-Episode $case.video
    $null = Wait-Until 'playing the uniform blue episode' {
        if (-not (Named 'Pausar (Espacio)')) { return $false }
        $frame = Get-WindowBitmap
        try {
            $p = $frame.GetPixel([int]($frame.Width / 2), [int]($frame.Height / 2))
            return $p.B -gt 60 -and $p.B -gt $p.G + 12 -and $p.G -gt $p.R + 12
        } finally { $frame.Dispose() }
    } 40
    Wait-Cue 0
    if ($ExternalReplay) {
        Test-ExternalReplay
        $result = 0
        return
    }
    if ($Editions) {
        Test-Editions
        $result = 0
        return
    }
    Open-Picker
    foreach ($name in $case.spanish, $case.english, $case.other, $case.homonym) { Wait-State $name 'Listo' }
    Wait-State $case.missing 'Omitido'
    Wait-State $case.spanish 'Para este archivo'
    Wait-State $case.english 'Para este archivo'
    Wait-State $case.missing 'Para este archivo'
    foreach ($unrelated in $case.other, $case.homonym) {
        if ((Get-UiDescription $windowHandle $unrelated -Focusable).Contains('Para este archivo')) {
            throw "Unrelated file suggested for season one: $unrelated"
        }
    }
    Close-Picker
    Wait-Cue 0
    Open-Picker
    Invoke-Button $case.spanish
    Wait-State $case.spanish 'En uso'
    foreach ($name in $case.english, $case.other, $case.homonym, $case.missing) {
        if ((Get-UiDescription $windowHandle $name -Focusable).Contains('En uso')) {
            throw 'An unrequested subtitle was marked active'
        }
    }
    if ($Capture) { Save-Picker }
    Close-Picker
    Wait-Cue 2 -Save:$CaptureCue
    Open-Picker
    Wait-State $case.spanish 'En uso'
    Wait-State $case.missing 'Omitido'
    Invoke-Button $case.missing
    $null = Wait-Until 'explicit action to include an omitted subtitle' { (Named 'Incluir y usar').Current.IsEnabled }
    [IO.File]::WriteAllText((Join-Path $Work 'selected-omitted'), '')
    $null = Wait-Until 'no implicit change to the saved file selection' {
        Test-Path -LiteralPath (Join-Path $Work 'checked-omitted')
    }
    Invoke-Button 'Incluir y usar'
    $null = Wait-Until 'cancellable wait for the missing subtitle' { (Named 'Cancelar espera').Current.IsEnabled }
    if ($PausedOnly) { Check-Wait 'Descarga en pausa' }
    Invoke-Button 'Cancelar espera'
    $null = Wait-Until 'cancelled subtitle attachment' { -not (Named 'Cancelar espera') }
    Wait-State $case.spanish 'En uso'
    Close-Picker
    Wait-Cue 2
    if ($PausedOnly) {
        Quit-Player
        $result = 0
        return
    }
    Invoke-Button 'Pistas'
    $null = Wait-Until 'exactly one loaded and selected native subtitle track' { Loaded-Subtitle }
    Invoke-Button 'Desactivados'
    Wait-Cue 0
    Open-Picker
    Wait-State $case.missing 'Incompleto'
    Invoke-Button $case.missing
    Wait-State $case.missing 'En espera'
    Check-Wait 'Esperando piezas del torrent'
    [IO.File]::WriteAllText((Join-Path $Work 'waiting-for-piece'), '')
    $null = Wait-Until 'automatic activation after the local peer sends the missing piece' {
        (Get-UiDescription $windowHandle $case.missing -Focusable).Contains('En uso')
    } 60
    Close-Picker
    Wait-Cue 0 1
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'back in the library' { (Named 'Abrir torrent').Current.IsEnabled }
    Play-Episode $case.secondVideo
    $null = Wait-Until 'second episode playing' { Named 'Pausar (Espacio)' }
    Open-Picker
    Wait-State $case.other 'Para este archivo'
    foreach ($unrelated in $case.english, $case.spanish, $case.missing) {
        Wait-State $unrelated 'Listo'
        if ((Get-UiDescription $windowHandle $unrelated -Focusable).Contains('Para este archivo')) {
            throw "Subtitle from the first season was recommended for the second: $unrelated"
        }
    }
    if ((Get-UiDescription $windowHandle $case.other -Focusable).Contains('En uso')) {
        throw 'Opening the next episode automatically attached an external subtitle'
    }
    Close-Picker
    Quit-Player
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    $details += [Environment]::NewLine + $global:closeDiagnostic + [Environment]::NewLine + $script:lastReading
    if (-not $ExternalReplay -and $app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero -and
        [SmokeWindow]::Find($app.Id) -eq $windowHandle) {
        if ($CaptureCue -or ($Editions -and $Capture)) {
            try {
                $failure = Get-WindowBitmap
                try { $failure.Save((Join-Path $Work 'failure.png'), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $failure.Dispose() }
            } catch {}
        }
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        foreach ($name in $case.spanish, $case.missing, $case.homonym) {
            try { $details += [Environment]::NewLine + $name + ' => ' + (Get-UiDescription $windowHandle $name -Focusable) } catch {}
        }
    }
} finally {
    if ($result -and $app -and -not $app.HasExited -and [SmokeWindow]::Find($app.Id) -eq [IntPtr]::Zero) {
        [void]$app.WaitForExit(7000)
    }
    if ($result -and $app -and $app.HasExited) { $details += " (RustTorrent exit code $($app.ExitCode))" }
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
    if ($result) {
        if (-not $ExternalReplay -and $stderr -and $stderr.Wait(5000)) { $details += [Environment]::NewLine + $stderr.Result }
        $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    }
}
exit $result
