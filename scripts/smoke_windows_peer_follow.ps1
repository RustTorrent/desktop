# A row can move between UI Automation calls as rates change. Look it up by socket.
function Follow-Row([string]$address) {
    (Controls) | Where-Object { $_.Current.Name -like "Dirección ${address},*" } | Select-Object -First 1
}

function Open-FollowCard([string]$address, [switch]$WithKeyboard) {
    $row = Wait-Until "peer row $address" { Follow-Row $address }
    if ($WithKeyboard) {
        $row.SetFocus()
        $null = Wait-Until 'the requested socket has keyboard focus' { (Follow-Row $address).Current.HasKeyboardFocus }
        Invoke-Modified 16 {
            [SelectionModifier]::ModifierEvent($windowHandle, 0x79, $true)
            [SelectionModifier]::ModifierEvent($windowHandle, 0x79, $false)
            $null = Wait-Until 'peer details opened with Shift+F10' { Named 'Seguir conexión' -Actionable }
        }
    } else {
        $box = $row.Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if ($box.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing bounds for peer context menu' }
        [void][SmokeWindow]::PostMessage($windowHandle,0x86,[IntPtr]1,[IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle,7,[IntPtr]::Zero,[IntPtr]::Zero)
        $row.SetFocus()
        $null = Wait-Until 'peer row ready for native pointer input' { (Follow-Row $address).Current.HasKeyboardFocus }
        $null = Wait-Until "right-click opened the menu for the exact socket $address" {
            # A live row may be repainted between UIA enumeration and pointer delivery.
            # Never right-click through a popup; an unexpected socket must fail below.
            if ((Named 'Copiar dirección' -Actionable) -or (Named 'Seguir conexión' -Actionable)) { return $true }
            $target = Follow-Row $address
            if (-not $target) { return $false }
            $box = $target.Current.BoundingRectangle
            $x = [int]($box.Left + 25 - $origin.X)
            $y = [int](($box.Top + $box.Bottom) / 2 - $origin.Y)
            $point = [IntPtr](($y -shl 16) -bor $x)
            $script:followPointer = "Peer row $address at $box, client origin $($origin.X),$($origin.Y); right-click at $x,$y"
            [void][SmokeWindow]::PostMessage($windowHandle,0x200,[IntPtr]::Zero,[IntPtr]($point.ToInt64() + 1))
            foreach ($message in 0x200,0x204,0x205) {
                $flags = if ($message -eq 0x204) { 2 } else { 0 }
                if (-not [SmokeWindow]::PostMessage($windowHandle,$message,[IntPtr]$flags,$point)) { throw 'Peer row pointer message failed' }
            }
            Start-Sleep -Milliseconds 200
            (Named 'Copiar dirección' -Actionable) -or (Named 'Seguir conexión' -Actionable)
        }
    }
    $null = Wait-Until 'peer popup identifies the chosen socket before opening it' {
        (Named $address) -and (Named 'Seguir conexión' -Actionable)
    }
    Invoke-Button 'Seguir conexión'
    $null = Wait-Until 'back, address and copy control in the connection card' {
        $back = Named 'Volver a los pares' -Actionable
        $copy = Named 'Copiar dirección' -Actionable
        $title = Named $address
        if (-not $title -or -not $copy -or -not $back -or -not $back.Current.HasKeyboardFocus) { return $false }
        $a = $back.Current.BoundingRectangle
        $b = $title.Current.BoundingRectangle
        $c = $copy.Current.BoundingRectangle
        return ($a.Height -ge 30 -and [Math]::Abs($a.Height - $c.Height) -le 1 -and
            $a.Right -le $b.Left + 1 -and $b.Right -le $c.Left + 1 -and
            [Math]::Abs($a.Top - $c.Top) -le 1 -and -not (Named 'Seguir conexión'))
    }
}

function Read-FollowFields {
    $copy = Named 'Copiar dirección' -Actionable
    if (-not $copy) { return @{} }
    $top = $copy.Current.BoundingRectangle.Bottom
    $visible = @(foreach ($node in (Controls)) {
        if ($node.Current.ControlType -ne [Windows.Automation.ControlType]::Text) { continue }
        $box = $node.Current.BoundingRectangle
        if ($box.IsEmpty -or $box.Top -lt $top) { continue }
        $value = $node.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
        if ($value -isnot [string] -or -not $value) { $value = $node.Current.Name }
        [PSCustomObject]@{ Text = $value; Box = $box }
    })
    $fields = @{}
    foreach ($title in 'Cliente','Tipo','Esta pieza','Disponibilidad','Piezas útiles','Bajada','Subida','Recibido','Enviado') {
        $label = $visible | Where-Object { $_.Text -ceq $title } | Sort-Object { $_.Box.Left } | Select-Object -First 1
        if (-not $label) { continue }
        $value = $visible | Where-Object {
            $_.Box.Left -ge $label.Box.Right - 1 -and [Math]::Abs($_.Box.Top - $label.Box.Top) -le 1
        } | Sort-Object { $_.Box.Left } | Select-Object -First 1
        if ($value) { $fields[$title] = $value.Text }
    }
    return $fields
}

function Save-FollowCard([string]$name) {
    Start-Sleep -Milliseconds 220
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $Work $name), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
    $back = (Named 'Volver a los pares').Current.BoundingRectangle
    $copy = (Named 'Copiar dirección').Current.BoundingRectangle
    $tab = (Named 'Pares' -Actionable).Current.BoundingRectangle
    $last = (Named 'Enviado').Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Connection card closed while capturing it' }
    $frame = Get-WindowBitmap
    try {
        $bounds = [Drawing.Rectangle]::FromLTRB([Math]::Max(0, [int]($back.Left - $origin.X) - 6),
            [Math]::Max(0, [int]($tab.Top - $origin.Y) - 4), [Math]::Min($frame.Width, [int]($copy.Right - $origin.X) + 6),
            [Math]::Min($frame.Height, [int]($last.Bottom - $origin.Y) + 10))
        $panel = $frame.Clone($bounds, $frame.PixelFormat)
        try { $panel.Save((Join-Path $Work ($name.Replace('.png','-panel.png'))), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $panel.Dispose() }
    } finally { $frame.Dispose() }
}

function Check-CopyPadding([string]$size) {
    $button = (Named 'Copiar dirección' -Actionable).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if ($button.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing Copy button coordinates' }
    $left = [int]($button.Left - $origin.X)
    $right = [int]($button.Right - $origin.X)
    $top = [int]($button.Top - $origin.Y)
    $bottom = [int]($button.Bottom - $origin.Y)
    $first = $right
    $last = $left
    $image = Get-WindowBitmap
    try {
        $background = $image.GetPixel([int](($left + $right) / 2), $top + 4)
        for ($y = $top + 4; $y -lt $bottom - 4; $y++) {
            for ($x = $left + 2; $x -lt $right - 2; $x++) {
                $pixel = $image.GetPixel($x,$y)
                if ([Math]::Abs([int]$pixel.G - [int]$background.G) -ge 65) {
                    $first = [Math]::Min($first,$x)
                    $last = [Math]::Max($last,$x)
                }
            }
        }
    } finally { $image.Dispose() }
    $leading = $first - $left
    $trailing = $right - 1 - $last
    if ($last - $first -lt 40 -or [Math]::Min($leading,$trailing) -lt 11 -or [Math]::Abs($leading - $trailing) -gt 3) {
        throw "Copy address painted text margins in $size were $leading and $trailing px, text bounds $first..$last."
    }
    @{window=$size; width=$right-$left; height=$bottom-$top; leading=$leading; trailing=$trailing} | ConvertTo-Json -Compress |
        Add-Content -LiteralPath (Join-Path $Work 'follow-geometry.jsonl') -Encoding UTF8
}

function Test-PeerFollow {
    $address = "127.0.0.1:$Port"
    $null = Wait-Until 'two peers have measured zero rates' { Check-ActivityRows 'Toda la actividad' 'Todos' @($Port,$IdlePort) 0 0 } 35
    Invoke-Button 'Leechers 1'
    Invoke-Button 'Con piezas útiles'
    Enter-SearchText 'Buscar un par' ([string]$Port)
    Select-PeerActivity 'Sin tráfico'
    $null = Wait-Until 'one filtered leecher before opening its connection' { Check-ActivityRows 'Sin tráfico' 'Leechers' @($Port) 0 0 }
    Open-FollowCard $address
    $null = Wait-Until 'the card shows the leecher, its real pieces and zero counters before payload' {
        $v = Read-FollowFields
        $v['Cliente'] -ceq 'RustTorrent Test Peer' -and $v['Tipo'] -ceq 'Leecher' -and $v['Disponibilidad'] -like '*15 de 30 piezas' -and
            $v['Piezas útiles'] -like '15 de 18 pendientes' -and $v['Recibido'] -ceq '0 B' -and $v['Enviado'] -ceq '0 B'
    }
    [IO.File]::WriteAllText((Join-Path $Work 'follow-moving'), '')
    $null = Wait-Until 'the same card shows bidirectional rates and payload totals without reopening' {
        $v = Read-FollowFields
        $v['Bajada'] -match '[1-9].*B/s$' -and $v['Subida'] -match '[1-9].*B/s$' -and
            $v['Recibido'] -match '[1-9].*B$' -and $v['Enviado'] -match '[1-9].*B$' -and (Named $address)
    } 25
    Check-CopyPadding 'wide'
    if ($Capture) { Save-FollowCard 'peers.png' }
    [IO.File]::WriteAllText((Join-Path $Work 'follow-idle'), '')
    $saved = Wait-Until 'both measured rates return to zero and totals remain available' {
        $v = Read-FollowFields
        if ($v['Bajada'] -ceq '0 B/s' -and $v['Subida'] -ceq '0 B/s' -and
            $v['Recibido'] -match '[1-9].*B$' -and $v['Enviado'] -match '[1-9].*B$') { $v }
    } 25
    [TrackerText]::Press($windowHandle, 0x1b)
    $null = Wait-Until 'Escape restored the original filtered peer row and its keyboard focus' {
        $row = Follow-Row $address
        $row -and $row.Current.HasKeyboardFocus -and (Check-ActivityRows 'Sin tráfico' 'Leechers' @($Port)) -and
            (Named 'Buscar un par').GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq [string]$Port
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 720, 650, $true)
    Open-FollowCard $address -WithKeyboard
    Check-CopyPadding 'compact'
    if ($CaptureCompact) { Save-FollowCard 'follow-compact.png' }
    if ($DisposableClipboard) {
        Add-Type -AssemblyName System.Windows.Forms
        [Windows.Forms.Clipboard]::SetText('RustTorrent disposable peer smoke')
        Invoke-Button 'Copiar dirección'
        $null = Wait-Until 'copy writes the full address and port and leaves the card open' {
            [Windows.Forms.Clipboard]::GetText() -ceq $address -and (Named 'Volver a los pares')
        }
    }
    [IO.File]::WriteAllText((Join-Path $Work 'follow-disconnect'), '')
    $null = Wait-Until 'the disconnected card retains the last totals and clears both live rates' {
        $v = Read-FollowFields
        (Named 'Conexión finalizada') -and (Named 'Últimos datos observados antes de la desconexión.') -and
            (Named $address) -and $v['Bajada'] -ceq '—' -and $v['Subida'] -ceq '—' -and
            $v['Recibido'] -ceq $saved['Recibido'] -and $v['Enviado'] -ceq $saved['Enviado']
    } 25
    if ($CaptureCompact) { Save-FollowCard 'follow-ended.png' }
    @{received=$saved['Recibido']; sent=$saved['Enviado']} | ConvertTo-Json |
        Set-Content -LiteralPath (Join-Path $Work 'follow-observed.json') -Encoding UTF8
    Invoke-Button 'Volver a los pares'
    $null = Wait-Until 'return keeps the filtered empty list while the other peer is connected' {
        (Named 'Ordenar por Dirección').Current.HasKeyboardFocus -and (Peer-ActivityValue) -ceq 'Sin tráfico' -and
            (Check-RoleView 'Leechers' @(1,1,0,0) @()) -and
            (Named 'Buscar un par').GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq [string]$Port
    }
    Invoke-Button 'Quitar filtros'
    $null = Wait-Until 'the surviving peer is a different connected seeder' { Check-RoleView 'Todos' @(1,1,0,0) @($IdlePort) }
}
