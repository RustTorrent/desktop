# Shared native selector checks for the peer list and the pending playback piece.
function Peer-ActivityValue {
    $field = Named 'Actividad del par'
    if (-not $field -or $field.Current.ControlType -ne [Windows.Automation.ControlType]::ComboBox) { return }
    $value = $field.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
    if ($value -is [string]) { return $value }
}

function Select-PeerActivity([string]$choice, [string]$menuImage, [int[]]$expectedCounts) {
    $field = Wait-Until 'named peer activity selector with an accessible value' {
        if (Peer-ActivityValue) { Named 'Actividad del par' }
    }
    $before = $field.Current.BoundingRectangle
    $search = Named 'Buscar un par'
    if ($search) {
        $searchBox = $search.Current.BoundingRectangle
        if ($searchBox.Width -lt 110 -or $searchBox.Left -lt $before.Right -or
            [Math]::Abs(($searchBox.Top + $searchBox.Bottom) - ($before.Top + $before.Bottom)) -gt 2) {
            throw "Peer search and activity fields are clipped, overlapping or vertically misaligned: $searchBox / $before"
        }
    }
    Open-FileView 'Actividad del par'
    [void](Wait-Until 'four full menu choices in logical order' {
        $previous = $null
        foreach ($name in 'Toda la actividad', 'Envían datos', 'Reciben datos', 'Sin tráfico') {
            $option = Named $name -Actionable
            if (-not $option -or -not $option.Current.IsEnabled) { return $false }
            $box = $option.Current.BoundingRectangle
            if ($box.Height -lt 30 -or ($previous -and ($box.Top -lt $previous.Bottom - 1 -or
                [Math]::Abs($box.Height - $previous.Height) -gt 1))) { return $false }
            $previous = $box
        }
        return $true
    })
    $options = 'Toda la actividad', 'Envían datos', 'Reciben datos', 'Sin tráfico'
    for ($index = 0; $index -lt $expectedCounts.Count; $index++) {
        $count = $expectedCounts[$index]
        $expected = if ($count -eq 1) { '1 par' } else { "$count pares" }
        $actual = Get-UiDescription $windowHandle $options[$index]
        if ($actual -cne $expected) { throw "Unexpected count for '$($options[$index])': $actual (expected $expected)." }
    }
    if ($menuImage) {
        Start-Sleep -Milliseconds 260
        $frame = Get-WindowBitmap -IncludeCaption
        try { $frame.Save((Join-Path $Work $menuImage), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $frame.Dispose() }
    }
    Invoke-Button $choice
    [void](Wait-Until "selected peer activity '$choice' with its menu closed" {
        (Peer-ActivityValue) -ceq $choice -and -not (Named 'Toda la actividad' -Actionable)
    })
    $after = (Named 'Actividad del par').Current.BoundingRectangle
    foreach ($edge in 'Left','Right','Top','Bottom') {
        if ([Math]::Abs($before.$edge - $after.$edge) -gt 1) {
            throw "Peer activity field moved at $edge after selecting '$choice': $before -> $after"
        }
    }
    if ($after.Height -lt 30) { throw "Undersized peer activity field: $after" }
    if ($Activity) {
        $geometry = [ordered]@{ value = $choice; left = $after.Left; right = $after.Right; top = $after.Top; bottom = $after.Bottom }
        ($geometry | ConvertTo-Json -Compress) | Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'activity.jsonl')
    }
}

function Check-ActivityRows([string]$choice, [string]$role, [int[]]$ports, [int]$down = -1, [int]$up = -1) {
    if ((Peer-ActivityValue) -cne $choice -or -not (Check-RoleView $role @(2,1,1,0) $ports)) { return $false }
    $view = Read-PeerView
    if ($ports -contains $IdlePort -and (-not (Check-Rate $view.Rows[$IdlePort] 'Bajada' $false) -or
        -not (Check-Rate $view.Rows[$IdlePort] 'Subida' $false))) { return $false }
    if ($down -ge 0 -and -not (Check-Rate $view.Rows[$Port] 'Bajada' ([bool]$down))) { return $false }
    if ($up -ge 0 -and -not (Check-Rate $view.Rows[$Port] 'Subida' ([bool]$up))) { return $false }
    return $true
}

