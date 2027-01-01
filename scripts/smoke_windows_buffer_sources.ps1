# The parent worker has already stopped a real video at a missing piece.
. (Join-Path $PSScriptRoot 'smoke_windows_peer_activity.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_peer_follow.ps1')

function Playback-PiecePeer {
    (Controls) | Where-Object { $_.Current.Name -like 'Dirección 127.0.0.1:*,*Esta pieza No anunciada*' } | Select-Object -First 1
}

function Check-PlaybackActivity($piece) {
    $manager = $windowHandle
    $null = Wait-Until 'playback piece starts with all activity' { (Peer-ActivityValue) -ceq 'Toda la actividad' }
    Select-PeerActivity 'Sin tráfico'
    $null = Wait-Until 'the measured idle peer has not announced the waiting piece' { Playback-PiecePeer }
    Save-SourceFrame 'inspector-idle' $null
    $peer = Playback-PiecePeer
    if ($peer.Current.Name -notmatch '^Dirección (127\.0\.0\.1:\d+),') { throw 'Missing playback peer endpoint' }
    $address = $matches[1]
    Open-FollowCard $address
    $null = Wait-Until 'the card identifies the source and its answer for this waiting piece' {
        $fields = Read-FollowFields
        $fields['Esta pieza'] -ceq 'No anunciada' -and $fields['Tipo'] -ceq 'Leecher' -and
            $fields['Bajada'] -ceq '0 B/s' -and (Named $address)
    }
    Save-SourceFrame 'followed-source' $null
    Invoke-Button 'Volver a los pares'
    $null = Wait-Until 'back focuses the same source and retains the playback piece and its filter' {
        (Named "Pieza $piece") -and (Peer-ActivityValue) -ceq 'Sin tráfico' -and (Follow-Row $address).Current.HasKeyboardFocus
    }
    Invoke-Button 'Solo quienes la anuncian'
    $null = Wait-Until 'both the idle and announcing filters are applied to the pending piece' {
        (Peer-ActivityValue) -ceq 'Sin tráfico' -and -not (Playback-PiecePeer) -and (Named 'Ningún par ha anunciado la pieza pendiente.')
    }
    Invoke-Button 'Solo quienes la anuncian'
    $null = Wait-Until 'the idle peer returns when unannounced pieces are included' { Playback-PiecePeer }
    Invoke-Button 'Volver a la lista de pares'
    $null = Wait-Until 'regular peers have their own unfiltered activity setting' {
        (Named 'Buscar un par') -and (Peer-ActivityValue) -ceq 'Toda la actividad'
    }
    Select-PeerActivity 'Reciben datos'
    $player = Wait-Until 'detached player still waiting at the same video frame' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'Estudio de movimiento.avi · RustTorrent')
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    try {
        $script:windowHandle = $player
        Invoke-Button 'Ver pares'
    } finally { $script:windowHandle = $manager }
    $null = Wait-Until "returned from the player to the same piece $piece" { (Named "Pieza $piece") -and (Peer-ActivityValue) }
    Select-PeerActivity 'Envían datos'
    $null = Wait-Until 'the piece has no sending peers' { (Named 'Ninguno de estos pares te está enviando datos.') -and -not (Playback-PiecePeer) }
    Invoke-Button 'Volver a la lista de pares'
    $null = Wait-Until 'regular peers retain their independent receiving filter after the second visit' {
        (Named 'Buscar un par') -and (Peer-ActivityValue) -ceq 'Reciben datos'
    }
}

function Read-SourceControls([ref]$sourceText) {
    $controls = @{}
    $sourceText.Value = ''
    $cache = [Windows.Automation.CacheRequest]::new()
    $cache.Add([Windows.Automation.AutomationElement]::NameProperty)
    $cache.Add([Windows.Automation.AutomationElement]::BoundingRectangleProperty)
    $cache.Add([Windows.Automation.ValuePattern]::ValueProperty)
    $active = $cache.Activate()
    try {
        foreach ($node in (Controls)) {
            $name = $node.Cached.Name
            if (-not $name) { $name = $node.GetCachedPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true) }
            if ($name -in $waitLabel, 'Ver pares', 'Ver trackers', 'Posición de reproducción') {
                $controls[$name] = $node.Cached.BoundingRectangle
            } elseif ($name -in 'Un par anuncia esta pieza.', 'Ningún par ha anunciado la pieza pendiente.') {
                $sourceText.Value = $name
            }
        }
    } finally { $active.Dispose() }
    return $controls
}

