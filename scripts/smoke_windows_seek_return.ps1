# Used by the partial-download test on its isolated Windows desktop.
function Return-Button {
    foreach ($node in (Controls)) {
        if ($node.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
            $node.Current.Name -cmatch '^Volver a \d+:\d\d$') { return $node }
    }
}

function Confirm-PausedBlueScene([switch]$Save) {
    # A held blue picture can precede a new decoded frame. Only a settled
    # position can be saved as a scene in the native picker.
    Invoke-Control 'open the time picker at the paused scene' { Clock-Control }
    Invoke-Button 'Escenas guardadas'
    try {
        $null = Wait-Until 'decoder confirms the paused scene is eligible for a bookmark' {
            (Named 'Guardar escena').Current.IsEnabled
        }
    } catch {
        $reason = $_.Exception.Message
        try {
            $enabled = (Named 'Guardar escena').Current.IsEnabled
            Invoke-Button 'Cerrar' 3
            $null = Wait-Until 'video visible after the failed paused seek' { Clock-Control } 3
            $reason += "; save enabled=$enabled; clock=$(Playback-Time); frame=$(Frame-Colour); paused=$([bool](Named 'Reproducir (Espacio)')); waiting=$([bool](Named $waitLabel))"
            Invoke-Button 'Imagen' 3
            Invoke-Button 'Estadísticas de reproducción' 3
            $null = Wait-Until 'statistics after failed paused seek' { Named 'Cerrar estadísticas' } 5
            $reason += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
        } catch { $reason += "; could not inspect the video: $_" }
        throw $reason
    }
    if ($Save) {
        Invoke-Button 'Guardar escena'
        Invoke-Button 'Guardar'
    }
    $null = Wait-Until 'saved bookmark is at the confirmed blue scene' { Named 'Ir a 0:48' }
    Invoke-Button 'Cerrar'
    Wait-Until 'confirmed blue frame is unobstructed after closing the scene picker' {
        if (-not (Named 'Guardar escena') -and (Frame-Colour) -eq 'blue') { Green-FrameMarker }
    }
}

function Open-LibrarySeek($manager, $player, [string]$name) {
    $script:windowHandle = $manager
    Invoke-Button 'Escenas guardadas…'
    $null = Wait-Until "saved scene $name" { (Named $name).Current.IsEnabled }
    Invoke-Button $name
    $script:windowHandle = $player
}

function Assert-UprightTick($image, $chart, $phase, $scale, $left) {
    # The positive-height DIB stores its scanlines bottom first. Both centre
    # markers survive a vertical flip, so sample the tick and its reflection.
    $x = [int][Math]::Floor($left + ($chart.tickColumns[$phase] + 0.5) * $scale)
    $top = ($image.Height - $chart.height * $scale) / 2
    $lower = $upper = 0
    foreach ($row in $chart.tickRows) {
        $y = [int][Math]::Floor($top + ($row + 0.5) * $scale)
        $p = $image.GetPixel($x, $image.Height - 1 - $y)
        if ($p.R -gt 165 -and $p.G -gt 165 -and $p.B -gt 190) { $lower++ }
        $p = $image.GetPixel($x, $y)
        if ($p.R -gt 165 -and $p.G -gt 165 -and $p.B -gt 190) { $upper++ }
    }
    if ($lower -le $chart.tickRows.Count / 2 -or $upper -ge $chart.tickRows.Count / 2) {
        throw "Expected an upright phase tick at x=$x px, found $lower bright samples below and $upper above"
    }
}

function Read-HeldSecond($chart, [switch]$Exact, [switch]$FirstBlue) {
    # Sample the centre of the letterboxed picture, clear of the player bars.
    $image = Get-WindowBitmap
    try {
        $scale = [Math]::Min($image.Width / $chart.width, $image.Height / $chart.height)
        $left = ($image.Width - $chart.width * $scale) / 2
        $row = [int]($image.Height / 2)
        if ($FirstBlue) {
            # The centre lies between the white and green marks. Check both
            # marks on this very first blue bitmap, before opening the picker.
            $p = $image.GetPixel([int]($image.Width / 2), $row)
            if ($p.B -le 145 -or $p.G -ge 105 -or $p.R -ge 95) { return }
        }
        $sum = $count = 0
        for ($x = [int]$left; $x -lt $image.Width / 2; $x++) {
            $p = $image.GetPixel($x, $row)
            if ($p.R -gt 200 -and $p.G -gt 200 -and $p.B -gt 200) {
                $sum += $x + 0.5
                $count++
            }
        }
        if ($count -lt 2 * $scale -or $count -gt 5 * $scale) {
            throw "Cannot read the held frame clock ($count white pixels at scale $scale)"
        }
        $second = [int][Math]::Round(($sum / $count - $left) / $scale - $chart.origin)
        if ($Exact) {
            $marker = Green-FrameMarker $image
            if ($null -eq $marker) { throw 'Cannot read the green frame marker on the paused picture' }
            $offset = ($marker + 0.5 - $left) / $scale - $chart.phaseCenter
            $phase = [int][Math]::Round($offset / $chart.phaseStride)
            if ($phase -lt 0 -or $phase -ge $chart.fps -or [Math]::Abs($offset - $phase * $chart.phaseStride) -gt 1) {
                throw "Invalid green frame marker at $marker px (scale $scale)"
            }
            Assert-UprightTick $image $chart $phase $scale $left
            if ($second -ne $chart.target -or $phase -ne 0) {
                throw "Expected a paused picture at $($chart.target) s, got $second s + $phase/$($chart.fps) s"
            }
        }
        return $second
    } finally { $image.Dispose() }
}

