# Worker on the unshown desktop created by smoke_windows_peers.py.
param([string]$Application, [string]$Work, [int]$Port, [switch]$Capture, [switch]$RoleFilters,
      [int]$PartialPort, [int]$ChangingPort, [switch]$CaptureCompact, [switch]$Needed, [int]$ElsewherePort,
      [switch]$Activity, [int]$IdlePort, [switch]$Follow, [switch]$DisposableClipboard)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
if ($Activity -or $Follow) { . (Join-Path $PSScriptRoot 'smoke_windows_peer_activity.ps1') }
if ($Follow) {
    . (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
    . (Join-Path $PSScriptRoot 'smoke_windows_peer_follow.ps1')
}
$app = $null
$windowHandle = [IntPtr]::Zero

function Check-Headers([bool]$wide) {
    $elements = @(Controls)
    $address = $elements | Where-Object { $_.Current.Name -ceq 'Ordenar por Dirección' } | Select-Object -First 1
    if (-not $address) { return $false }
    $top = $address.Current.BoundingRectangle.Top
    $headings = @($elements | Where-Object {
        $_.Current.Name -like 'Ordenar por *' -and [Math]::Abs($_.Current.BoundingRectangle.Top - $top) -lt 2
    } | ForEach-Object { $_.Current.Name })
    $required = @('Ordenar por Dirección','Ordenar por Disponibilidad','Ordenar por Bajada','Ordenar por Subida')
    if ($wide) { $required += @('Ordenar por Cliente','Ordenar por Tipo','Ordenar por Piezas útiles') }
    if ($headings.Count -ne $required.Count) { return $false }
    foreach ($label in $required) { if ($headings -cnotcontains $label) { return $false } }
    return $true
}

function Peer-Label {
    foreach ($item in (Controls)) {
        $name = $item.Current.Name
        if ($name -like "Dirección 127.0.0.1:${Port},*") { return $name }
    }
}

function Check-Rate([string]$row, [string]$direction, [bool]$moving) {
    $match = [regex]::Match($row, ('(?:^|, ){0} (\d+(?:[,.]\d+)?)\s*([KMGT]?i?B)/s(?:, |$)' -f $direction))
    if (-not $match.Success) { return $false }
    return [bool]($match.Groups[1].Value -match '[1-9]') -eq $moving
}

function Read-PeerView {
    $rows = @{}
    $labels = @{}
    foreach ($node in (Controls)) {
        $label = Label $node
        if ($label -match '^Dirección 127\.0\.0\.1:(\d+),') { $rows[[int]$matches[1]] = $label }
        elseif ($label) { $labels[$label] = $node }
    }
    return @{ Rows = $rows; Labels = $labels }
}

function Check-RoleView($active, [int[]]$counts, [int[]]$ports) {
    $names = @('Todos', 'Seeders', 'Leechers', 'Sin identificar')
    $bounds = @()
    $view = Read-PeerView
    $search = $view.Labels['Buscar un par']
    if (-not $search) { return $false }
    foreach ($i in 0..3) {
        $label = "$($names[$i]) $($counts[$i])"
        $node = $view.Labels[$label]
        if (-not $node -or $node.Current.ControlType -ne [Windows.Automation.ControlType]::RadioButton) { return $false }
        $item = $null
        if ($node.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$item)) {
            $selected = $item.Current.IsSelected
        } elseif ($node.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$item)) {
            $selected = $item.Current.ToggleState -eq [Windows.Automation.ToggleState]::On
        } else { return $false }
        if ($selected -ne ($names[$i] -ceq $active)) { return $false }
        $box = $node.Current.BoundingRectangle
        if ($box.IsEmpty -or $box.Width -lt 24 -or $box.Height -lt 18) { return $false }
        foreach ($other in @($search.Current.BoundingRectangle) + $bounds) {
            $overlap = [Windows.Rect]::Intersect($box, $other)
            if ($overlap.Width -gt 1 -and $overlap.Height -gt 1) { return $false }
        }
        $bounds += $box
    }
    $rows = $view.Rows
    if ($rows.Count -ne $ports.Count) { return $false }
    foreach ($p in $ports) { if (-not $rows.ContainsKey($p)) { return $false } }
    return $true
}

