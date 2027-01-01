# Observe the local AVI in the same native window used by the seek tests.
function Read-OpeningStatistic {
    if (-not (Named 'Primer fotograma')) { return }
    foreach ($node in (Controls)) {
        $value = [string](Label $node)
        $elapsed = [regex]::Match($value, '^([0-9]+) ms$')
        if (-not $elapsed.Success) { continue }
        $detail = $node.Current.HelpText
        if (-not $detail) { $detail = Get-UiDescription $windowHandle $value }
        $request = [regex]::Match([string]$detail, '^Primera solicitud de datos a los ([0-9]+) ms\.$')
        if ($request.Success) {
            return @{requestMs=[int64]$request.Groups[1].Value; decoderMs=[int64]$elapsed.Groups[1].Value}
        }
    }
}

function Test-PictureStartup([Diagnostics.Stopwatch]$activation) {
    $null = Wait-Until 'first visible red frame from the verified intro' { (Frame-Colour) -eq 'red' } 25
    $first = $activation.ElapsedMilliseconds
    $initialMarker = Wait-Until 'green marker inside the first red scene' { Green-FrameMarker }
    $null = Wait-Until "visible motion after first frame at ${first} ms" {
        $marker = Green-FrameMarker
        $marker -and [Math]::Abs($marker - $initialMarker) -gt 2
    } 10
    $motion = $activation.ElapsedMilliseconds
    if ($RequireClock) {
        $clock = Wait-Until "advancing clock after first frame at ${first} ms and visible motion at ${motion} ms" {
            $time = Playback-Time
            if ($time -gt 0 -and (Frame-Colour) -eq 'red') { $time }
        } 10
    } else {
        # A short playable prefix can present distinct frames before libVLC
        # publishes a whole-second clock sample.
        $clock = Playback-Time
        if ($clock -lt 0) { throw 'Missing native playback clock' }
    }
    $report = @{firstFrameMs=$first; motionMs=$motion; clockMs=$activation.ElapsedMilliseconds; clock=$clock}
    if ($StartupDiagnostics) {
        Invoke-Button 'Imagen'
        Invoke-Button 'Estadísticas de reproducción'
        $timings = Wait-Until 'initial request and decoded frame in native statistics' { Read-OpeningStatistic }
        if ($timings.requestMs -gt $timings.decoderMs -or $timings.decoderMs -gt $first) {
            throw "Unexpected opening times: GET $($timings.requestMs), decoded $($timings.decoderMs), on screen $first"
        }
        $report += $timings
    }
    if ($CaptureFrames) { $null = Frame-Colour (Join-Path $Work 'first-picture.png') }
    return $report
}
