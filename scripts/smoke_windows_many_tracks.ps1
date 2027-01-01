# Run inside the playback worker on its private desktop with a complete 24-track MKV.
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')

function Save-ManyTracks([string]$suffix) {
    if (-not $Capture) { return }
    $pic = Get-WindowBitmap -IncludeCaption
    try { $pic.Save((Join-Path $Work ("tracks" + $suffix + '.png')), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $pic.Dispose() }
}

function Many-SearchValue {
    $inputField = Named 'Buscar pistas'
    if ($inputField) { $inputField.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Open-ManyTracks {
    if (Named 'Buscar pistas') { return }
    Invoke-Button 'Pistas'
    $null = Wait-Until 'search and both track sections in the large native menu' {
        (Named 'Buscar pistas') -and (Named 'Audio') -and (Named 'Subtítulos')
    } 7
}

function Many-Key([int]$key) {
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey($key,0) -shl 16)
    if ($key -eq 0x26 -or $key -eq 0x28) { $bits = $bits -bor 0x01000000 }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]$key, [IntPtr]$bits)) { throw "Key $key failed" }
    try { Start-Sleep -Milliseconds 75 }
    finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000)) }
}

function Search-ManyTracks([string]$query) {
    $edit = Named 'Buscar pistas'
    $edit.SetFocus()
    $null = Wait-Until 'keyboard in the track search' { (Named 'Buscar pistas').Current.HasKeyboardFocus }
    if ((Many-SearchValue) -ne '') {
        $previous = Many-SearchValue
        $textPattern = [Windows.Automation.TextPattern]::Pattern
        $edit.GetCurrentPattern($textPattern).DocumentRange.Select()
        $null = Wait-Until 'previous track query selected' {
            (Named 'Buscar pistas').GetCurrentPattern($textPattern).GetSelection()[0].GetText(-1) -ceq $previous
        }
    }
    [TrackerText]::Type($windowHandle,$query)
    $null = Wait-Until "track search contains '$query'" { (Many-SearchValue) -ceq $query }
}

function Track-Matches([string[]]$titles) {
    $rows = @((PlayerRoot).FindAll($descendants,$radio) | Where-Object { $_.Current.Name.Contains(' · ') })
    if ($rows.Count -ne $titles.Count) { return $false }
    foreach ($title in $titles) {
        if (-not ($rows | Where-Object { $_.Current.Name.StartsWith("$title · ") })) { return $false }
    }
    return $true
}

function Choose-ManyByKeys([string]$query, [string]$firstName, [string]$lastName, [switch]$ChooseFirst) {
    Search-ManyTracks $query
    $null = Wait-Until "two results for '$query'" { Track-Matches @($firstName,$lastName) }
    Many-Key 0x28
    $null = Wait-Until "Down from search focuses '$firstName'" { (Track $firstName).Current.HasKeyboardFocus }
    Many-Key 0x28
    $null = Wait-Until "Down reaches '$lastName'" { (Track $lastName).Current.HasKeyboardFocus }
    Many-Key 0x26
    $null = Wait-Until "Up returns to '$firstName'" { (Track $firstName).Current.HasKeyboardFocus }
    if (-not $ChooseFirst) {
        Many-Key 0x28
        $null = Wait-Until "last match '$lastName' focused again" { (Track $lastName).Current.HasKeyboardFocus }
        if ($query -eq 'guardia' -and $Capture) {
            Start-Sleep -Milliseconds 200
            Save-ManyTracks '.filtered'
        }
    }
    Many-Key 0x0d
    $null = Wait-Until 'Enter selects the track and closes the popup' { -not (Named 'Buscar pistas') }
}

function Check-ManyBounds([string]$name, [bool]$subtitles, [string]$suffix) {
    $active = Wait-Until "reopening the section reveals selected '$name'" {
        $track = Track $name
        if ($track -and (Selected $track) -and -not $track.Current.IsOffscreen) { $track }
    }
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing player client coordinates' }
    $area = [Windows.Rect]::new($origin.X,$origin.Y,$client.Right,$client.Bottom)
    $row = $active.Current.BoundingRectangle
    if ($row.Height -lt 34 -or -not $area.Contains($row)) { throw "Clipped active track '$name': $row in $area" }
    $controls = @('Audio','Subtítulos','Buscar pistas')
    if ($subtitles -and $name -ne 'Desactivados') { $controls += 'Desactivados' }
    foreach ($optional in @($memory,'Añadir desde archivo…')) {
        if (Named $optional) { $controls += $optional }
    }
    foreach ($label in $controls) {
        $node = Named $label
        $rect = $node.Current.BoundingRectangle
        if (-not $node -or $node.Current.IsOffscreen -or $rect.Height -lt 14 -or -not $area.Contains($rect) -or $row.IntersectsWith($rect)) {
            throw "Player control '$label' overlaps or clips the active track: control=$rect, track=$row, client=$area"
        }
    }
    if ($active.Current.Name -ne $name -and -not $active.Current.Name.StartsWith("$name · Español · ")) {
        throw "Unexpected title or language for $name ($($active.Current.Name))"
    }
    Start-Sleep -Milliseconds 250
    Save-ManyTracks $suffix
    # Check every painted result above the footer, including unselected neighbours.
    $image = Get-WindowBitmap
    try {
        $visible = @((PlayerRoot).FindAll($descendants,$radio) | Where-Object {
            $_.Current.Name.Contains(' · ') -and -not $_.Current.IsOffscreen
        })
        foreach ($result in $visible) {
            $rect = $result.Current.BoundingRectangle
            if ([Math]::Abs($rect.Height-$row.Height) -gt 2 -or -not $area.Contains($rect)) {
                throw "Partial result '$($result.Current.Name)': $rect, selected row $row"
            }
            $left = [int]($rect.Left - $origin.X + 7)
            $right = [int]($rect.Right - $origin.X - 30)
            $top = [int]($rect.Top - $origin.Y)
            $half = [int][Math]::Floor($rect.Height / 2)
            foreach ($line in @('title','format')) {
                $y = if ($line -eq 'title') { $top + 3 } else { $top + $half }
                $band = [Drawing.Rectangle]::new($left,$y,$right-$left,$half-3)
                if (-not [CoastalFrame]::ReadableLine($image,$band)) {
                    throw "Insufficient text contrast in '$($result.Current.Name)' ($line in $band)"
                }
            }
        }
    } finally { $image.Dispose() }
}