function Save-PeerPanel($filename) {
    $address = (Named 'Ordenar por Dirección').Current.BoundingRectangle
    $up = (Named 'Ordenar por Subida').Current.BoundingRectangle
    $tab = (Named 'Pares').Current.BoundingRectangle
    $rows = @(Controls | Where-Object { $_.Current.Name -like 'Dirección 127.0.0.1:*' })
    $bottom = ($rows | ForEach-Object { $_.Current.BoundingRectangle.Bottom } | Measure-Object -Maximum).Maximum
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Window closed while capturing peer panel' }
    $frame = Get-WindowBitmap
    try {
        $crop = [Drawing.Rectangle]::FromLTRB(
            [Math]::Max(0, [Math]::Floor($address.Left - $origin.X) - 6),
            [Math]::Max(0, [Math]::Floor($tab.Top - $origin.Y) - 5),
            [Math]::Min($frame.Width, [Math]::Ceiling($up.Right - $origin.X) + 6),
            [Math]::Min($frame.Height, [Math]::Ceiling($bottom - $origin.Y) + 6))
        $panel = $frame.Clone($crop, $frame.PixelFormat)
        try { $panel.Save((Join-Path $Work $filename), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $panel.Dispose() }
    } finally { $frame.Dispose() }
}

function Check-Needed([hashtable]$counts, [int]$missing, [int]$unique) {
    $rows = (Read-PeerView).Rows
    if ($rows.Count -ne $counts.Count) { return $false }
    foreach ($connection in $counts.Keys) {
        $value = $counts[$connection]
        $expected = if ($null -eq $value) { 'Sin anunciar' } else { "$value de $missing pendientes" }
        if (-not $rows.ContainsKey($connection) -or $rows[$connection] -notlike "*Piezas útiles $expected*") {
            return $false
        }
    }
    $description = Get-UiDescription $windowHandle 'Cobertura de los pares'
    $description -ceq "$unique de $missing piezas pendientes anunciadas por los pares conectados."
}

function Ordered-PeerPorts {
    $ordered = @((Controls) | Where-Object { $_.Current.Name -like 'Dirección 127.0.0.1:*' } |
        Sort-Object { $_.Current.BoundingRectangle.Top } | ForEach-Object {
            if ($_.Current.Name -match '^Dirección 127\.0\.0\.1:(\d+),') { $matches[1] }
        })
    $ordered -join ','
}

function Test-Needed {
    $null = Wait-Until 'four live loopback peers and four distinct announcements' {
        $rows = (Read-PeerView).Rows
        $rows.Count -eq 4 -and $rows[$Port] -like '*30 de 30 piezas*' -and
            $rows[$PartialPort] -like '*17 de 30 piezas*' -and
            $rows[$ElsewherePort] -like '*12 de 30 piezas*' -and $rows[$ChangingPort] -like '*Sin anunciar*'
    } 35
    $initial = @{$Port=18; $PartialPort=9; $ElsewherePort=0; $ChangingPort=$null}
    $filter = 'Con piezas útiles'
    $null = Wait-Until 'known, zero and unknown useful pieces in the live Windows inspector' {
        (Named $filter) -and (Check-Headers $true) -and (Check-Needed $initial 18 18)
    }
    Invoke-Button 'Ordenar por Piezas útiles'
    $null = Wait-Until 'most useful peer first, unknown after known zero' {
        (Ordered-PeerPorts) -ceq "$Port,$PartialPort,$ElsewherePort,$ChangingPort"
    }
    Invoke-Button 'Ordenar por Piezas útiles'
    $null = Wait-Until 'known zero before useful peers, unknown still last' {
        (Ordered-PeerPorts) -ceq "$ElsewherePort,$PartialPort,$Port,$ChangingPort"
    }
    Invoke-Button $filter
    $null = Wait-Until 'a full peer and a partial peer can provide missing pieces' {
        Check-Needed @{$Port=18; $PartialPort=9} 18 18
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 720, 650, $true)
    $null = Wait-Until 'compact useful-piece header and both filtered results' {
        (Named 'Ordenar por Piezas útiles') -and (Check-Needed @{$Port=18; $PartialPort=9} 18 18)
    }
    if ($CaptureCompact) { Save-PeerPanel 'peer-needed-compact.png' }
    Invoke-Button 'Leechers 2'
    Enter-SearchText 'Buscar un par' 'transmission'
    $null = Wait-Until 'role and client search intersect while coverage still includes the full swarm' {
        Check-Needed @{$PartialPort=9} 18 18
    }
    Invoke-Button 'Borrar búsqueda'
    Enter-SearchText 'Buscar un par' 'libtorrent'
    $null = Wait-Until 'a matching client with zero useful pieces is filtered out' {
        (Named 'Quitar filtros') -and (Check-Needed @{} 18 18)
    }
    Invoke-Button 'Quitar filtros'
    $null = Wait-Until 'all four original connections restored' { Check-Needed $initial 18 18 }

    # Swap equally sized files. The total missing stays 18 while each peer's
    # overlap with those exact piece indices must be recomputed.
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 1400, 780, $true)
    Invoke-Button 'Archivos'
    Invoke-Button 'Elegir archivos…'
    $null = Wait-Until 'file editor ready for selection' { Named '4 de 5 archivos seleccionados' } 30
    Invoke-Button 'Seleccionar Resumen.txt' 30
    Invoke-Button 'Expandir Mapas'
    Invoke-Button 'Seleccionar Mapas/Reserva.txt'
    Invoke-Button 'Guardar'
    $null = Wait-Until 'file selection saved' { -not (Named 'Guardar') -and (Named 'Elegir archivos…') }
    Invoke-Button 'Pares'
    $null = Wait-Until 'selected range changed at an unchanged missing-piece count' {
        Check-Needed @{$Port=18; $PartialPort=5; $ElsewherePort=6; $ChangingPort=$null} 18 18
    }
    [IO.File]::WriteAllText((Join-Path $Work 'first-piece'), '')
    $null = Wait-Until 'advertised piece 12 is requested and remains missing until verification' {
        (Test-Path -LiteralPath (Join-Path $Work 'request-in-flight')) -and
            (Check-Needed @{$Port=18; $PartialPort=5; $ElsewherePort=6; $ChangingPort=1} 18 18)
    } 30
    [IO.File]::WriteAllText((Join-Path $Work 'release-piece'), '')
    $null = Wait-Until 'verified bytes reduce the numerator and denominator once' {
        Check-Needed @{$Port=17; $PartialPort=4; $ElsewherePort=6; $ChangingPort=0} 17 17
    } 25
    [IO.File]::WriteAllText((Join-Path $Work 'disconnect-seed'), '')
    $null = Wait-Until 'two overlapping advertisements cover eight distinct missing pieces' {
        Check-Needed @{$PartialPort=4; $ElsewherePort=6; $ChangingPort=0} 17 8
    } 25
    if ($Capture) { Save-PeerPanel 'peer-needed.png' }
    Enter-SearchText 'Buscar un par' 'transmission'
    $null = Wait-Until 'search leaves four pieces visible and eight covered by the connected peers' {
        Check-Needed @{$PartialPort=4} 17 8
    }
}

