# UI worker launched by smoke_windows_seek.py on a private Windows desktop.
param([string]$Application, [string]$Work, [switch]$Baseline, [switch]$FromStall, [switch]$Paused,
      [switch]$Bursts, [switch]$Trickle, [switch]$BufferSpeed, [switch]$BufferSources, [string]$RemovePlaying, [switch]$KeyboardSeek, [switch]$SavedScene,
      [switch]$RepeatStall, [long]$FirstOffset, [long]$SecondOffset, [long]$NormalTarget, [long]$RepeatTarget, [long]$ProbeBytes,
      [switch]$Resume, [switch]$ProbeRead, [switch]$ReadyRange, [switch]$CaptureFrames, [switch]$ReturnSeek, [switch]$RelativeSeek, [switch]$LibraryScene,
      [ValidateSet('close','crash','reopen')][string]$InterruptedSeek, [switch]$DetachedContinue,
      [ValidateSet('integrated','detached','compact','shared')][string]$StorageHold,
      [ValidateSet('import','library')][string]$Startup, [switch]$RequireClock, [switch]$StartupDiagnostics)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
if ($ReturnSeek -or $RelativeSeek -or $InterruptedSeek -or $StorageHold) { . (Join-Path $PSScriptRoot 'smoke_windows_seek_return.ps1') }
if ($StorageHold) { . (Join-Path $PSScriptRoot 'smoke_windows_player_storage.ps1') }
if ($DetachedContinue) { . (Join-Path $PSScriptRoot 'smoke_windows_detached_continue.ps1') }
if ($RelativeSeek) {
    . (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
    . (Join-Path $PSScriptRoot 'smoke_windows_relative_seek.ps1')
}
if ($Startup) { . (Join-Path $PSScriptRoot 'smoke_windows_picture_opening.ps1') }
if ($BufferSources) { . (Join-Path $PSScriptRoot 'smoke_windows_buffer_sources.ps1') }
$waitLabel = 'Esperando piezas del torrent'
$app = $null
$window = $null


function Send-Key([int]$key) {
    $scan = [SmokeWindow]::MapVirtualKey($key, 0)
    $press = 1 -bor ($scan -shl 16)
    $release = $press -bor 0xc0000000
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$press)) { throw 'Key down failed' }
    Start-Sleep -Milliseconds 75
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]$release)) { throw 'Key up failed' }
    Start-Sleep -Milliseconds 110
}

function Seek-Field {
    foreach ($node in (Controls)) {
        if ($node.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and
            $node.Current.Name -ceq 'Tiempo de destino') { return $node }
    }
}

function Seek-FieldValue {
    $field = Seek-Field
    if ($field) {
        return $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
    }
}

function Transport-Fits {
    $origin = [SmokeWindow+Point]::new()
    $size = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$size)) { return $false }
    $toggle = if (Named 'Pausar (Espacio)') { 'Pausar (Espacio)' } else { 'Reproducir (Espacio)' }
    foreach ($label in $toggle, 'Pistas') {
        $node = Named $label
        if (-not $node) { return $false }
        $box = $node.Current.BoundingRectangle
        if ($box.IsEmpty -or $box.Bottom -gt $origin.Y + $size.Bottom + 1 -or $box.Top -lt $origin.Y -or
            $box.Right -gt $origin.X + $size.Right + 1 -or $box.Left -lt $origin.X) { return $false }
    }
    return $true
}


function Test-ChartPixel($color) {
    $color.R -ge 145 -and [Math]::Abs($color.G - 57) -le 8 -and [Math]::Abs($color.B - 35) -le 8
}

function Picture-Sample {
    $image = Get-WindowBitmap
    try {
        # Measure the native framebuffer using the bitmap already captured by the UI helper.
        $left = $image.Width
        $right = -1
        $top = $image.Height
        $bottom = -1
        $scanY = [int][Math]::Floor($image.Height * 55 / 100)
        for ($x = 0; $x -lt $image.Width; $x += 3) {
            if (Test-ChartPixel ($image.GetPixel($x, $scanY))) {
                $left = [Math]::Min($left, $x)
                $right = [Math]::Max($right, $x)
            }
        }
        $scanX = [int][Math]::Floor($image.Width * 72 / 100)
        $lastY = [int][Math]::Floor($image.Height * 89 / 100)
        for ($y = [int][Math]::Floor($image.Height * 8 / 100); $y -lt $lastY; $y += 3) {
            if (Test-ChartPixel ($image.GetPixel($scanX, $y))) {
                $top = [Math]::Min($top, $y)
                $bottom = [Math]::Max($bottom, $y)
            }
        }
        if (($right - $left) -lt 240 -or ($bottom - $top) -lt 160) { throw 'Red chart missing from native framebuffer' }
        [long]$sum = 0
        $count = 0
        $firstX = $left + [int][Math]::Floor(($right - $left) / 2)
        $lastY = $top + [int][Math]::Floor(($bottom - $top) * 65 / 100)
        for ($y = $top + [int][Math]::Floor(($bottom - $top) * 35 / 100); $y -lt $lastY; $y += 2) {
            for ($x = $firstX; $x -lt ($right - 3); $x += 2) {
                $color = $image.GetPixel($x, $y)
                if ($color.G -gt 165 -and $color.R -lt 130 -and $color.B -lt 130) {
                    $sum += $x
                    $count++
                }
            }
        }
        if ($count -lt 3) { throw 'Moving frame marker missing' }
        $probeX = [int][Math]::Floor($image.Width / 9)
        $redUpper = $image.GetPixel($probeX, [int][Math]::Floor($image.Height * 52 / 100)).R
        $redLower = $image.GetPixel($probeX, [int][Math]::Floor($image.Height * 62 / 100)).R
        return @($left, $top, $right, $bottom, [int][Math]::Floor($sum / $count), [int][Math]::Floor(($redUpper + $redLower) / 2))
    } finally {
        $image.Dispose()
    }
}

function Same-FrameSize($a, $b) {
    foreach ($index in 0..3) {
        if ([Math]::Abs($a[$index] - $b[$index]) -gt 3) { return $false }
    }
    return $true
}

