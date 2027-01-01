# Both fixtures use the same HEVC chart and presentation timestamps for the first six seconds.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$MeasureFrames,
      [switch]$Partial, [switch]$VerifyFrameTimestamp)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$duration = 5916
if ($MeasureFrames) {
    $samples = Get-Content -Raw -LiteralPath (Join-Path $Work 'seek-samples.json') | ConvertFrom-Json
    $duration = $samples.duration
}

function Player-Control([string]$name) {
    # Let UI Automation find the control in one query. Reading every element's
    # name across processes can consume most of this six-second clip on CI.
    $window = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $name)
    return $window.FindFirst($descendants, $condition)
}

function Read-Clock {
    $slider = Player-Control 'Posición de reproducción'
    if ($slider) {
        $range = $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current
        if ($range.Maximum -eq $duration) { return [int]$range.Value }
    }
    return -1
}

function Read-Bars {
    $image = Get-WindowBitmap
    try {
        # The vertical bars repeat down the image. Some of the 46 pictures
        # are nearly gray, but every one spans at least six brightness bands.
        $levels = [int[]]::new(32)
        $bands = [Collections.Generic.HashSet[int]]::new()
        $upperY = [int]($image.Height * .40)
        $lowerY = [int]($image.Height * .60)
        for ($i = 0; $i -lt $levels.Length; $i++) {
            $x = [int]($image.Width * (.10 + .80 * $i / ($levels.Length - 1)))
            $a = $image.GetPixel($x, $upperY)
            $b = $image.GetPixel($x, $lowerY)
            if ([Math]::Abs([int]$a.R - $b.R) -gt 8 -or [Math]::Abs([int]$a.G - $b.G) -gt 8 -or
                [Math]::Abs([int]$a.B - $b.B) -gt 8) { return }
            $levels[$i] = ([int]$a.R + 2 * $a.G + $a.B) / 4
            $null = $bands.Add($levels[$i] -shr 5)
        }
        if ($bands.Count -ge 5) { return ,$levels }
    } finally { $image.Dispose() }
}

function Picture-Difference($first, $second) {
    $sum = 0
    for ($i = 0; $i -lt $first.Length; $i++) { $sum += [Math]::Abs($first[$i] - $second[$i]) }
    return $sum / $first.Length
}

function Read-FrameProfile($samples) {
    $image = Get-WindowBitmap
    try {
        # The 960 x 640 test window scales this chart to the full client width.
        # Use source texel centres and stay clear of controls and captions.
        $y = [int][Math]::Floor($image.Height / 2)
        $rgb = foreach ($column in $samples.columns) {
            $x = [int][Math]::Floor(($column + .5) * $image.Width / $samples.width)
            $pixel = $image.GetPixel($x, $y)
            $pixel.R; $pixel.G; $pixel.B
        }
        return ,([byte[]]$rgb)
    } finally { $image.Dispose() }
}

function Check-Pause([int]$expected = -1, $samples = $null, $wanted = $null) {
    $state = @{ Time=-1; Bars=$null; Held=[Diagnostics.Stopwatch]::StartNew() }
    $elapsed = [Diagnostics.Stopwatch]::StartNew()
    return Wait-Until "a stable decoded picture and paused clock (target $expected ms)" {
        $time = Read-Clock
        if ($time -lt 0 -or ($expected -ge 0 -and $time -ne $expected) -or -not (Player-Control 'Reproducir (Espacio)')) {
            $state.Bars = $null
            return
        }
        if ($samples) { $image = Read-FrameProfile $samples } else { $image = Read-Bars }
        if (-not $image) { $state.Bars = $null; return }
        # A pause can finish presenting an already queued picture. Start the
        # stability interval at the last actual clock or decoded image change.
        if ($time -ne $state.Time -or -not $state.Bars -or (Picture-Difference $state.Bars $image) -gt 1) {
            $state.Time = $time
            $state.Bars = $image
            $state.Held.Restart()
        } elseif ($state.Held.ElapsedMilliseconds -ge 650 -and
                  (-not $samples -or (Picture-Difference $wanted $image) -le $samples.tolerance -or
                   $elapsed.ElapsedMilliseconds -ge 2500)) {
            # A native seek can display a stable provisional picture while the
            # verified preview is decoding. Record the settled RGB profile.
            [PSCustomObject]@{Time=$time; Bars=$image}
        }
    } 7
}

function Save-PausedPicture {
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work 'paused.png'), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Check-FrameTimestamp($expected) {
    Invoke-Button 'Imagen'
    Invoke-Button 'Estadísticas de reproducción'
    $null = Wait-Until 'statistics reflect the source timestamp of the current picture' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        if ($labels -notcontains 'Fotogramas recibidos') { return $false }
        $index = [Array]::IndexOf($labels, 'PTS del fotograma')
        if ($null -eq $expected) { return $index -eq -1 }
        return $index -ge 0 -and $index + 1 -lt $labels.Count -and $labels[$index + 1] -eq "$expected ms"
    } 6
    Invoke-Button 'Cerrar estadísticas'
    $null = Wait-Until 'statistics panel closed' { -not (Player-Control 'Cerrar estadísticas') }
}