function Test-RoleFilters {
    $original = @(3, 1, 1, 1)
    $partial = @(3, 1, 2, 0)
    $complete = @(3, 2, 1, 0)
    $allPorts = @($Port, $PartialPort, $ChangingPort)
    $null = Wait-Until 'three simultaneously connected peers with independently measured roles' {
        $rows = (Read-PeerView).Rows
        $rows.Count -eq 3 -and $rows[$Port] -like '*Tipo Seeder,*30 de 30 piezas*' -and
            $rows[$PartialPort] -like '*Tipo Leecher,*15 de 30 piezas*' -and
            $rows[$ChangingPort] -like '*Tipo Sin identificar,*Sin anunciar*'
    } 35
    $null = Wait-Until 'four selectable role controls with all three peer rows' { Check-RoleView 'Todos' $original $allPorts }
    if ($Capture) { Save-PeerPanel 'peer-roles.png' }
    Invoke-Button 'Seeders 1'
    $null = Wait-Until 'only the connected seeder' { Check-RoleView 'Seeders' $original @($Port) }
    Invoke-Button 'Sin identificar 1'
    $null = Wait-Until 'only the peer awaiting its first piece announcement' { Check-RoleView 'Sin identificar' $original @($ChangingPort) }
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 720, 650, $true)
    $null = Wait-Until 'compact filter controls and the same selected peer' {
        (Check-Headers $false) -and (Check-RoleView 'Sin identificar' $original @($ChangingPort))
    }
    [IO.File]::WriteAllText((Join-Path $Work 'first-piece'), '')
    $null = Wait-Until 'unknown filter empties as its peer sends HAVE' {
        (Check-RoleView 'Sin identificar' $partial @()) -and (Named 'Quitar filtros')
    }
    Invoke-Button 'Leechers 2'
    $null = Wait-Until 'both partial peers, including the new HAVE' {
        (Check-RoleView 'Leechers' $partial @($PartialPort, $ChangingPort)) -and
            (Read-PeerView).Rows[$ChangingPort] -like '*1 de 30 piezas*'
    }
    if ($CaptureCompact) { Save-PeerPanel 'peer-roles-compact.png' }
    Enter-SearchText 'Buscar un par' ([string]$ChangingPort)
    $null = Wait-Until 'address search narrows the chosen role' { Check-RoleView 'Leechers' $partial @($ChangingPort) }
    [IO.File]::WriteAllText((Join-Path $Work 'remaining-pieces'), '')
    $null = Wait-Until 'new seeder leaves the address and leecher intersection' {
        (Check-RoleView 'Leechers' $complete @()) -and (Named 'Ningún par coincide con los filtros.')
    }
    Invoke-Button 'Seeders 2'
    $null = Wait-Until 'address search still matches only the newly complete peer' {
        (Check-RoleView 'Seeders' $complete @($ChangingPort)) -and (Read-PeerView).Rows[$ChangingPort] -like '*30 de 30 piezas*'
    }
    Invoke-Button 'Trackers'
    $null = Wait-Until 'tracker reports its own 41 seeders and 17 leechers' {
        Controls | Where-Object { $_.Current.Name -like '*Tracker*127.0.0.1*Seeders 41, Leechers 17*' } | Select-Object -First 1
    }
    Invoke-Button 'Pares'
    $null = Wait-Until 'returning to peers preserves role and search' { Check-RoleView 'Seeders' $complete @($ChangingPort) }
    Invoke-Button 'Sin identificar 0'
    Invoke-Button 'Quitar filtros'
    $null = Wait-Until 'reset clears the query and returns all peers' {
        $edit = Named 'Buscar un par'
        $edit -and (Check-RoleView 'Todos' $complete $allPorts) -and
            $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq ''
    }
    Invoke-Button 'Seeders 2'
    Enter-SearchText 'Buscar un par' 'deluge'
    $null = Wait-Until 'matched client name on the complete peer' { Check-RoleView 'Seeders' $complete @($ChangingPort) }
    Invoke-Button 'Cuaderno de mareas'
    Invoke-Button 'Pares'
    $null = Wait-Until 'paused torrent keeps its empty inspector compact' {
        $view = Read-PeerView
        $view.Labels.ContainsKey('Transferencia en pausa.') -and -not $view.Labels.ContainsKey('Buscar un par') -and
            -not $view.Labels.ContainsKey('Todos 0') -and -not $view.Labels.ContainsKey('Ordenar por Dirección')
    }
    Invoke-Button 'Atlas de costa'
    Invoke-Button 'Pares'
    $null = Wait-Until 'another torrent starts a fresh peer view' {
        $edit = Named 'Buscar un par'
        $edit -and (Check-RoleView 'Todos' $complete $allPorts) -and
            $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq ''
    }
}