function Test-ResumePicture {
    for ($attempt = 1; -not $ReadyRange -and $attempt -le 2; $attempt++) {
        # The generated AVI has an indexed, playable red intro. Only the saved
        # four-second scene is blue and its pieces are held by the loopback peer.
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            $colour = Frame-Colour
            if ($colour -eq 'red') { throw 'The saved-position player showed the red intro before the bookmarked scene' }
            if ($colour -eq 'blue') { throw 'The bookmarked scene was visible before its pieces were delivered' }
            Start-Sleep -Milliseconds 30
        } while ($timer.Elapsed.TotalSeconds -lt 2)
        if ($attempt -eq 1) {
            Invoke-Button 'Volver a transferencias (Esc)'
            $null = Wait-Until 'library usable before the scene becomes available' {
                (Named 'Abrir torrent').Current.IsEnabled
            }
            Invoke-Button 'Reproducir'
        }
    }
    if ($Paused) {
        Invoke-Button 'Pausar (Espacio)'
        $null = Wait-Until 'saved scene paused while the peer is still withholding its range' {
            (Named 'Reproducir (Espacio)') -and (Playback-Time) -eq 48
        }
    }
    if ($ProbeRead) {
        Invoke-Button 'Imagen'
        Invoke-Button 'Estadísticas de reproducción'
        $null = Wait-Until 'open statistics while the peer is still withholding its data' { Named 'Cerrar estadísticas' }
        $read = 'unavailable'
        $probe = [Diagnostics.Stopwatch]::StartNew()
        do {
            $labels = @((Controls) | ForEach-Object { Label $_ })
            $index = [array]::IndexOf($labels, 'Lectura pendiente')
            if ($index -ge 0 -and $index + 1 -lt $labels.Count -and $labels[$index + 1] -match '^([0-9]+) B$') {
                $read = $matches[1]
                break
            }
            Start-Sleep -Milliseconds 150
        } while ($probe.Elapsed.TotalSeconds -lt 2)
        [IO.File]::WriteAllText((Join-Path $Work 'read-before-delivery.txt'), $read)
        Invoke-Button 'Cerrar estadísticas'
    }
    if (-not $ReadyRange) { [IO.File]::WriteAllText((Join-Path $Work 'waiting'), '') }
    $null = Wait-Until 'first decoded picture at the saved position' {
        $colour = Frame-Colour
        if ($colour -eq 'red') { throw 'The intro appeared while the bookmarked scene was loading' }
        if ($Paused -and $colour -eq 'blue' -and (Named $waitLabel)) {
            throw 'The first paused picture still shows the missing-piece notice for the saved scene'
        }
        return $colour -eq 'blue'
    } 32
    $firstClock = Wait-Until 'bookmarked scene clock and picture agree' {
        $position = Playback-Time
        if ($position -ge 48 -and $position -le 51 -and (Frame-Colour) -eq 'blue') { return $position }
    }
    if (-not $Paused) {
        Invoke-Button 'Pausar (Espacio)'
    }
    $null = Wait-Until 'bookmarked picture paused' { Named 'Reproducir (Espacio)' }
    if ((Frame-Colour (Join-Path $Work 'resumed.png')) -ne 'blue') { throw 'The bookmarked picture changed' }
    $position = Playback-Time
    if ($Paused) {
        $before = if ($CaptureFrames) { Join-Path $Work 'paused-before.png' }
        $after = if ($CaptureFrames) { Join-Path $Work 'paused-after.png' }
        $marker = Frame-Colour $before -Marker
        Start-Sleep -Milliseconds 1800
        $heldClock = Playback-Time
        $heldColour = Frame-Colour
        $heldMarker = if ($heldColour -eq 'blue') { Frame-Colour $after -Marker } else { -1 }
        if ($position -ne 48 -or $heldClock -ne $position -or $heldColour -ne 'blue' -or
            [Math]::Abs($heldMarker - $marker) -gt 2) {
            throw "The saved frame advanced despite pause: clock $position -> $heldClock s, marker $marker -> $heldMarker px, colour $heldColour"
        }
        Invoke-Button 'Reproducir (Espacio)'
        $null = Wait-Until 'resumed bookmark advances both its clock and its picture' {
            (Playback-Time) -gt $position -and (Frame-Colour) -eq 'blue' -and
                [Math]::Abs((Frame-Colour -Marker) - $marker) -gt 2
        }
        Invoke-Button 'Pausar (Espacio)'
        $null = Wait-Until 'stop at the final position before returning to the library' { Named 'Reproducir (Espacio)' }
    }
    $finalPosition = Playback-Time
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'return to the library with the same video' {
        (Named 'Estudio de movimiento.avi') -and (Named 'Abrir torrent').Current.IsEnabled
    }
    return @{position=$firstClock; finalPosition=$finalPosition}
}

function Remove-PlayingTorrent {
    $start = Playback-Time
    [IO.File]::WriteAllText((Join-Path $Work 'playing'), '')
    $null = Wait-Until 'moving video while the local peer delivers pieces' {
        (Playback-Time) -gt $start -and (Frame-Colour) -eq 'red' -and (Test-Path -LiteralPath (Join-Path $Work 'receiving'))
    }
    $position = Playback-Time
    Invoke-Button 'Volver a transferencias (Esc)'
    Invoke-Button 'Estudio de movimiento.avi'
    Invoke-Button 'Quitar'
    $keep = 'Quitar de la biblioteca y conservar archivos'
    $delete = 'Eliminar también los archivos del disco'
    $null = Wait-Until 'both removal choices' { (Named $keep) -and (Named $delete) }
    $choice = if ($RemovePlaying -eq 'delete') { $delete } else { $keep }
    Invoke-Button $choice
    $confirm = if ($RemovePlaying -eq 'delete') { 'Eliminar archivos' } else { 'Quitar' }
    [IO.File]::WriteAllText((Join-Path $Work 'confirming'), '')
    $null = Wait-Until 'peer active at confirmation' { Test-Path -LiteralPath (Join-Path $Work 'in-flight') }
    $removeLatency = [Diagnostics.Stopwatch]::new()
    $null = Wait-Until 'confirm removal' {
        $last = $null
        foreach ($node in (Controls)) {
            if ((Label $node) -ceq $confirm -and $node.Current.IsEnabled) { $last = $node }
        }
        if (-not $last) { return $false }
        $invoke = $last.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
        $removeLatency.Restart()
        $invoke.Invoke()
        return $true
    }
    $null = Wait-Until 'removal dialog closed and manager actionable' {
        $open = Named 'Abrir torrent'
        $open -and $open.Current.IsEnabled -and -not (Named $delete)
    } 12
    $readyMs = $removeLatency.ElapsedMilliseconds
    $null = Wait-Until 'removed transfer disappears from the manager' {
        (Named '0 transferencias') -and -not (Named 'Estudio de movimiento.avi')
    }
    $removeLatency.Stop()
    [IO.File]::WriteAllText((Join-Path $Work 'removed'), '')
    $null = Wait-Until 'peer connection closed before exiting the application' {
        Test-Path -LiteralPath (Join-Path $Work 'disconnected')
    }
    return @{playing=$position; readyMs=$readyMs; removeMs=$removeLatency.ElapsedMilliseconds}
}

