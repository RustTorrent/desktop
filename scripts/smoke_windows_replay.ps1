# The player fixture and shared track helpers are in smoke_windows_track_languages.
function Read-SyncFrame {
    # AccessKit may expose new offsets one frame before they are painted.
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Player closed' }
    Wait-Until 'both synchronization values painted' {
        $frame = Get-WindowBitmap
        $ready = $false
        try {
            foreach ($text in '+50 ms', '-50 ms') {
                $rect = (Named $text).Current.BoundingRectangle
                $band = [Drawing.Rectangle]::new([int]$rect.Left - $origin.X, [int]$rect.Top - $origin.Y,
                    [int]$rect.Width + 3, [int]$rect.Height)
                # At 100% the signed delay spans at least 30px of its 88px
                # cell. Reject a stale, shorter "0 ms" from the previous frame.
                $minimum = [int]($rect.Width / 3)
                if (-not [CoastalFrame]::ReadableLine($frame, $band, $minimum)) { return }
            }
            $ready = $true
            return $frame
        } finally { if (-not $ready) { $frame.Dispose() } }
    }
}

function Save-Replay([string]$suffix) {
    if (-not $Capture) { return }
    $path = if ($suffix) { "tracks.$suffix.png" } else { 'tracks.png' }
    $image = if ($suffix -and -not $suffix.EndsWith('.sync')) { Get-WindowBitmap } else { Read-SyncFrame }
    try { $image.Save((Join-Path $Work $path), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Open-Sync {
    Open-Tracks
    Invoke-Button 'Sincronización'
    $null = Wait-Until 'timing controls replace the track picker' {
        (Named 'Retrasar el audio 50 ms') -and (Named 'Cerrar sincronización') -and -not (Named 'Añadir desde archivo…')
    }
}

function Close-Sync {
    Invoke-Button 'Cerrar sincronización'
    $null = Wait-Until 'closed synchronization panel' {
        -not (Named 'Cerrar sincronización') -and (Named 'Pistas')
    }
}

function Wait-Delays {
    $null = Wait-Until 'audio delayed 50 ms and captions advanced 50 ms' {
        $audio = Named '+50 ms'
        $subs = Named '-50 ms'
        $audio -and $subs -and $audio.Current.BoundingRectangle.Bottom -lt $subs.Current.BoundingRectangle.Top
    }
}

function Wait-ZeroOffsets {
    $name = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, '0 ms')
    $value = [Windows.Automation.PropertyCondition]::new([Windows.Automation.ValuePattern]::ValueProperty, '0 ms')
    $zero = [Windows.Automation.OrCondition]::new($name, $value)
    $null = Wait-Until 'both zero offsets and disabled reset buttons' {
        if ((PlayerRoot).FindAll($descendants, $zero).Count -ne 2) { return }
        foreach ($title in 'Restablecer el desfase del audio','Restablecer el desfase de los subtítulos') {
            $reset = Named $title
            if (-not $reset -or $reset.Current.IsEnabled) { return }
        }
        return $true
    }
}

function Test-ReplayCycle([string]$view) {
    Step "Waiting for natural end of the first episode ($view)"
    $null = Wait-Until 'natural end and second episode offered' {
        (Named 'Volver a reproducir (Espacio)') -and (Named "Reproducir a continuación · $second")
    } 35
    Save-Replay "$view.ended"
    if ($view -eq 'attached') {
        Invoke-Button 'Volver a reproducir (Espacio)'
    } elseif ($view -eq 'detached') {
        $video = Named 'Superficie de vídeo'
        $video.SetFocus()
        $null = Wait-Until 'keyboard focus on video' { (Named 'Superficie de vídeo').Current.HasKeyboardFocus }
        [TrackerText]::Press($windowHandle, 0x20)
    } else {
        Invoke-Button 'Lista'
        Invoke-Button "Opciones de $first"
        Invoke-Button 'Desde el principio'
        $null = Wait-Until 'playlist replay started' { Named 'Pausar (Espacio)' }
        if (Named 'Lista de reproducción') { Invoke-Button 'Lista' }
    }
    Wait-Playing $first
    $start = Playback-Time
    if ($start -lt 0 -or $start -gt 2) { throw "Replay opened at $start s" }
    Step "Replaying from $start s ($view)"
    $blue = Wait-Until 'decoded replay frame' {
        $frame = Get-WindowBitmap
        try {
            if ([CoastalFrame]::Decoded($frame)) {
                $frame.GetPixel([int]($frame.Width / 2), [int]($frame.Height / 2)).B
            }
        } finally { $frame.Dispose() }
    } 5
    $movement = Wait-Until 'video and clock moving during replay' {
        $frame = Get-WindowBitmap
        try {
            $current = $frame.GetPixel([int]($frame.Width / 2), [int]($frame.Height / 2)).B
            if (-not [CoastalFrame]::Decoded($frame) -or [Math]::Abs([int]$current - [int]$blue) -le 45) { return }
            $time = Playback-Time
            if ($time -gt $start) {
                [ordered]@{view=$view; width=$frame.Width; height=$frame.Height; start=$start; time=$time;
                    firstBlue=$blue; nextBlue=$current}
            }
        } finally { $frame.Dispose() }
    } 6
    Wait-Cue $true
    Save-Replay "$view.playing"
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused replay' { Named 'Reproducir (Espacio)' }
    Wait-Tracks 'Voces del puerto' 'Cartelas del puerto'
    Wait-Memory $false
    if ($Capture) { $movement['tracks'] = @(Selected-Names) }
    Open-Sync
    Wait-Delays
    Save-Replay "$view.sync"
    if ($Capture) {
        $movement | ConvertTo-Json -Compress | Add-Content -LiteralPath (Join-Path $Work 'controls.jsonl') -Encoding UTF8
    }
    Close-Sync
}

function Test-Replay {
    Step 'Choosing tracks with language memory disabled'
    Play-LibraryFile $series $first
    Wait-Playing $first
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'player paused' { Named 'Reproducir (Espacio)' }
    Wait-Tracks 'Harbour voices' 'Harbour captions'
    Wait-Memory $false
    Choose 'Voces del puerto'
    Choose 'Cartelas del puerto'
    Wait-Tracks 'Voces del puerto' 'Cartelas del puerto'
    Open-Sync
    Invoke-Button 'Retrasar el audio 50 ms'
    $null = Wait-Until 'audio delayed 50 ms' { Named '+50 ms' }
    Invoke-Button 'Adelantar los subtítulos 50 ms'
    Wait-Delays
    Save-Replay ''
    Close-Sync
    Invoke-Button 'Reproducir (Espacio)'
    Wait-Cue $true
    Test-ReplayCycle 'attached'

    Step 'Replaying the same selection by pressing Space in the detached player'
    $manager = $windowHandle
    Invoke-Button 'Reproducir en una ventana separada'
    $script:windowHandle = Wait-Until 'detached player' {
        $handle = [SmokeWindow]::FindTitle($app.Id, "$first · RustTorrent")
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    Invoke-Button 'Reproducir (Espacio)'
    Test-ReplayCycle 'detached'
    Invoke-Button 'Reproducir (Espacio)'
    Test-ReplayCycle 'playlist'
    Invoke-Button 'Reproducir (Espacio)'
    Next-Episode $second
    Wait-Tracks 'Harbour voices' 'Harbour captions'
    Open-Sync
    Wait-ZeroOffsets
    Save-Replay 'next'
    Close-Sync
    $null = Wait-Until 'second episode renders the default English caption' {
        $frame = Get-WindowBitmap
        try { [CoastalFrame]::Cue($frame, $false) } finally { $frame.Dispose() }
    }
    [void][SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    $script:windowHandle = $manager
    $null = Wait-Until 'detached player returns to the library' {
        [SmokeWindow]::FindTitle($app.Id, "$second · RustTorrent") -eq [IntPtr]::Zero -and (Named 'Abrir torrent')
    }
}