function Test-CompactSeekStatistics([string]$label) {
    $outer = [SmokeWindow+Rect]::new()
    $inner = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$inner)) { throw 'Missing player geometry' }
    $width = $outer.Right - $outer.Left
    $height = $outer.Bottom - $outer.Top
    # Keep the client size independent of the Windows caption and border.
    $smallWidth = $width - $inner.Right + 600
    $smallHeight = $height - $inner.Bottom + 350
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 48, 48, $smallWidth, $smallHeight, $true)) {
        throw 'Could not resize the detached player'
    }
    try {
        Invoke-Button 'Imagen'
        Invoke-Button 'Estadísticas de reproducción'
        $null = Wait-Until 'visible statistics and return action during the same blocked seek' {
            $close = Named 'Cerrar estadísticas'
            $back = Named $label
            $notice = Named 'Salto a 1:00'
            $target = Stat-ValueRect 'Salto pendiente' '1:00'
            if (-not $close -or -not $back -or -not $notice -or -not $target -or
                -not $close.Current.IsEnabled -or -not $back.Current.IsEnabled) { return }
            $origin = [SmokeWindow+Point]::new()
            $bounds = [SmokeWindow+Rect]::new()
            if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
                -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$bounds)) { return }
            $dismiss = $close.Current.BoundingRectangle
            $action = $back.Current.BoundingRectangle
            $heading = $notice.Current.BoundingRectangle
            foreach ($item in @($dismiss, $action, $heading, $target)) {
                if ($item.IsEmpty -or $item.Left -lt $origin.X -or $item.Top -lt $origin.Y -or
                    $item.Right -gt $origin.X + $bounds.Right -or $item.Bottom -gt $origin.Y + $bounds.Bottom) { return }
            }
            $dismiss.Bottom -le $target.Top -and $target.Bottom -lt $heading.Top -and
                $action.Bottom -lt $origin.Y + $bounds.Bottom - 48
        }
        if ($CaptureFrames) {
            $image = Get-WindowBitmap
            try { $image.Save((Join-Path $Work 'compact.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $image.Dispose() }
        }
        Invoke-Button 'Cerrar estadísticas'
        $null = Wait-Until 'return still enabled after closing the compact overlay' {
            -not (Named 'Cerrar estadísticas') -and (Named $label).Current.IsEnabled
        }
    } finally {
        [void][SmokeWindow]::MoveWindow($windowHandle, $outer.Left, $outer.Top, $width, $height, $true)
    }
}

function Test-ReturnSeek {
    $chart = Get-Content -Raw -LiteralPath (Join-Path $Work 'frame-clock.json') | ConvertFrom-Json
    $pausedPicture = $null
    if ($Paused) {
        Invoke-Button 'Pausar (Espacio)'
        $null = Wait-Until 'paused opening' { Named 'Reproducir (Espacio)' }
        Seek-Timeline $chart.target
        $pausedPicture = Wait-Until 'first verified blue picture at the requested frame' {
            Read-HeldSecond $chart -FirstBlue -Exact
        }
        $null = Wait-Until 'the paused playhead matches the picture' {
            (Playback-Time) -eq $pausedPicture -and (Named 'Reproducir (Espacio)')
        }
        $null = Confirm-PausedBlueScene -Save
        $null = Read-HeldSecond $chart -Exact
    } else {
        $null = Wait-Until 'opening clock advancing on disk' {
            (Playback-Time) -ge 3 -and (Frame-Colour) -eq 'red' -and (Named 'Pausar (Espacio)')
        }
    }
    $colour = if ($Paused) { 'blue' } else { 'red' }
    $before = 0
    $request = [Diagnostics.Stopwatch]::StartNew()
    if ($LibraryScene) {
        # The manager's modal can hide the other viewport's clock from UI Automation.
        # Bracket the original position while the film keeps advancing behind that dialog.
        $before = Playback-Time
        if ($before -lt 0) { throw 'The source playhead is unavailable before opening the scene collection' }
        $manager = $windowHandle
        Invoke-Button 'Reproducir en una ventana separada'
        $player = Wait-Until 'detached player' {
            $handle = [SmokeWindow]::FindTitle($app.Id, 'Estudio de movimiento.avi · RustTorrent')
            if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
        }
        Open-LibrarySeek $manager $player 'Abrir Primera espera en Estudio de movimiento.avi, 0:32'
    } else {
        Seek-Timeline 32 ([ref]$before)
    }
    $null = Wait-Until 'first unavailable seek at 0:32' { (Playback-Time) -eq 32 }
    $request.Stop()
    $button = Wait-Until 'return action for the last viewed scene at the first missing target' {
        $node = Return-Button
        if ($node -and $node.Current.IsEnabled -and (Named 'Salto a 0:32')) { return $node }
    }
    $label = $button.Current.Name
    if ($label -cnotmatch '^Volver a (\d+):(\d\d)$') { throw "Unknown return action $label" }
    $origin = 60 * [int]$matches[1] + [int]$matches[2]
    # Playback can advance between the UI Automation read and SetValue.
    # Check the actual held picture as well as the range of possible times.
    $pictured = Read-HeldSecond $chart -Exact:$Paused
    $upper = $before + [Math]::Ceiling($request.Elapsed.TotalSeconds) + 1
    if (($Paused -and ($origin -ne $pausedPicture -or $pictured -ne $pausedPicture)) -or
        (-not $Paused -and ($origin -lt $before - 2 -or $origin -gt $upper -or [Math]::Abs($pictured - $origin) -gt 1))) {
        if ($CaptureFrames) {
            $null = Frame-Colour (Join-Path $Work 'waiting.png')
        }
        throw "First seek remembered $origin s, picture $pictured s, prior paused picture $pausedPicture s, initial clock $before s, request $($request.Elapsed)"
    }
    if ($LibraryScene) {
        Open-LibrarySeek $manager $player 'Abrir Segunda espera en Estudio de movimiento.avi, 1:00'
        $null = Wait-Until 'the library opens the requested scene for playback' { (Named 'Salto a 1:00') -and (Named 'Pausar (Espacio)') }
        if ($Paused) {
            Invoke-Button 'Pausar (Espacio)'
            $null = Wait-Until 'pause applies while waiting on the replacement scene' { Named 'Reproducir (Espacio)' }
        }
    } else {
        Seek-Timeline 60
    }
    $null = Wait-Until 'second unavailable target keeps the same return action' {
        (Playback-Time) -eq 60 -and (Named 'Salto a 1:00') -and (Named $label).Current.IsEnabled
    }
    $heldSecond = Read-HeldSecond $chart -Exact:$Paused
    if ($heldSecond -ne $pictured) { throw "Second seek replaced the held picture ($pictured to $heldSecond s)" }
    if ($Paused) {
        Invoke-Control 'open the time picker while the scene is missing' { Clock-Control }
        Invoke-Button 'Escenas guardadas'
        $null = Wait-Until 'the unavailable scene cannot be saved' {
            $save = Named 'Guardar escena'
            $save -and -not $save.Current.IsEnabled -and (Named 'Ir a 0:48')
        }
        Invoke-Button 'Cerrar'
        $null = Wait-Until 'return button available after inspecting the missing scene' {
            -not (Named 'Guardar escena') -and (Named $label).Current.IsEnabled
        }
        # UI Automation can drop the picker before the renderer replaces its last frame.
        $null = Wait-Until 'the paused picture is visible again after closing the picker' {
            (Read-HeldSecond $chart -FirstBlue -Exact) -eq $heldSecond
        }
    }
    if ($CaptureFrames) {
        $image = Get-WindowBitmap
        try { $image.Save((Join-Path $Work 'waiting.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
    if ($LibraryScene -and $Paused) { Test-CompactSeekStatistics $label }
    Invoke-Button $label
    $null = Wait-Until "return to the decoded $colour scene without the peer" {
        $clock = Playback-Time
        $clock -ge $origin -and $clock -le $origin + 3 -and (Frame-Colour) -eq $colour -and
            -not (Return-Button) -and -not (Named $waitLabel)
    }
    if ($Paused) {
        $null = Read-HeldSecond $chart -Exact
        $marker = Confirm-PausedBlueScene
        # Detaching changes the video scale. Compare both markers in source
        # coordinates across windows, then check for motion in the same window.
        $null = Read-HeldSecond $chart -Exact
        $clock = Playback-Time
        Start-Sleep -Milliseconds 1600
        $held = Playback-Time
        $null = Read-HeldSecond $chart -Exact
        $heldMarker = Green-FrameMarker
        $heldColour = Frame-Colour
        if ($held -ne $clock -or -not (Named 'Reproducir (Espacio)') -or
            $heldColour -ne 'blue' -or [Math]::Abs($heldMarker - $marker) -gt 2) {
            throw "The paused frame changed after return: clock $clock to $held, marker $marker to $heldMarker, colour $heldColour"
        }
        Invoke-Button 'Reproducir (Espacio)'
    } else {
        $marker = Wait-Until 'returned red frame has its moving marker' { Green-FrameMarker }
        $null = Wait-Until 'red frames resume moving at the original scene' {
            $now = Green-FrameMarker
            $now -and (Frame-Colour) -eq 'red' -and [Math]::Abs($now - $marker) -gt 2
        }
    }
    $advanced = Wait-Until 'local scenes advance after the return' {
        $clock = Playback-Time
        if ($clock -ge ($origin + 2) -and $clock -lt 60 -and (Named 'Pausar (Espacio)') -and
            (Frame-Colour) -eq 'red' -and -not (Named $waitLabel)) { return $clock }
    }
    if ($LibraryScene) {
        Invoke-Button 'Volver a transferencias (Esc)'
        $script:windowHandle = $manager
        $null = Wait-Until 'detached player closed' { [SmokeWindow]::FindTitle($app.Id, 'Estudio de movimiento.avi · RustTorrent') -eq [IntPtr]::Zero }
    }
    return @{origin=$origin; playing=$advanced; pictured=$pictured; before=$before}
}

function Test-InterruptedSeek {
    if ($InterruptedSeek -eq 'reopen') {
        Invoke-Button 'Continuar desde 0:48'
        $picture = if ($CaptureFrames) { Join-Path $Work 'resumed.png' }
        $marker = Wait-Until 'first visible marker after confirming the saved position' {
            $x = 0
            $colour = Frame-Colour $picture -GreenMarker ([ref]$x)
            if ($colour -eq 'red') { throw 'The reopened player showed the intro' }
            if ($colour -eq 'blue') { $x }
        } 25
        Invoke-Button 'Pausar (Espacio)'
        $null = Wait-Until 'reopened player acknowledged pause' { Named 'Reproducir (Espacio)' }
        # Continue starts playing. Inspect the exact saved frame separately
        # from the first visible picture, irrespective of when Pause was handled.
        Seek-Timeline 48
        $null = Confirm-PausedBlueScene
        return @{marker=$marker; exactFrame=(Frame-Colour -Marker)}
    }

    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused opening before the interruption' { Named 'Reproducir (Espacio)' }
    Seek-Timeline 48
    $null = Wait-Until 'locally available blue scene in pause' { (Playback-Time) -eq 48 -and (Frame-Colour) -eq 'blue' }
    $marker = Confirm-PausedBlueScene -Save
    $exactFrame = Frame-Colour -Marker
    $scene = Get-ChildItem -LiteralPath (Join-Path $Work 'profile/session') -Filter '*.scenes.json' -File
    $origin = (Get-Content -Raw -LiteralPath $scene.FullName | ConvertFrom-Json).'0'[0].at_ms
    $null = Wait-Until 'normal periodic checkpoint of the last visibly decoded frame' {
        $history = Join-Path $Work 'profile/reproductor.json'
        if (Test-Path -LiteralPath $history) {
            $files = (Get-Content -Raw -LiteralPath $history | ConvertFrom-Json).files
            $files.Count -eq 1 -and $files[0][1] -eq $origin
        }
    } 20
    Seek-Timeline 32
    $null = Wait-Until 'first unavailable target' { (Named 'Salto a 0:32') -and (Named 'Volver a 0:48') }
    Seek-Timeline 60
    $null = Wait-Until 'second unavailable target' { (Named 'Salto a 1:00') -and (Named 'Volver a 0:48') }
    # Allow the eight-second periodic checkpoint to run before interrupting the process.
    Start-Sleep -Seconds 10
    if (-not (Named 'Salto a 1:00') -or -not (Named 'Volver a 0:48') -or (Playback-Time) -ne 60) {
        throw 'The inaccessible target did not remain pending until the interruption'
    }
    if ($CaptureFrames) {
        $image = Get-WindowBitmap
        try { $image.Save((Join-Path $Work 'waiting.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
    if ($InterruptedSeek -eq 'close') {
        Invoke-Button 'Volver a transferencias (Esc)'
        $null = Wait-Until 'library ready after leaving the blocked player' { (Named 'Abrir torrent').Current.IsEnabled }
    }
    return @{sourceMs=$origin; marker=$marker; exactFrame=$exactFrame}
}