function Read-Reserve {
    foreach ($node in (Controls)) {
        $name = Label $node
        if ($name -match '^(\d+) / (\d+) B$') {
            return ,@([int64]$matches[1], [int64]$matches[2])
        }
    }
}

function Reserve-Percent {
    foreach ($node in (Controls)) {
        if ($node.Current.ControlType -eq [Windows.Automation.ControlType]::ProgressBar -and
            $node.Current.Name -ceq 'Reserva de lectura') {
            $range = $node.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
            return $range.Current.Value
        }
    }
}

function Wait-RecoveredPicture($held, $stalled) {
    Wait-Until 'moving video and clock after delivery of verified pieces' {
        $position = Playback-Time
        if ($position -lt $stalled + 2 -or (Named $waitLabel)) { return $false }
        $picture = Picture-Sample
        if (-not (Same-FrameSize $held $picture)) { throw "The recovered picture resized: $held -> $picture" }
        if ([Math]::Abs($picture[4] - $held[4]) -gt 2) { return $position }
    } 35
}

function Stat-ValueRect($caption, $value) {
    $nodes = @(Controls)
    for ($i = 0; $i -lt $nodes.Count - 1; $i++) {
        if ((Label $nodes[$i]) -ceq $caption -and (Label $nodes[$i + 1]) -ceq $value) {
            return $nodes[$i + 1].Current.BoundingRectangle
        }
    }
}

function Sample-Region($picture, $bounds, [int]$width = 0) {
    $client = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$client) -or $bounds.IsEmpty) { throw 'Missing capture coordinates' }
    $x = [int][Math]::Floor($bounds.Left - $client.X)
    $y = [int][Math]::Floor($bounds.Top - $client.Y)
    if ($width -eq 0) { $width = [int][Math]::Ceiling($bounds.Width) }
    $box = [Drawing.Rectangle]::new($x, $y, $width, [int][Math]::Ceiling($bounds.Height))
    $part = $picture.Clone($box, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $stream = [IO.MemoryStream]::new()
    try {
        $part.Save($stream, [Drawing.Imaging.ImageFormat]::Bmp)
        return [Convert]::ToBase64String($stream.ToArray())
    } finally { $part.Dispose(); $stream.Dispose() }
}