function Notice-Edges($image, [Drawing.Point]$title, [int]$buttonBottom) {
    # The fixture has a red chart behind the top of the notice and a grey strip
    # behind its bottom. Read the fill itself in the margins, away from text.
    $sides = foreach ($y in ($title.Y - 4)..($title.Y - 2)) {
        $left = $right = -1
        for ($x = 0; $x -lt $image.Width / 2; $x++) {
            if ($image.GetPixel($x,$y).R -ge 90) { continue }
            if ($left -lt 0) { $left = $x }
            $right = $x + 1
        }
        if ($left -lt 0 -or $right -le $title.X + 50) { throw 'Missing painted horizontal notice edges' }
        "$left,$right"
    }
    $vertical = foreach ($x in ($title.X - 4)..($title.X - 2)) {
        $top = $bottom = -1
        for ($y = $title.Y - 24; $y -lt $buttonBottom + 18; $y++) {
            $outer = $image.GetPixel(7,$y).R
            if ($outer - $image.GetPixel($x,$y).R -le [Math]::Max(7, $outer * 0.48)) {
                if ($top -ge 0 -and $y -ge $buttonBottom) { break }
                continue
            }
            if ($top -lt 0) { $top = $y }
            $bottom = $y + 1
        }
        if ($top -lt 0 -or $bottom -lt $buttonBottom) { throw 'Missing painted vertical notice edges' }
        "$top,$bottom"
    }
    return ($sides + $vertical) -join ' / '
}