function Many-Position {
    $slider = Named 'Posición de reproducción'
    $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current.Value
}

function Assert-ManyPaused([double]$time) {
    $current = Many-Position
    if (-not (Named 'Reproducir (Espacio)') -or $current -ne $time) {
        throw "Choosing a track changed the pause state or playback position ($time ms to $current ms)"
    }
}

function Play-ManyCue([bool]$green, [string]$suffix, [switch]$Fullscreen) {
    if (Named 'Buscar pistas') {
        Many-Key 0x1b
        $null = Wait-Until 'track popup closed before checking video' { -not (Named 'Buscar pistas') }
    }
    Invoke-Button 'Reproducir (Espacio)'
    $null = Wait-Until 'native decoder is playing the selected subtitle' { Named 'Pausar (Espacio)' }
    if ($Fullscreen) {
        Invoke-Button 'Pantalla completa (F)'
        $null = Wait-Until 'full-screen controller before it fades' { Named 'Salir de pantalla completa (F)' }
        [void][SmokeWindow]::PostMessage($windowHandle,0x02a3,[IntPtr]::Zero,[IntPtr]::Zero)
    }
    $null = Wait-Until "decoded video with exclusive subtitle colour $suffix" {
        if ($Fullscreen -and (Named 'Posición de reproducción')) { return $false }
        $pic = Get-WindowBitmap
        try { [CoastalFrame]::Decoded($pic) -and [CoastalFrame]::Cue($pic,$green) -and -not [CoastalFrame]::Cue($pic,(-not $green)) }
        finally { $pic.Dispose() }
    } 24
    Save-ManyTracks $suffix
    if ($Fullscreen) {
        Many-Key 0x1b
        $null = Wait-Until 'returning to the playing compact window' {
            (Named 'Pausar (Espacio)') -and (Named 'Pantalla completa (F)')
        }
    }
}