function Test-BufferSpeed($held, $stalled, [long]$normal) {
    # Measure all three goals before the peer is allowed to send any payload.
    $pending = Wait-Until 'blocked byte offset in playback statistics' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $index = [array]::IndexOf($labels, 'Lectura pendiente')
        if ($index -ge 0 -and $index + 1 -lt $labels.Count -and $labels[$index + 1] -match '^\d+ B$') { $labels[$index + 1] }
    }
    $speedRow = Wait-Until 'native speed value in the statistics panel' { Stat-ValueRect 'Velocidad' '1×' }
    $reserveRow = Wait-Until 'native byte goal in the statistics panel' { Stat-ValueRect 'Reserva de lectura' "0 / $normal B" }
    $before = Get-WindowBitmap
    try {
        $oldRate = Sample-Region $before $speedRow 38
        $oldGoal = Sample-Region $before $reserveRow 150
        Invoke-Button '1×'
        $menuItem = Wait-Until 'expanded speed menu' { Named '1,75×' -Actionable }
        $menuArea = $menuItem.Current.BoundingRectangle
        $closedMenu = Sample-Region $before $menuArea
    } finally { $before.Dispose() }
    Invoke-Button '2×'
    $fast = Wait-Until "double-speed goal for the same empty reserve (normal was $normal B)" {
        $r = Read-Reserve
        if ($r -and $r[0] -eq 0 -and [Math]::Abs($r[1] - 2 * $normal) -le 1) { $r[1] }
    }
    # UI Automation can lead PrintWindow by one or more frames. Compare the actual
    # painted metric values and the area previously covered by the open speed menu.
    $stable = @{previous=''}
    $null = Wait-Until 'painted double speed and new goal with the menu closed' {
        $image = Get-WindowBitmap
        try {
            $actualRate = Sample-Region $image $speedRow 38
            $actualGoal = Sample-Region $image $reserveRow 150
            if ($actualRate -ceq $oldRate -or $actualGoal -ceq $oldGoal -or
                    (Sample-Region $image $menuArea) -cne $closedMenu) {
                $stable.previous = ''
                return $false
            }
            $sample = $actualRate + $actualGoal
            if ($sample -ceq $stable.previous) {
                $image.Save((Join-Path $Work 'double-speed.png'), [Drawing.Imaging.ImageFormat]::Png)
                return $true
            }
            $stable.previous = $sample
        } finally { $image.Dispose() }
    } 16
    Invoke-Button '2×'
    Invoke-Button '0,5×'
    $slow = Wait-Until 'half-speed goal without receiving any pieces' {
        $r = Read-Reserve
        if ($r -and $r[0] -eq 0 -and [Math]::Abs(2 * $r[1] - $normal) -le 1) { $r[1] }
    }
    Invoke-Button '0,5×'
    Invoke-Button '2×'
    $null = Wait-Until 'original double-speed goal restored on the same read' {
        $r = Read-Reserve
        $r -and $r[0] -eq 0 -and $r[1] -eq $fast -and (Named $pending) -and (Playback-Time) -eq $stalled
    }
    # Keep the speed menu open so the next choice acts on this exact verified prefix.
    Invoke-Button '2×'
    $null = Wait-Until 'half speed available in the menu' { Named '0,5×' -Actionable }
    [IO.File]::WriteAllText((Join-Path $Work 'near-burst'), [string]$normal, [Text.Encoding]::ASCII)
    [IO.File]::WriteAllText((Join-Path $Work 'first-burst'), '')
    $offered = [long][Math]::Floor(($normal - 1) / 65536) * 65536
    $null = Wait-Until 'verified prefix held at double speed before choosing half speed' {
        $r = Read-Reserve
        $r -and $r[0] -eq $offered -and $r[1] -eq $fast
    }
    Invoke-Button '0,5×'
    $delivered = Wait-Until 'complete half-speed reserve before permitting the next piece' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        if ($labels -cnotcontains 'Reserva completa') { return $false }
        foreach ($label in $labels) {
            if ($label -ceq "$slow de $slow B") { return $slow }
            if ($label -cmatch '^(\d+) B · objetivo (\d+) B$' -and [long]$matches[2] -eq $slow) {
                $available = [long]$matches[1]
                if ($available -gt $slow -and $available -le $offered) { return $available }
            }
        }
    }
    $null = Wait-Until 'previous double-speed percentage is no longer displayed after delivery' {
        $percent = Reserve-Percent
        $null -eq $percent -or $percent -ne [Math]::Floor(100.0 * $offered / $fast)
    }
    $releaseValue = if ($delivered -gt $slow) { "$delivered B · objetivo $slow B" } else { "$slow de $slow B" }
    $releaseRow = Wait-Until 'byte count in the last recovery' { Stat-ValueRect 'Reserva liberada' $releaseValue }
    $reference = [Drawing.Bitmap]::new((Join-Path $Work 'double-speed.png'))
    try { $beforeRelease = Sample-Region $reference $releaseRow } finally { $reference.Dispose() }
    $stable.previous = ''
    $null = Wait-Until 'painted half-speed recovery details' {
        $image = Get-WindowBitmap
        try {
            $rendered = Sample-Region $image $releaseRow
            if ($rendered -cne $beforeRelease -and $rendered -ceq $stable.previous) {
                $image.Save((Join-Path $Work 'waiting.png'), [Drawing.Imaging.ImageFormat]::Png)
                return $true
            }
            $stable.previous = $rendered
        } finally { $image.Dispose() }
    }
    # Some demuxers need another range after receiving a reserve. Record what was
    # actually presented before offering anything else, independently of that delivery.
    $prefixTime = $stalled
    $prefixMoved = $false
    $observe = [Diagnostics.Stopwatch]::StartNew()
    do {
        $prefixTime = [Math]::Max($prefixTime, (Playback-Time))
        $picture = Picture-Sample
        if (-not (Same-FrameSize $held $picture)) { throw 'The fixed prefix resized the picture' }
        if ([Math]::Abs($picture[4] - $held[4]) -gt 2) { $prefixMoved = $true }
        if ($prefixTime -gt $stalled -and $prefixMoved) { break }
        Start-Sleep -Milliseconds 120
    } while ($observe.Elapsed.TotalSeconds -lt 4)
    [IO.File]::WriteAllText((Join-Path $Work 'full-reserve-recorded'), '')
    [IO.File]::WriteAllText((Join-Path $Work 'full-burst'), '')
    Invoke-Button 'Cerrar estadísticas'
    $advanced = Wait-RecoveredPicture $held $stalled
    return @{normalBytes=$normal; fastBytes=$fast; slowBytes=$slow; heldBytes=$offered; deliveredBytes=$delivered;
        offset=$pending; stalled=$stalled; beforeMore=$prefixTime; movedBeforeMore=$prefixMoved; playing=$advanced}
}

function Test-TricklePlayback($held, $stalled, $target) {
    # The caller has just observed one full verified piece still held. A deadline
    # can release the next bytes between polls, before a second live sample exists.
    $before = Picture-Sample
    if (-not (Same-FrameSize $held $before) -or [Math]::Abs($before[4] - $held[4]) -gt 2) {
        throw 'The trickle changed the picture before the prefix was delivered'
    }
    $release = Wait-Until 'native statistics recording the timed partial delivery' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        if (($labels -cnotcontains 'Límite de espera') -or ($labels -cnotcontains 'Reserva liberada') -or
            ($labels -cnotcontains 'Última recuperación') -or ($labels -cnotcontains 'Espera de la reserva')) {
            return $false
        }
        $bytes = $null
        $elapsed = $null
        foreach ($value in $labels) {
            if ($value -match '^([0-9]+) de ([0-9]+) B$' -and [int64]$matches[2] -eq $target) {
                $bytes = [int64]$matches[1]
            }
            if ($value -match '^([0-9]+),[0-9] s$' -and [int]$matches[1] -ge 8) { $elapsed = $value }
        }
        if ($null -ne $bytes -and $elapsed) {
            [IO.File]::WriteAllText((Join-Path $Work 'prefix-released'), '')
            if ($bytes -le 65536 -or $bytes -ge $target) {
                throw "The deadline must release a full piece and bytes from another, below the target: $bytes / $target"
            }
            return @{bytes=$bytes; elapsed=$elapsed}
        }
    } 18
    $null = Wait-Until 'released prefix leaves the live reserve' {
        $live = Read-Reserve
        $meter = Reserve-Percent
        (-not $live -or $live[0] -ne $release.bytes) -and
            ($null -eq $meter -or $meter -ne [Math]::Floor(100.0 * $release.bytes / $target))
    } 5
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work 'waiting.png'), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
    Invoke-Button 'Cerrar estadísticas'
    [IO.File]::WriteAllText((Join-Path $Work 'full-burst'), '')
    $advanced = Wait-RecoveredPicture $held $stalled
    return @{stalled=$stalled; playing=$advanced; releasedBytes=$release.bytes; targetBytes=$target; elapsed=$release.elapsed}
}

