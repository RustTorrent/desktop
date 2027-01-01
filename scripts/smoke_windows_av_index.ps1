# Exercise the installed Windows player, on a private desktop and a paused torrent.
param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$case = Get-Content -Raw -Encoding UTF8 (Join-Path $Work 'case.json') | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero

function Read-AvPicture([string]$name) {
    $frame = Get-WindowBitmap
    try {
        if ($Capture -and $name) {
            $frame.Save((Join-Path $Work "av-$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        }
        # Sample the coloured FFmpeg testsrc2 pattern inside the picture, clear of
        # the controls. Its animated patches change hue as playback advances.
        $saturated = 0
        $pixels = [Collections.Generic.List[int]]::new()
        for ($y = 2; $y -lt 12; $y++) {
            for ($x = 1; $x -lt 20; $x++) {
                $colour = $frame.GetPixel([int]($frame.Width * $x / 20), [int]($frame.Height * $y / 14))
                if ([Math]::Max($colour.R, [Math]::Max($colour.G,$colour.B)) -
                    [Math]::Min($colour.R, [Math]::Min($colour.G,$colour.B)) -gt 90) { $saturated++ }
                $pixels.Add($colour.ToArgb())
            }
        }
        if ($saturated -ge 55) { return ,$pixels.ToArray() }
    } finally { $frame.Dispose() }
}

function Read-AvClock {
    $rail = Named 'Posición de reproducción'
    if ($rail) {
        $range = $rail.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current
        if ([Math]::Abs($range.Maximum - $case.duration) -le 40) { return [int]$range.Value }
    }
    return -1
}

function Read-AvCounter([string]$name) {
    # The 160x96 FFmpeg pattern prints the source frame number in orange. At
    # 11 seconds it reads 18, and at 23 seconds it reads 65 (66 was dropped).
    $frame = Get-WindowBitmap
    try {
        if ($name -and $Capture) {
            $frame.Save((Join-Path $Work "av-$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        }
        $scale = $frame.Width / 160
        $top = ($frame.Height - 96 * $scale) / 2
        $rows = foreach ($y in 22..31) {
            $row = ''
            foreach ($x in 84..98) {
                $pixel = $frame.GetPixel([int][Math]::Floor(($x+.5)*$scale), [int][Math]::Floor($top+($y+.5)*$scale))
                $row += if ($pixel.R -gt 145 -and $pixel.G -gt 60 -and $pixel.R -gt 1.3*$pixel.B) { '#' } else { '.' }
            }
            $row
        }
        return $rows -join ''
    } finally { $frame.Dispose() }
}

function Match-AvCounter([string]$actual, [string]$expected) {
    $different = 0
    for ($i=0; $i -lt $expected.Length; $i++) {
        if ($actual[$i] -ne $expected[$i]) { $different++ }
    }
    return $different -le 3
}

$code = 1
try {
    $launch = [Diagnostics.ProcessStartInfo]::new()
    $launch.FileName = $Application
    $launch.WorkingDirectory = Split-Path -LiteralPath $Application
    $launch.UseShellExecute = $false
    $launch.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($launch)
    $windowHandle = Wait-Until 'the native library' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 25, 960, 640, $true)
    Invoke-Button 'En pausa'
    Invoke-Button $case.title
    Invoke-Button 'Piezas'
    $null = Wait-Until $case.pieces { Named $case.pieces } 30
    Invoke-Button 'Archivos'
    Play-FileRow $case.file
    $first = Wait-Until 'decoded opening AVC picture and its clock' {
        $pixels = Read-AvPicture
        $clock = Read-AvClock
        if ($pixels -and $clock -ge 0) { @{ms=$clock; pixels=$pixels} }
    } 20
    $moving = Wait-Until 'the clock and colour pattern both advance' {
        $clock = Read-AvClock
        if ($clock -lt $first.ms + 650) { return }
        $pixels = Read-AvPicture
        if (-not $pixels) { return }
        $changed = 0
        for ($i=0; $i -lt $pixels.Length; $i++) {
            if ($pixels[$i] -ne $first.pixels[$i]) { $changed++ }
        }
        if ($changed -ge 12) { $clock }
    } 12
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'the decoded video pauses' { Named 'Reproducir (Espacio)' }
    $null = Read-AvPicture 'opening'
    Invoke-Button 'Imagen'
    Invoke-Button 'Estadísticas de reproducción'
    $startup = Wait-Until 'time to the first presented picture' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $i = [Array]::IndexOf($labels, 'Primer fotograma')
        if ($i -ge 0 -and $i+1 -lt $labels.Count -and $labels[$i+1] -match '^[\d.,]+\s*(ms|s)$') {
            $labels[$i+1]
        }
    }
    Invoke-Button 'Cerrar estadísticas'
    $null = Wait-Until 'closed playback statistics' { -not (Named 'Cerrar estadísticas') }
    Invoke-Button 'Pistas'
    $audio = Wait-Until 'the active AAC audio track in the player' {
        $track = (Controls) | Where-Object {
            $_.Current.ControlType -eq [Windows.Automation.ControlType]::RadioButton -and $_.Current.Name -match '\bAAC\b'
        } | Select-Object -First 1
        if (-not $track) { return }
        $pattern = $null
        if ($track.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) {
            if ($pattern.Current.IsSelected) { return $track.Current.Name }
        } elseif ($track.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
            if ($pattern.Current.ToggleState -eq [Windows.Automation.ToggleState]::On) { return $track.Current.Name }
        }
    }
    Invoke-Button 'Pistas'
    $null = Wait-Until 'the track menu closed' { -not (Named 'Añadir desde archivo…') }
    # Two 15x10 glyph masks sampled at source texel centres on the complete clip.
    $glyphs = @{
        23 = ('..##....######.','.##.....##.....','##......##.....','##......##.....','######..######.',
              '##...##......##','##...##......##','##...##......##','##...##.##...##','.#####...#####.') -join ''
        11 = ('...#.....#####.','..###...##...##','..###...##...##','...##...##...##','...##....#####.',
              '...##...##...#.','...##...##...##','...##...##...##','...##...##...#.','..####...#####.') -join ''
    }
    foreach ($target in 23, 11) {
        Seek-Timeline $target
        $null = Wait-Until "correct source counter on the paused picture at $target seconds" {
            (Read-AvClock) -eq $target * 1000 -and (Named 'Reproducir (Espacio)') -and
                (Match-AvCounter (Read-AvCounter) $glyphs[$target])
        } 18
        Start-Sleep -Milliseconds 700
        if ((Read-AvClock) -ne $target * 1000 -or -not (Match-AvCounter (Read-AvCounter "seek-$target") $glyphs[$target])) {
            throw "The paused picture or its clock did not settle at $target seconds"
        }
    }
    if ($case.missing_media) {
        Seek-Timeline 48
        $null = Wait-Until 'the unavailable media prevents a paused seek' {
            (Named 'Descarga en pausa') -and (Named 'Reanudar descarga')
        } 20
        if (Match-AvCounter (Read-AvCounter) $glyphs[23]) { throw 'Unverified 48 s picture presented' }
        Invoke-Button 'Imagen'
        Invoke-Button 'Estadísticas de reproducción'
        $requested = Wait-Until 'a pending read in the missing AVC keyframe piece' {
            $labels = @((Controls) | ForEach-Object { Label $_ })
            $i = [Array]::IndexOf($labels, 'Lectura pendiente')
            if ($i -ge 0 -and $i+1 -lt $labels.Count -and $labels[$i+1] -match '^(\d+) B$') {
                $offset = [long]$matches[1]
                if ($offset -ge $case.hole -and $offset -lt $case.end) { $offset }
            }
        }
        Start-Sleep -Milliseconds 700
        $null = Read-AvPicture 'missing-media'
        "The 48 s seek waited for media at byte $requested." | Set-Content (Join-Path $Work 'av-pending.txt')
        Invoke-Button 'Cerrar estadísticas'
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'manager after playback' { (Named 'Abrir torrent').Current.IsEnabled }
    Invoke-Button 'En pausa'
    $null = Wait-Until 'the film remains paused' { Named $case.title -Actionable }
    Invoke-Button 'Piezas'
    $null = Wait-Until $case.pieces { Named $case.pieces }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'The native application failed to close normally'
    }
    "First picture in $startup. Observed changing AVC pictures and clock $($first.ms)..$moving ms. Active audio: $audio. Source frames 65 and 18 at 23 s and 11 s. $($case.pieces)." |
        Set-Content (Join-Path $Work 'av-result.txt') -Encoding UTF8
    $code = 0
} catch {
    $why = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $null = Read-AvPicture 'failure'
            if (Named 'Imagen') {
                Invoke-Button 'Imagen' 4
                Invoke-Button 'Estadísticas de reproducción' 4
                $null = Wait-Until 'playback statistics' { Named 'Cerrar estadísticas' } 5
                # AccessKit exposes the panel before the native animation is drawn.
                Start-Sleep -Milliseconds 700
                $null = Read-AvPicture 'diagnostics'
            }
        } catch { $why += [Environment]::NewLine + $_ }
        try { $why += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $why | Set-Content (Join-Path $Work 'av-error.txt') -Encoding UTF8
    $why | Set-Content (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $code