function Measure-PausedFrames {
    foreach ($target in $samples.targets) {
        $ms = $target.ms
        $null = Wait-Until "seek to $ms ms using the playback slider" {
            $slider = Player-Control 'Posición de reproducción'
            if (-not $slider -or -not $slider.Current.IsEnabled) { return $false }
            if (-not $slider.Current.HasKeyboardFocus) { $slider.SetFocus(); return $false }
            $range = $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
            $range.SetValue($ms)
            return $true
        }
        $paused = Check-Pause $ms $samples ([Convert]::FromBase64String($target.rgb))
        "$($paused.Time) $([Convert]::ToBase64String($paused.Bars))" |
            Add-Content -LiteralPath (Join-Path $Work 'seek-pictures.txt') -Encoding ASCII
        if ($Capture -and $ms -eq 4000) { Save-PausedPicture }
    }
    if ($VerifyFrameTimestamp) {
        Check-FrameTimestamp $samples.targets[-1].pts
    }
}

function Measure-ResumedFrames {
    $pattern = Wait-Until 'enabled native Resume action' {
        $button = Player-Control 'Reproducir (Espacio)'
        if ($button -and $button.Current.IsEnabled) { $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern) }
    }
    # The provider can take seconds to acknowledge Invoke. Capture the first
    # displayed frames concurrently with the actual accessible button action.
    $invoke = [Delegate]::CreateDelegate([Action], $pattern, 'Invoke')
    $rows = [Collections.Generic.List[string]]::new()
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $activation = [Threading.Tasks.Task]::Run([Action]$invoke)
    # Keep the initial readings even when the provider takes time to dispatch
    # Invoke. Once playback starts, sample two seconds of actual media time.
    $finishAt = $samples.targets[-1].ms + 2000
    do {
        $time = Read-Clock
        $profile = Read-FrameProfile $samples
        $rows.Add("$time $([Convert]::ToBase64String($profile))")
        Start-Sleep -Milliseconds 25
    } while ($time -lt $finishAt -and $watch.ElapsedMilliseconds -lt 10000)
    if (-not $activation.Wait(5000)) { throw 'The native Resume action did not return' }
    $rows | Set-Content -LiteralPath (Join-Path $Work 'resume-pictures.txt') -Encoding ASCII
    if ($VerifyFrameTimestamp) { Check-FrameTimestamp $null }
}

$code = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'restored Windows library' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 24, 960, 640, $true)) { throw 'Could not position the test window' }
    if ($Partial) {
        $pieceLabel = "$($samples.verified_pieces) de $($samples.total_pieces) piezas verificadas"
        Invoke-Button 'Carta HEVC' 35
        Invoke-Button 'Piezas'
        $null = Wait-Until "initial verified piece count ($pieceLabel)" { Named $pieceLabel } 25
        Invoke-Button 'Archivos'
        Play-FileRow 'Barras.mkv'
    } else {
        Play-LibraryFile 'Carta HEVC' 'Barras.mkv'
    }
    $readings = @{First=$null; FirstMs=-1; LastMs=-1; Motion=$false}
    $null = Wait-Until 'clock progression and moving HEVC bars before the end of the file' {
        $time = Read-Clock
        if ($time -ge $duration) {
            throw "Reached EOF before observing ordinary clock progression. Pre-EOF range $($readings.FirstMs)..$($readings.LastMs) ms, picture changed: $($readings.Motion)"
        }
        if ($time -lt 0) { return }
        if ($readings.FirstMs -lt 0) { $readings.FirstMs = $time }
        $readings.LastMs = $time
        $picture = Read-Bars
        if (-not $picture) { return }
        if (-not $readings.First) { $readings.First = $picture }
        if ((Picture-Difference $readings.First $picture) -gt 10) { $readings.Motion = $true }
        $readings.Motion -and $time -ge ($readings.FirstMs + 180)
    } 20
    Invoke-Control 'Pausar (Espacio)' { Player-Control 'Pausar (Espacio)' }
    $paused = Check-Pause
    if ($Partial) {
        Measure-PausedFrames
        Measure-ResumedFrames
        Invoke-Button 'Volver a transferencias (Esc)'
        Invoke-Button 'Piezas'
        $null = Wait-Until "the same verified piece count after playback ($pieceLabel)" { Named $pieceLabel } 15
        $report = "The transfer showed $($samples.verified_pieces) of $($samples.total_pieces) verified pieces before and after the player seeks."
    } else {
        Seek-Timeline 4
        $late = Check-Pause 4000
        if ($Capture -and -not $MeasureFrames) { Save-PausedPicture }
        # The two sections have distinct luminance ramps even for adjacent pictures.
        Seek-Timeline 1
        $early = Check-Pause 1000
        if ((Picture-Difference $early.Bars $late.Bars) -lt 10) { throw 'The two paused seek targets displayed the same chart' }
        if ($MeasureFrames) { Measure-PausedFrames }
        Invoke-Control 'Reproducir (Espacio)' { Player-Control 'Reproducir (Espacio)' }
        $advanced = Wait-Until 'resumed native clock between the seek and EOF' {
            $time = Read-Clock
            if ($time -gt 1200 -and $time -lt $duration -and (Player-Control 'Pausar (Espacio)')) { $time }
        } 12
        $null = Wait-Until 'ended transport, complete clock and final decoded picture' {
            (Player-Control 'Volver a reproducir (Espacio)') -and (Read-Clock) -eq $duration -and (Read-Bars)
        } 12
        $report = "Observed moving HEVC pictures at $($readings.FirstMs)..$($readings.LastMs) ms, stable pause at $($paused.Time) ms, distinct paused pictures at 4000 and 1000 ms, resumed at $advanced ms and ended at $duration ms."
    }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'RustTorrent did not close normally' }
    $report | Set-Content -LiteralPath (Join-Path $Work 'result.txt') -Encoding UTF8
    $code = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += "`nObserved $($readings.FirstMs)..$($readings.LastMs) ms before pause, current slider $(Read-Clock) ms." } catch {}
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally { if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() } }
exit $code