function Test-VoluntaryPause {
    # Stay inside the verified opening. Later the same stream will genuinely
    # stall and exercise the reserve and notice in Test-BurstPlayback.
    $null = Wait-Until 'moving clock before a voluntary pause' { (Playback-Time) -ge 3 }
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused video transport' { Named 'Reproducir (Espacio)' }
    $frame = Picture-Sample
    Start-Sleep -Milliseconds 3200
    $position = Playback-Time
    if ($position -lt 3 -or (Named $waitLabel) -or -not (Same-FrameSize $frame (Picture-Sample))) {
        throw 'Unexpected change to a voluntarily paused picture'
    }
    Invoke-Button 'Reproducir (Espacio)'
    $advanced = Wait-Until 'resume inside verified video without a buffering notice' {
        if (Named $waitLabel) { throw 'A voluntary pause was reported as a missing piece' }
        $clock = Playback-Time
        if ($clock -gt $position) { return $clock }
    } 6
    if (-not (Same-FrameSize $frame (Picture-Sample))) { throw 'The picture moved on resume' }
    return @($position, $advanced)
}

function Wait-FullReserve([long]$target) {
    $null = Wait-Until "native statistics recording a full $target B reserve" {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        # On the previous installer both targets are identical. The first
        # result remains on screen while the second live reserve is filling.
        ($labels -ccontains 'Reserva completa') -and ($labels -ccontains "$target de $target B") -and
            (-not $RepeatStall -or -not ($labels -match '^\d+ / \d+ B$'))
    }
}

function Confirm-HeldPicture($frame, $clock, $name) {
    $sample = Picture-Sample
    if (-not (Named $waitLabel) -or (Playback-Time) -ne $clock -or -not (Same-FrameSize $frame $sample) -or
        [Math]::Abs($sample[4] - $frame[4]) -gt 2) {
        throw "Expected the same stalled picture at $clock s. Original $frame, now $sample"
    }
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work $name), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Wait-StableRepeatPicture($held, $recovered, $sinceGrant) {
    # The decoder can still present queued frames after the read hits a gap.
    # Observe the painted marker as well as the whole-second transport clock.
    $reference = $null
    $samples = 0
    $still = [Diagnostics.Stopwatch]::new()
    while ($sinceGrant.ElapsedMilliseconds -lt 30000) {
        if ($app.HasExited) { throw 'Player exited before the second picture settled' }
        try {
            $clock = Playback-Time
            $frame = Picture-Sample
            if (-not (Same-FrameSize $held $frame)) { throw 'The picture resized on the second stall' }
            if ($clock -lt $recovered -or -not (Named $waitLabel) -or
                -not (Stat-ValueRect 'Reserva de lectura' "0 / $RepeatTarget B") -or
                -not (Stat-ValueRect 'Lectura pendiente' "$SecondOffset B")) {
                $reference = $null
            } else {
                if (-not $reference -or $clock -ne $referenceClock -or
                    [Math]::Abs($frame[4] - $reference[4]) -gt 2) {
                    $reference = $frame
                    $referenceClock = $clock
                    $samples = 0
                    $still.Restart()
                }
                $samples++
                if ($samples -ge 6 -and $still.ElapsedMilliseconds -ge 2000) {
                    return @{frame=$reference; clock=$referenceClock; samples=$samples; stillMs=$still.ElapsedMilliseconds}
                }
            }
        } catch [Windows.Automation.ElementNotAvailableException] { $reference = $null }
        Start-Sleep -Milliseconds 130
    }
    throw "No stable empty second hold within 30 s of the first grant. Last clock $clock s, frame $frame"
}