function Test-PeerActivity {
    $allTraffic = 'Toda la actividad'
    $send = 'Envían datos'
    $receive = 'Reciben datos'
    $idle = 'Sin tráfico'
    $bothPeers = @($Port,$IdlePort)
    [void](Wait-Until 'two connected peers with two measured zero rates in the wide inspector' {
        Check-ActivityRows $allTraffic 'Todos' $bothPeers 0 0
    } 35)
    Select-PeerActivity $idle '' @(2,0,0,2)
    Invoke-Button 'Con piezas útiles'
    Invoke-Button 'Seeders 1'
    Enter-SearchText 'Buscar un par' 'qbittorrent'
    [void](Wait-Until 'idle filter intersects role, useful pieces and client search' {
        Check-ActivityRows $idle 'Seeders' @($IdlePort)
    })
    Select-PeerActivity $idle '' @(1,0,0,1)
    Invoke-Button 'Borrar búsqueda'
    Enter-SearchText 'Buscar un par' ([string]$Port)
    [void](Wait-Until 'the other endpoint does not match the idle seeder' {
        (Check-ActivityRows $idle 'Seeders' @()) -and (Named 'Quitar filtros')
    })
    Invoke-Button 'Quitar filtros'
    [void](Wait-Until 'reset restored all filters and endpoints' { Check-ActivityRows $allTraffic 'Todos' $bothPeers 0 0 })

    Select-PeerActivity $send
    [void](Wait-Until 'no sender while both connected sockets are idle' { Check-ActivityRows $send 'Todos' @() })
    [IO.File]::WriteAllText((Join-Path $Work 'activity-send'), '')
    [void](Wait-Until 'a sending peer appears without reselecting the filter' { Check-ActivityRows $send 'Todos' @($Port) 1 0 } 25)
    if ($Capture) { Save-PeerPanel 'peers.png' }
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 720, 650, $true)
    [void](Wait-Until 'compact table retains both traffic columns and its active selector' { (Check-Headers $false) -and (Peer-ActivityValue) -ceq $send })
    $menu = if ($CaptureCompact) { 'activity-menu.png' }
    Select-PeerActivity $receive $menu @(2,1,0,1)
    [void](Wait-Until 'a sender alone is absent from receiving' { Check-ActivityRows $receive 'Todos' @() })
    [IO.File]::WriteAllText((Join-Path $Work 'activity-both'), '')
    [void](Wait-Until 'bidirectional peer appears among receivers' { Check-ActivityRows $receive 'Todos' @($Port) 1 1 } 25)
    Select-PeerActivity $send '' @(2,1,1,1)
    [void](Wait-Until 'the same bidirectional peer is also a sender' { Check-ActivityRows $send 'Todos' @($Port) 1 1 } 25)
    if ($CaptureCompact) { Save-PeerPanel 'activity-compact.png' }
    [IO.File]::WriteAllText((Join-Path $Work 'activity-receive'), '')
    [void](Wait-Until 'upload-only peer disappears from senders without changing the filter' { Check-ActivityRows $send 'Todos' @() } 25)
    Select-PeerActivity $receive
    [void](Wait-Until 'only the actual receiver of verified bytes remains' { Check-ActivityRows $receive 'Todos' @($Port) 0 1 } 25)
    Select-PeerActivity $idle '' @(2,0,1,1)
    [void](Wait-Until 'only the independent idle seed remains during upload' { Check-ActivityRows $idle 'Todos' @($IdlePort) })
    [IO.File]::WriteAllText((Join-Path $Work 'activity-stop'), '')
    [void](Wait-Until 'both measured zero-rate peers return without reselecting idle' { Check-ActivityRows $idle 'Todos' $bothPeers 0 0 } 25)
    Select-PeerActivity $allTraffic
    [void](Wait-Until 'all connected peers restored after the round trip' { Check-ActivityRows $allTraffic 'Todos' $bothPeers 0 0 })
}