function Test-ManyTracks {
    Step 'Opening the 24-track Matroska in the native player'
    Play-LibraryFile $series $first
    Wait-Playing $first
    $min = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle,40,32,$min.X,$min.Y,$true)) { throw 'Could not use the minimum player window' }
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused video before the track selection' { Named 'Reproducir (Espacio)' }
    Seek-Timeline 12
    $null = Wait-Until 'seek settles at twelve seconds in pause' { (Playback-Time) -eq 12 }
    $time = Many-Position
    Open-ManyTracks
    $null = Wait-Until 'default English audio selected' { Selected (Track 'Harbour master') }

    Step 'Searching audio by language name, canonical code, format and track name'
    foreach ($query in @('Neerlandés','nl')) {
        Search-ManyTracks $query
        $null = Wait-Until "one Dutch audio track for '$query'" { Track-Matches @('Mar del Norte') }
    }
    Search-ManyTracks 'PCM U8'
    $null = Wait-Until 'PCM finds audio independently of the titles' { (Track 'Harbour master') -and (Track 'Quart du port') }
    Many-Key 0x28
    $null = Wait-Until 'first PCM row has keyboard focus' { (Track 'Harbour master').Current.HasKeyboardFocus }
    Invoke-Modified 17 {
        Many-Key 0x46
        $null = Wait-Until 'Ctrl+F focuses the track search' { (Named 'Buscar pistas').Current.HasKeyboardFocus }
    }
    $null = Wait-Until 'Ctrl+F selects the full codec query for replacement' {
        $selection = (Named 'Buscar pistas').GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()
        $selection.Count -eq 1 -and $selection[0].GetText(-1) -ceq 'PCM U8'
    }
    [TrackerText]::Type($windowHandle,'cabina')
    $null = Wait-Until 'typing replaces the codec query and filters by track name' {
        (Many-SearchValue) -ceq 'cabina' -and (Track-Matches @('Radio de cabina'))
    }
    Choose-ManyByKeys 'radio' 'Radio de cabina' 'Radio del faro'
    Assert-ManyPaused $time
    Open-ManyTracks
    Check-ManyBounds 'Radio del faro' $false '.audio'
    Invoke-Button 'Subtítulos'
    $null = Wait-Until 'the off option is present in the subtitle section' { Track 'Desactivados' }
    Search-ManyTracks 'qqqqq'
    $null = Wait-Until 'empty subtitle results keep the off choice visible' {
        (Track-Matches @()) -and (Track 'Desactivados') -and -not (Track 'Desactivados').Current.IsOffscreen
    }
    Many-Key 0x1b
    $null = Wait-Until 'first Escape clears the query while keeping the popup' { (Named 'Buscar pistas') -and (Many-SearchValue) -ceq '' }
    Many-Key 0x1b
    $null = Wait-Until 'second Escape closes the empty search popup' { -not (Named 'Buscar pistas') }
    Assert-ManyPaused $time
    Open-ManyTracks
    $null = Wait-Until 'same file reopens in the last subtitle section' { Track 'Desactivados' }

    Step 'Choosing the magenta caption and checking decoded video'
    Choose-ManyByKeys 'guardia' 'Guardia de cabina' 'Guardia del faro' -ChooseFirst
    Assert-ManyPaused $time
    Play-ManyCue $false '.magenta'
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused again before selecting the other subtitle' { Named 'Reproducir (Espacio)' }
    $time = Many-Position
    Open-ManyTracks
    Check-ManyBounds 'Guardia de cabina' $true '.cabina'
    Choose-ManyByKeys 'guardia' 'Guardia de cabina' 'Guardia del faro'
    Assert-ManyPaused $time
    Open-ManyTracks
    Check-ManyBounds 'Guardia del faro' $true ''
    Invoke-Button 'Audio'
    Check-ManyBounds 'Radio del faro' $false '.audio'
    Invoke-Button 'Subtítulos'
    Check-ManyBounds 'Guardia del faro' $true ''
    Assert-ManyPaused $time
    Step 'Checking the green subtitle pixels and then switching captions off'
    Play-ManyCue $true '.green'
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused before detaching the active subtitle' { Named 'Reproducir (Espacio)' }
    $manager = $windowHandle
    Invoke-Button 'Reproducir en una ventana separada'
    $script:windowHandle = Wait-Until 'detached player for the same media' {
        $handle = [SmokeWindow]::FindTitle($app.Id, "$first · RustTorrent")
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    $min = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle,40,32,$min.X,$min.Y,$true)) { throw 'Could not use the detached player minimum' }
    $null = Wait-Until 'paused media in the detached player' { Named 'Reproducir (Espacio)' }
    Open-ManyTracks
    Check-ManyBounds 'Guardia del faro' $true '.detached'
    Play-ManyCue $true '.detached-green' -Fullscreen
    Open-ManyTracks
    Search-ManyTracks 'qqqqq'
    Invoke-Control 'disable filtered subtitles' { Track 'Desactivados' }
    $null = Wait-Until 'subtitle selection closed after disabling' { -not (Named 'Buscar pistas') }
    Wait-Cue $false
    Step 'Confirming the disabled decoder track in the detached player'
    Open-ManyTracks
    $null = Wait-Until 'the decoder reports disabled subtitles after reopening' { Selected (Track 'Desactivados') }
    Many-Key 0x1b
    $null = Wait-Until 'track menu closed before returning to the library' { -not (Named 'Buscar pistas') }
    Step 'Opening synchronization with subtitles off and a filtered list of tracks'
    Open-ManyTracks
    Search-ManyTracks 'guardia'
    Invoke-Button 'Sincronización'
    $null = Wait-Until 'only audio timing is available after closing the track browser' {
        $earlier = Named 'Adelantar los subtítulos 50 ms'
        $later = Named 'Retrasar los subtítulos 50 ms'
        $reset = Named 'Restablecer el desfase de los subtítulos'
        (Named 'Cerrar sincronización') -and -not (Named 'Buscar pistas') -and
            (Named 'Retrasar el audio 50 ms').Current.IsEnabled -and
            $earlier -and $later -and $reset -and
            -not ($earlier.Current.IsEnabled -or $later.Current.IsEnabled -or $reset.Current.IsEnabled)
    }
    Save-ManyTracks '.audio-only-timing'
    Many-Key 0x1b
    $null = Wait-Until 'Escape restores Tracks and the video keeps playing' {
        (Named 'Pistas').Current.HasKeyboardFocus -and (Named 'Pausar (Espacio)') -and
            -not (Named 'Cerrar sincronización') -and -not (Named 'Buscar pistas')
    }
    Step 'Closing the separate player and checking its library'
    Invoke-Button 'Volver a transferencias (Esc)'
    $script:windowHandle = $manager
    $null = Wait-Until 'media returned to its disposable library' { Named 'Abrir torrent' }
}