function Test-RepeatStall($held, $stalled, [long]$target) {
    if ($target -ne $NormalTarget) { throw "First reserve $target B, expected $NormalTarget B" }
    $null = Wait-Until 'first missing byte in playback statistics' { Stat-ValueRect 'Lectura pendiente' "$FirstOffset B" }
    # Count from the confirmed hold, well past the repeat window. No data
    # arrives during this wait, so the partial delivery deadline cannot start.
    $empty = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 500
        if ($app.HasExited) { throw 'Player exited during the empty first reserve' }
    } while ($empty.ElapsedMilliseconds -lt 32000)
    Confirm-HeldPicture $held $stalled 'first-wait.png'
    if (-not (Stat-ValueRect 'Lectura pendiente' "$FirstOffset B") -or
        -not (Stat-ValueRect 'Reserva de lectura' "0 / $target B") -or (Reserve-Percent) -ne 0) {
        throw 'The initial empty reserve changed before a single block was granted'
    }
    $firstWait = $empty.ElapsedMilliseconds
    # Starting before the first grant gives an upper bound on the time
    # between recovery and the next stall, including decoder and UI latency.
    $sinceGrant = [Diagnostics.Stopwatch]::StartNew()
    [IO.File]::WriteAllText((Join-Path $Work 'first-burst'), '')
    Wait-FullReserve $target
    $recovered = Wait-RecoveredPicture $held $stalled
    $again = Wait-Until 'second empty reserve at the end of the first grant' {
        $r = Read-Reserve
        if ($r -and $r[0] -eq 0 -and (Named $waitLabel) -and (Reserve-Percent) -eq 0 -and
            (Stat-ValueRect 'Lectura pendiente' "$SecondOffset B")) { return ,$r }
    } 25
    $repeatMs = $sinceGrant.ElapsedMilliseconds
    if ($repeatMs -ge 30000) { throw "Second stall took $repeatMs ms from the first grant" }
    if ($again[1] -ne $RepeatTarget) { throw "Second reserve $($again[1]) B, expected $RepeatTarget B after $repeatMs ms" }
    [IO.File]::WriteAllText((Join-Path $Work 'repeat-ready'), '')
    $stable = Wait-StableRepeatPicture $held $recovered $sinceGrant
    $secondHeld = $stable.frame
    $secondClock = $stable.clock
    # Let even a slow peer finish the pieces behind both gaps before we
    # allow the first readable byte to start the partial delivery deadline.
    $null = Wait-Until 'verified pieces behind both holes in the second reserve' {
        Test-Path -LiteralPath (Join-Path $Work 'repeat-preloaded')
    } 35
    if (-not (Stat-ValueRect 'Reserva de lectura' "0 / $RepeatTarget B") -or (Reserve-Percent) -ne 0 -or
        -not (Stat-ValueRect 'Lectura pendiente' "$SecondOffset B")) {
        throw 'Out-of-order pieces changed the empty second reserve'
    }
    Confirm-HeldPicture $secondHeld $secondClock 'second-empty.png'
    [IO.File]::WriteAllText((Join-Path $Work 'repeat-probe'), '')
    $null = Wait-Until 'verified prefix held below the second reserve target' {
        $r = Read-Reserve
        $r -and $r[0] -eq $ProbeBytes -and $r[1] -eq $RepeatTarget -and
            (Reserve-Percent) -eq [Math]::Floor(100.0 * $ProbeBytes / $RepeatTarget)
    }
    Start-Sleep -Milliseconds 750
    Confirm-HeldPicture $secondHeld $secondClock 'waiting.png'
    if (-not (Stat-ValueRect 'Reserva de lectura' "$ProbeBytes / $RepeatTarget B") -or
        -not (Stat-ValueRect 'Lectura pendiente' "$($SecondOffset + $ProbeBytes) B")) {
        throw 'The second verified prefix was no longer held at its expected byte'
    }
    [IO.File]::WriteAllText((Join-Path $Work 'full-burst'), '')
    Wait-FullReserve $RepeatTarget
    # Keep the same overlay, framebuffer and visible clock for this
    # comparison. Closing statistics lets the transport auto-hide.
    $advanced = Wait-RecoveredPicture $secondHeld $secondClock
    Invoke-Button 'Cerrar estadísticas'
    return @{firstWaitMs=$firstWait; repeatMs=$repeatMs; stillMs=$stable.stillMs; samples=$stable.samples;
        targetBytes=$target; secondTarget=$again[1];
        stalled=$stalled; recovered=$recovered; stalledAgain=$secondClock; playing=$advanced}
}