function Test-DirectionalRates {
    [void](Wait-Until '15 real pieces of 30, excluding bitfield padding' {
        (Peer-Label) -match 'Disponibilidad 50(?:[,.]0)?\s*%.*15 de 30 piezas'
    } 35)
    [IO.File]::WriteAllText((Join-Path $Work 'start-down'), '')
    $down = Wait-Until 'downloading from peer with zero upload' {
        $row = Peer-Label
        if ((Check-Rate $row 'Bajada' $true) -and (Check-Rate $row 'Subida' $false)) { $row }
    } 20
    if ($Capture) {
        $image = Get-WindowBitmap
        try { $image.Save((Join-Path $Work 'peers.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 720, 650, $true)
    [void](Wait-Until 'compact peer table preserves directional columns' { Check-Headers $false })
    [IO.File]::WriteAllText((Join-Path $Work 'start-up'), '')
    $up = Wait-Until 'uploading to peer with zero download' {
        $row = Peer-Label
        if ((Check-Rate $row 'Bajada' $false) -and (Check-Rate $row 'Subida' $true) -and $row -match '15 de 30 piezas') { $row }
    } 25
    [IO.File]::WriteAllLines((Join-Path $Work 'measurements.txt'), [string[]]@($down,$up))
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'library' {
        $hwnd = [SmokeWindow]::Find($app.Id)
        if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 1400, 780, $true)
    Invoke-Button 'Atlas de costa' 25
    Invoke-Button 'Pares'
    Invoke-Button 'Reanudar'
    if (-not $Needed) { [void](Wait-Until 'wide peer table headers' { Check-Headers $true }) }
    if ($Follow) {
        Test-PeerFollow
    } elseif ($Activity) {
        Test-PeerActivity
    } elseif ($Needed) {
        Test-Needed
    } elseif ($RoleFilters) {
        Test-RoleFilters
    } else {
        Test-DirectionalRates
    }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not exit normally'
    }
    $code = 0
} catch {
    $detail = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        if ($Follow) {
            if ($script:followPointer) { $detail += [Environment]::NewLine + $script:followPointer }
            try { $detail += [Environment]::NewLine + ((Read-FollowFields) | ConvertTo-Json -Compress) } catch {}
        }
        if ($Activity -or $Follow) {
            try {
                $frame = Get-WindowBitmap -IncludeCaption
                try { $frame.Save((Join-Path $Work 'failure.png'), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $frame.Dispose() }
            } catch {}
        }
        try { $detail += [Environment]::NewLine + ((Controls | ForEach-Object {
            $name = Label $_
            if ($name -and -not $_.Current.IsEnabled) { "$name [disabled]" } else { $name }
        }) -join ' | ') } catch {}
    }
    $detail | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    $code = 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $code