function Save-SourceFrame($name, $reference, [switch]$Missing) {
    $image = Get-WindowBitmap
    try {
        if ($Missing) {
            # UIA can publish the new tree before PrintWindow sees its paint.
            # The top of the original card covers the red chart at this position.
            $origin = [SmokeWindow+Point]::new()
            if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing video coordinates' }
            $x = [int]$reference[$waitLabel].Left - $origin.X + 3
            $y = [int]$reference[$waitLabel].Top - $origin.Y - 3
            $timer = [Diagnostics.Stopwatch]::StartNew()
            while ($image.GetPixel($x,$y).R -lt 140 -and $timer.ElapsedMilliseconds -lt 380) {
                Start-Sleep -Milliseconds 10
                $image.Dispose()
                $image = Get-WindowBitmap
            }
        }
        if ($name -eq 'changed' -and -not $Missing) {
            # Wait for the newly reported source sentence to be painted too.
            # Its final word extends beyond both the initial source and the
            # intermediate "Disponibilidad de la pieza sin confirmar" sentence.
            $origin = [SmokeWindow+Point]::new()
            if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing video coordinates' }
            $sentence = (Named 'Ningún par ha anunciado la pieza pendiente.').Current.BoundingRectangle
            if (-not $sentence -or $sentence.IsEmpty) { throw 'Missing completed peer explanation' }
            $watch = [Diagnostics.Stopwatch]::StartNew()
            do {
                $ink = 0
                for ($y = [int]$sentence.Top - $origin.Y; $y -lt [int]$sentence.Bottom - $origin.Y; $y++) {
                    for ($dx = 3; $dx -lt 16; $dx++) {
                        $pixel = $image.GetPixel([int]$sentence.Right - $origin.X - $dx, $y)
                        if ($pixel.G -gt 110 -and $pixel.B -gt 110) { $ink++ }
                    }
                }
                if ($ink -gt 4) { break }
                Start-Sleep -Milliseconds 15
                $image.Dispose()
                $image = Get-WindowBitmap
            } while ($watch.ElapsedMilliseconds -lt 1200)
            if ($ink -le 4) { throw 'Windows never painted the new peer status' }
        }
        $image.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        if ($name -eq 'changed') {
            $origin = [SmokeWindow+Point]::new()
            if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing video coordinates' }
            $title = $reference[$waitLabel]
            $button = $reference['Ver trackers']
            $area = [Drawing.Rectangle]::FromLTRB(
                [Math]::Max(0, [int]$title.Left - $origin.X - 18), [Math]::Max(0, [int]$title.Top - $origin.Y - 17),
                [Math]::Min($image.Width, [int]$title.Left - $origin.X + 380),
                [Math]::Min($image.Height, [int]$button.Bottom - $origin.Y + 16))
            $detail = $image.Clone($area, $image.PixelFormat)
            try { $detail.Save((Join-Path $Work 'detail.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $detail.Dispose() }
            if (-not $Missing) {
                $start = [Drawing.Point]::new([int]$title.Left - $origin.X, [int]$title.Top - $origin.Y)
                $bottom = [int]$button.Bottom - $origin.Y
                $before = [Drawing.Bitmap]::new((Join-Path $Work 'waiting.png'))
                try { $oldEdges = Notice-Edges $before $start $bottom }
                finally { $before.Dispose() }
                $newEdges = Notice-Edges $image $start $bottom
                if ($oldEdges -cne $newEdges) { throw "Painted notice edges moved: $oldEdges -> $newEdges" }
                return $newEdges
            }
        }
    } finally { $image.Dispose() }
}

function Test-BufferSources {
    Invoke-Button 'Cerrar estadísticas'
    $first = [long][IO.File]::ReadAllText((Join-Path $Work 'first-offset'))
    $next = $first + 65536
    $description = "Lectura pendiente en el byte {0} del archivo."
    $reference = Wait-Until 'sources for the withheld initial piece with a reserve armed' {
        $detail = ''
        $rows = Read-SourceControls ([ref]$detail)
        if ($detail -ceq 'Un par anuncia esta pieza.') {
            if ($rows.Count -ne 4) { throw "Incomplete source geometry before delivery: $($rows.Keys -join ', ')" }
            return $rows
        }
    }
    $initial = Get-UiDescription $windowHandle $waitLabel
    if ($initial -notmatch '^Lectura pendiente en el byte ([0-9]+) del archivo\.$' -or
        [long]$matches[1] -lt $first -or [long]$matches[1] -ge $next) {
        throw "The visible initial source does not point inside expected piece at byte $first ($initial)."
    }
    Save-SourceFrame 'waiting' $reference
    $samples = 0
    $confirmed = $false
    $longestGap = 0
    $previous = 0
    $detail = ''
    $clock = [Diagnostics.Stopwatch]::StartNew()
    [IO.File]::WriteAllText((Join-Path $Work 'first-burst'), '')
    do {
        $rows = Read-SourceControls ([ref]$detail)
        $samples++
        $now = $clock.ElapsedMilliseconds
        $longestGap = [Math]::Max([long]$longestGap, [long]($now - $previous))
        $previous = $now
        foreach ($name in $reference.Keys) {
            if (-not $rows.ContainsKey($name) -or -not $reference[$name].Equals($rows[$name])) {
                Save-SourceFrame 'changed' $reference -Missing
                throw "Buffer source controls moved while the next piece was missing: '$name' was $($reference[$name]), now $($rows[$name])."
            }
        }
        if ($detail -ceq 'Ningún par ha anunciado la pieza pendiente.') {
            $offset = Get-UiDescription $windowHandle $waitLabel
            if ($offset -ceq ($description -f $next)) {
                $confirmed = $true
                break
            }
        }
        Start-Sleep -Milliseconds 15
    } while ($clock.Elapsed.TotalSeconds -lt 7)
    if (-not $confirmed) { throw "The buffer did not identify the missing byte $next and its absent source: $offset / $detail" }
    if ($longestGap -ge 400) { throw "The observer left a ${longestGap}ms gap during the 450ms source transition" }
    $percent = Reserve-Percent
    if ($null -eq $percent -or $percent -le 0 -or $percent -ge 100) { throw "Expected a partial verified buffer, got $percent" }
    $edges = Save-SourceFrame 'changed' $reference
    Invoke-Button 'Ver pares'
    $piece = 1 + [int]($next / 65536)
    $null = Wait-Until "the inspector opens piece $piece, which the current peer has not advertised" {
        (Named "Pieza $piece") -and (Named 'Solo quienes la anuncian') -and
            (Playback-PiecePeer)
    }
    Save-SourceFrame 'inspector' $null
    Check-PlaybackActivity $piece
    return @{nextOffset=$next; piece=$piece; samples=$samples; longestGap=$longestGap; percent=$percent; edges=$edges}
}