function Test-BurstPlayback {
    $resumeTimes = if (-not ($Trickle -or $BufferSpeed -or $BufferSources -or $RepeatStall)) { Test-VoluntaryPause }
    $initial = Picture-Sample
    $null = Wait-Until 'original playing stream runs out of pieces' { Named $waitLabel } 35
    $stalled = Playback-Time
    $held = Picture-Sample
    if (-not (Same-FrameSize $initial $held)) {
        throw "The picture moved when the torrent ran dry. Playing $initial; waiting $held"
    }
    if ([Math]::Abs($initial[5] - $held[5]) -gt 18) { throw 'The waiting notice covers the middle of the picture' }
    $rect = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$rect)) { throw 'No client coordinates' }
    # The unshown desktop uses UI Automation. The widget-level input test checks
    # secondary click and Shift+F10 on the same player surface.
    Invoke-Button 'Imagen'
    Invoke-Button 'Estadísticas de reproducción'
    $null = Wait-Until 'storage and video statistics in the native player' {
        (Named 'Ventana de vídeo') -and (Named 'Imagen en pantalla') -and (Named 'Reserva de lectura') -and
        (Named 'Fotograma') -and (Named 'Lectura pendiente')
    }
    $noticeRect = (Named $waitLabel).Current.BoundingRectangle
    $titleRect = (Named 'Estadísticas de reproducción').Current.BoundingRectangle
    if ($noticeRect.IsEmpty -or $titleRect.IsEmpty -or $noticeRect.IntersectsWith($titleRect)) {
        throw 'The waiting notice overlaps playback statistics'
    }
    $scale = [Math]::Min($rect.Right / 160., $rect.Bottom / 96.)
    $fittedWidth = [int][Math]::Round(160 * $scale)
    $fittedHeight = [int][Math]::Round(96 * $scale)
    $null = Wait-Until 'diagnostic measurements agree with the client rectangle and the AVI' {
        (Named "$($rect.Right) × $($rect.Bottom) px") -and (Named "$fittedWidth × $fittedHeight px") -and (Named '160 × 96 px')
    }
    $initialReserve = Wait-Until 'known reserve target during a genuine stall' {
        $r = Read-Reserve
        if ($r -and $r[0] -eq 0 -and $r[1] -gt 65536 -and (Reserve-Percent) -eq 0) { return ,$r }
    }
    # Read the reference again with the same HUD layout and the peer still
    # withholding every block. The marker must keep this decoded frame.
    $held = Picture-Sample
    $stalled = Wait-Until 'stalled reference clock' { $t = Playback-Time; if ($t -gt 0) { $t } }
    if ($BufferSpeed) { return Test-BufferSpeed $held $stalled $initialReserve[1] }
    if ($BufferSources) { return Test-BufferSources }
    if ($RepeatStall) { return Test-RepeatStall $held $stalled $initialReserve[1] }
    [IO.File]::WriteAllText((Join-Path $Work 'first-burst'), '')
    $null = Wait-Until 'first contiguous 64 KiB piece verified on disk' {
        Test-Path -LiteralPath (Join-Path $Work 'first-piece-verified')
    }
    $onePiece = Wait-Until 'one verified piece below the visible reserve goal' {
        $r = Read-Reserve
        if ($r -and $r[0] -eq 65536 -and $r[1] -gt $r[0] -and
            (Reserve-Percent) -eq [Math]::Floor(100.0 * $r[0] / $r[1])) { return ,$r }
    }
    if ($Trickle) { return Test-TricklePlayback $held $stalled $onePiece[1] }
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        $picture = Picture-Sample
        $clock = Wait-Until 'visible playback clock' { $t = Playback-Time; if ($t -ge 0) { return $t } }
        if ($clock -ne $stalled -or -not (Same-FrameSize $held $picture) -or
            [Math]::Abs($picture[4] - $held[4]) -gt 2) {
            throw "A single verified piece changed the stalled picture or clock. At zero $held ($stalled s); with one piece $picture ($clock s)."
        }
        Start-Sleep -Milliseconds 150
    } while ($watch.Elapsed.TotalSeconds -lt 1.2)
    [IO.File]::WriteAllText((Join-Path $Work 'near-burst'), [string]$onePiece[1], [Text.Encoding]::ASCII)
    $justBelow = [long][Math]::Floor(($onePiece[1] - 1) / 65536) * 65536
    $null = Wait-Until 'contiguous verified bytes just below the reserve threshold' {
        $r = Read-Reserve
        $r -and $r[0] -eq $justBelow -and $r[1] -eq $onePiece[1] -and
            (Reserve-Percent) -eq [Math]::Floor(100.0 * $justBelow / $r[1])
    }
    $nearFrame = Picture-Sample
    if ((Playback-Time) -ne $stalled -or -not (Same-FrameSize $held $nearFrame) -or
        [Math]::Abs($nearFrame[4] - $held[4]) -gt 2) {
        throw 'Playback advanced with a contiguous reserve still below its threshold'
    }
    $image = Get-WindowBitmap
    [IO.File]::WriteAllText((Join-Path $Work 'full-burst'), '')
    try { $image.Save((Join-Path $Work 'waiting.png'), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
    Wait-FullReserve $initialReserve[1]
    [IO.File]::WriteAllText((Join-Path $Work 'full-reserve-recorded'), '')
    Invoke-Button 'Cerrar estadísticas'
    $advanced = Wait-RecoveredPicture $held $stalled
    return @{resumeTimes=$resumeTimes; stalled=$stalled; playing=$advanced; width=($held[2]-$held[0]+1); height=($held[3]-$held[1]+1);
        partialBytes=$onePiece[0]; nearBytes=$justBelow; targetBytes=$initialReserve[1]}
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $existing = $SavedScene -or $Resume -or $ReturnSeek -or $RelativeSeek -or $InterruptedSeek -or $StorageHold -or $Startup -eq 'library'
    if (-not $existing) { $start.Arguments = '"' + (Join-Path $Work 'Estudio.torrent') + '"' }
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native window' {
        $candidate = [SmokeWindow]::Find($app.Id)
        if ($candidate -ne [IntPtr]::Zero) { $candidate }
    } 30
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 64, 48, 984, 665, $true)) { throw 'Could not size the private test window' }
    $window = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    if ($window.Current.ProcessId -ne $app.Id) { throw 'Window is not owned by the tested player' }
    $activation = if ($Startup) { [Diagnostics.Stopwatch]::new() }
    if ($existing) {
        Invoke-Button 'Todas'
        if ($StorageHold) { Invoke-Button 'Cuaderno de rodaje' 30 }
        else { Invoke-Button 'Estudio de movimiento.avi' 30 }
        if ($StorageHold -eq 'shared') {
            $null = Wait-Until 'the film is waiting on space consumed by another download' { Test-SharedHold } 25
        }
        if ($ReturnSeek -or $RelativeSeek -or $InterruptedSeek -or $Startup -or $StorageHold) {
            Invoke-Button 'Piezas'
            $expected = [IO.File]::ReadAllText((Join-Path $Work 'verified-pieces.txt'))
            $null = Wait-Until 'original library verifies all prepared local pieces before playing' { Named $expected }
        }
        Invoke-Button 'Archivos'
        if ($StorageHold) {
            Enter-SearchText 'Buscar en el torrent' 'rod'
            $null = Wait-Until 'only the nested feature matches the search' {
                (Named $storageFilm) -and -not (Named $storageSibling)
            }
        }
        Invoke-Button 'Reproducir' 25 $activation
    } else {
        Invoke-Button 'Añadir y reproducir' 27 $activation
    }
    if ($Startup) {
        $report = Test-PictureStartup $activation
    } elseif (-not $Resume -and $InterruptedSeek -ne 'reopen') {
        $null = Wait-Until 'initial red scene' { (Playback-Time) -gt 0 -and (Frame-Colour) -eq 'red' } 25
    }
    if ($InterruptedSeek) {
        $report = Test-InterruptedSeek
        if ($DetachedContinue) { Test-DetachedContinue }
        if ($InterruptedSeek -eq 'crash') {
            # Only terminate the process launched above in this disposable profile.
            $app.Kill()
            if (-not $app.WaitForExit(5000)) { throw 'The isolated player survived forced termination' }
        } elseif (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
            throw 'Player did not close normally'
        }
        $report | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'result.json') -Encoding UTF8
        exit 0
    }
    if ($Resume -or $Bursts -or $ReturnSeek -or $RelativeSeek -or $RemovePlaying -or $Startup -or $StorageHold) {
        if ($Resume) { $report = Test-ResumePicture } elseif ($Bursts) { $report = Test-BurstPlayback }
        elseif ($StorageHold) { $report = Test-StorageHold }
        elseif ($ReturnSeek) { $report = Test-ReturnSeek } elseif ($RemovePlaying) { $report = Remove-PlayingTorrent }
        elseif ($RelativeSeek) { $report = Test-RelativeSeek }
        if ($StorageHold -or $BufferSources) {
            # The inspector brought the library forward. Request shutdown on this known window.
            if (-not [SmokeWindow]::PostMessage($windowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)) {
                throw 'Could not close the library window after returning from the film'
            }
            if (-not $app.WaitForExit(10000)) { throw 'The library did not exit after WM_CLOSE' }
            if ($app.ExitCode -ne 0) { throw "RustTorrent exited with code $($app.ExitCode) after WM_CLOSE" }
        } elseif (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
            throw 'Player did not close normally'
        }
        $report | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'result.json') -Encoding UTF8
        exit 0
    }
    if ($FromStall) {
        $null = Wait-Until 'visible stall on original range' {
            if (-not (Named $waitLabel)) { return $false }
            $before = Playback-Time
            Start-Sleep -Milliseconds 2400
            return (Named $waitLabel) -and (Playback-Time) -eq $before
        } 38
        if ((Frame-Colour) -eq 'blue') { throw 'Unexpected scene before seeking' }
    }
    if ($Paused) {
        Invoke-Button 'Pausar (Espacio)'
        $null = Wait-Until 'paused before seek' { Named 'Reproducir (Espacio)' }
    }
    if ($Paused -and $FromStall) {
        # The peer never advertises the 32-second scene. Let the input reopen
        # there before choosing a different scene while it is still paused.
        Seek-Timeline 32
        $null = Wait-Until 'first unavailable seek target' { (Playback-Time) -eq 32 }
        Start-Sleep -Milliseconds 1800
        if ((Playback-Time) -ne 32) { throw 'The pending scene disappeared from the clock' }
    }
    if ($SavedScene) {
        Invoke-Control 'open saved scenes while the requested frame is missing' { Clock-Control }
        Invoke-Button 'Escenas guardadas'
        $null = Wait-Until 'the unavailable frame cannot become a new scene' {
            $add = Named 'Guardar escena'
            $add -and -not $add.Current.IsEnabled
        }
        Invoke-Button 'Ir a 0:48 · Cambio de marea'
    } elseif ($KeyboardSeek) {
        Invoke-Control 'clock' { Clock-Control }
        $null = Wait-Until 'keyboard focus on seek editor' {
            $editor = Seek-Field
            if (-not $editor) { return $false }
            if ($editor.Current.HasKeyboardFocus) { return $true }
            $editor.SetFocus()
            return $false
        }
        Send-Key 52
        $null = Wait-Until 'first digit in seek editor' { (Seek-FieldValue) -ceq '4' }
        Send-Key 56
        $null = Wait-Until 'complete time in seek editor' { (Seek-FieldValue) -ceq '48' }
        Invoke-Button 'Saltar'
    } else {
        # A hosted runner's private desktop can have no usable keyboard layout.
        # The timeline exposes a native UI Automation range in milliseconds.
        Seek-Timeline 48
    }
    $null = Wait-Until 'requested time' { (Playback-Time) -eq 48 }
    if ($Baseline -or $Paused) { Start-Sleep -Seconds 4 }
    else { $null = Wait-Until 'accessible piece wait' { Named $waitLabel } }
    $null = Wait-Until 'all playback controls inside the window' { Transport-Fits }
    Start-Sleep -Milliseconds 350
    if ((Playback-Time) -ne 48 -or (Frame-Colour (Join-Path $Work 'waiting.png')) -eq 'blue') {
        throw 'Scene advanced while its pieces were withheld'
    }
    $recovery = [Diagnostics.Stopwatch]::StartNew()
    [IO.File]::WriteAllText((Join-Path $Work 'waiting'), '')
    $null = Wait-Until 'blue frame from the missing scene' { (Frame-Colour) -eq 'blue' } 28
    $recovery.Stop()
    $position = Playback-Time
    $nextScene = $null
    if ($Paused) {
        $null = Wait-Until 'paused after seek with the piece wait cleared' {
            (Named 'Reproducir (Espacio)') -and -not (Named $waitLabel)
        }
        Start-Sleep -Milliseconds 350
        $marker = Frame-Colour -Marker
        Start-Sleep -Milliseconds 2400
        if (-not (Named 'Reproducir (Espacio)') -or (Playback-Time) -ne $position -or (Frame-Colour) -ne 'blue' -or
            [Math]::Abs((Frame-Colour -Marker) - $marker) -gt 2) {
            throw 'The target frame did not stay paused'
        }
        if ($KeyboardSeek) { Send-Key 32 } else { Invoke-Button 'Reproducir (Espacio)' }
        $null = Wait-Until 'moving frame after resuming playback' {
            (Named 'Pausar (Espacio)') -and (Frame-Colour) -eq 'blue' -and
                [Math]::Abs((Frame-Colour -Marker) - $marker) -gt 2
        }
    }
    if (-not $Baseline) {
        # Only the four seconds starting at 48 are blue. The peer permanently
        # lacks the piece at 56.52 s, but a pending read there must not freeze
        # the clock or show a wait notice during this red scene at 52-55 s.
        $nextScene = Wait-Until 'clock and red scene advance together before the next missing piece' {
            $clock = Playback-Time
            if ($clock -ge 52 -and $clock -le 55 -and (Frame-Colour) -eq 'red' -and -not (Named $waitLabel)) {
                return $clock
            }
        } 18
    }
    if (-not (Named 'Estudio de movimiento.avi')) { throw 'Playback changed to a different file' }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'Player did not close normally' }
    @{position = $position; waitToFrameMs = $recovery.ElapsedMilliseconds; nextScene = $nextScene} | ConvertTo-Json |
        Set-Content -LiteralPath (Join-Path $Work 'result.json') -Encoding UTF8
    $result = 0
} catch {
    $errorText = ($_ | Out-String) + $_.ScriptStackTrace
    # UI Automation can stall while gathering diagnostics. Keep the first error.
    $errorText | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    if ($window -and $app -and -not $app.HasExited) {
        try {
            if ((($Resume -or $StorageHold) -and (Named 'Imagen')) -or (-not $Bursts -and (Named $waitLabel))) {
                Invoke-Button 'Imagen'
                Invoke-Button 'Estadísticas de reproducción'
                $null = Wait-Until 'read playback diagnostics, including waits before the first frame' { Named 'Cerrar estadísticas' } 5
            }
        } catch { $errorText += [Environment]::NewLine + "Could not open playback statistics: $_" }
        try { $errorText += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') }
        catch { }
        if ($Bursts -or $Resume -or $StorageHold) {
            try {
                $image = Get-WindowBitmap
                try { $image.Save((Join-Path $Work 'failure.png'), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $image.Dispose() }
            } catch { }
        }
    }
    $errorText | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) {
        [void]$app.CloseMainWindow()
        if (-not $app.WaitForExit(3000)) { $app.Kill(); $app.WaitForExit() }
    }
}
exit $result
