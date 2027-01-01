# A partially verified film restored with the same space hold as a real import.
$storageFilm = 'Coleccion/Rodaje/Estudio de movimiento.avi'
$storageSibling = 'Archivo/Estudio de movimiento.avi'

if ($StorageHold -in 'compact','shared') {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class StorageTarget {
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(long point);
    [DllImport("user32.dll")] private static extern int GetWindowLongW(IntPtr hwnd, int index);
    public static bool Pinned(IntPtr window) { return (GetWindowLongW(window, -20) & 8) != 0; }
}
'@
}

function Get-StorageControl([string]$label) {
    $root = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $label)
    return $root.FindFirst($descendants, $condition)
}

function Test-SharedHold {
    $description = Get-UiDescription $windowHandle 'Cuaderno de rodaje' -Focusable
    $description -clike 'Esperando espacio*' -and
        (Get-StorageControl 'Cancelar espera').Current.IsEnabled -and
        -not (Get-StorageControl 'Descargar ahora') -and -not (Get-StorageControl 'Reanudar ahora') -and
        ((Controls) | Where-Object { $_.Current.Name -clike 'Otras descargas necesitan *. Faltan * para completar todas.' })
}

function Set-StorageWindowActive {
    # UI Automation doesn't bring the receiver to the foreground on an unshown desktop.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
}

function Get-StorageTarget([string]$label, [IntPtr]$overlap = [IntPtr]::Zero) {
    $node = Get-StorageControl $label
    if (-not $node -or -not $node.Current.IsEnabled -or $node.Current.IsOffscreen) { return }
    $row = $node.Current.BoundingRectangle
    $client = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing window bounds' }
    if ($row.IsEmpty -or $row.Width -lt 8 -or $row.Height -lt 8 -or
        $row.Left -lt $origin.X -or $row.Top -lt $origin.Y -or
        $row.Right -gt $origin.X + $client.Right -or $row.Bottom -gt $origin.Y + $client.Bottom) { return }
    $x = [long]($row.Left + $row.Width / 2)
    $y = [long]($row.Top + $row.Height / 2)
    if ($overlap -ne [IntPtr]::Zero) {
        $frame = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($overlap, [ref]$frame) -or
            $x -lt $frame.Left -or $x -ge $frame.Right -or $y -lt $frame.Top -or $y -ge $frame.Bottom) {
            throw "'$label' at $x,$y is outside the intended player overlap"
        }
    }
    # Never activate the target until Windows itself reports the intended
    # HWND on top. UI Automation can invoke a button behind another window.
    if ([StorageTarget]::WindowFromPoint(($y -shl 32) -bor ($x -band 0xffffffffL)) -eq $windowHandle) {
        return [IntPtr]((($y - $origin.Y) -shl 16) -bor ($x - $origin.X))
    }
}

function Click-StorageTarget([string]$label, [IntPtr]$overlap = [IntPtr]::Zero) {
    $point = Wait-Until "uncovered pointer target '$label'" { Get-StorageTarget $label $overlap }
    Set-StorageWindowActive
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point.ToInt64() + 1))
    foreach ($message in 0x200, 0x201, 0x202) {
        $keys = if ($message -eq 0x201) { 1 } else { 0 }
        if (-not [SmokeWindow]::PostMessage($windowHandle, $message, [IntPtr]$keys, $point)) {
            throw "Could not click '$label'"
        }
    }
}

function Storage-PlayerWindow($manager) {
    Wait-Until 'separate player for the same film' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'Estudio de movimiento.avi · RustTorrent')
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { return $handle }
    }
}

function Test-StorageFileSelected {
    $search = Get-StorageControl 'Buscar en el torrent'
    if (-not $search -or -not (Get-StorageControl $storageFilm) -or (Get-StorageControl $storageSibling)) { return $false }
    return -not $search.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -and
        (Get-StorageControl 'Subir un nivel').Current.IsEnabled -and
        (Get-UiDescription $windowHandle $storageFilm) -clike 'Fila seleccionada,*'
}

function Save-StorageFrame($file) {
    if ($CaptureFrames) {
        $image = Get-WindowBitmap
        try { $image.Save((Join-Path $Work $file), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
}

function Check-StorageTransfer {
    # The inspector also names this torrent. Only the actual library row is selected.
    $selected = $null
    foreach ($node in (Controls)) {
        if ($node.Current.Name -ceq 'Cuaderno de rodaje' -and
            $node.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
            [Windows.Automation.ToggleState]::On) { $selected = $node.Current.BoundingRectangle }
    }
    $header = (Get-StorageControl 'Estado').Current.BoundingRectangle
    $tabs = (Get-StorageControl 'Archivos').Current.BoundingRectangle
    if (-not $selected -or $selected.Top -lt $header.Bottom -or $selected.Bottom -gt $tabs.Top) {
        throw "The selected transfer $selected does not fit between $($header.Bottom) and $($tabs.Top)"
    }
    # The scroll viewport can clip the title while UIA still reports a full row.
    # Compare the actual text against the fill just after its selection stripe.
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing library origin' }
    $left = [int]($selected.Left - $origin.X + 6)
    $right = [int]($header.Left - $origin.X)
    $top = [int]($selected.Top - $origin.Y)
    $bottom = [int]($selected.Bottom - $origin.Y)
    $first, $last = $bottom, $top
    $image = Get-WindowBitmap
    try {
        for ($y = $top; $y -lt $bottom; $y++) {
            $fill = $image.GetPixel($left, $y).G
            for ($x = $left + 2; $x -lt $right; $x++) {
                if ([Math]::Abs($image.GetPixel($x, $y).G - $fill) -gt 55) {
                    $first = [Math]::Min($first, $y)
                    $last = $y
                    break
                }
            }
        }
        if ($last - $first -lt 10 -or [Math]::Min($first - $top, $bottom - 1 - $last) -lt 3) {
            throw "The transfer title is clipped (ink $first..$last, row $top..$bottom)"
        }
        return $last - $first + 1
    } finally { $image.Dispose() }
}

function Save-StoragePainted($name, $label, [scriptblock]$painted) {
    if (-not $CaptureFrames) { return }
    $row = (Get-StorageControl $label).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing editor client origin' }
    $graphics = [Drawing.Graphics]::FromHwnd($windowHandle)
    try { $scale = $graphics.DpiX / 96.0 } finally { $graphics.Dispose() }
    $null = Wait-Until "the compositor has painted '$label'" {
        $image = Get-WindowBitmap
        try {
            if (-not (& $painted $image $row $origin $scale)) { return $false }
            $image.Save((Join-Path $Work $name), [Drawing.Imaging.ImageFormat]::Png)
            return $true
        } finally { $image.Dispose() }
    }
}

function Open-StorageVideoMenu([string]$surfaceLabel = 'Superficie de vídeo',
        [string]$statsLabel = 'Estadísticas de reproducción', [string]$fileLabel = 'Ver archivo en la biblioteca') {
    $bounds = (Get-StorageControl $surfaceLabel).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if ($bounds.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) {
        throw 'Missing video surface for the native right-click'
    }
    $x = [int](($bounds.Left + $bounds.Right) / 2 - $origin.X)
    $y = [int](($bounds.Top + $bounds.Bottom) / 2 - $origin.Y)
    $point = [IntPtr](($y -shl 16) -bor $x)
    Set-StorageWindowActive
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point.ToInt64() + 1))
    foreach ($message in 0x200, 0x204, 0x205) {
        $keys = if ($message -eq 0x204) { 2 } else { 0 }
        if (-not [SmokeWindow]::PostMessage($windowHandle, $message, [IntPtr]$keys, $point)) {
            throw 'Could not right-click the video'
        }
    }
    $null = Wait-Until 'right-click opens the film menu' {
        (Get-StorageControl $fileLabel).Current.IsEnabled -and (Get-StorageControl $statsLabel).Current.IsEnabled
    }
}

function Set-CompactPlayerSize([int]$clientWidth = 600, [int]$clientHeight = 350, [int]$offsetTop = 0) {
    $frame = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Could not measure the detached window' }
    $graphics = [Drawing.Graphics]::FromHwnd($windowHandle)
    try { $scale = $graphics.DpiX / 96.0 } finally { $graphics.Dispose() }
    $width = [int][Math]::Round($clientWidth * $scale)
    $height = [int][Math]::Round($clientHeight * $scale)
    $outerWidth = $width + ($frame.Right - $frame.Left - $client.Right)
    $outerHeight = $height + ($frame.Bottom - $frame.Top - $client.Bottom)
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 64, (48 + [int]($offsetTop * $scale)), $outerWidth, $outerHeight, $true)) {
        throw 'Could not resize the private test window'
    }
    $null = Wait-Until "window client of $clientWidth by $clientHeight logical pixels" {
        [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -and
            [Math]::Abs($client.Right - $width) -le 2 -and [Math]::Abs($client.Bottom - $height) -le 2
    }
}

function Measure-StorageNotice($returnLabel, $title, $detail) {
    $labels = [ordered]@{
        title = $title
        detail = $detail
        seek = 'Salto a 0:32'
        show = 'Ver transferencia'
        back = $returnLabel
        timeline = 'Posición de reproducción'
    }
    $rects = @{}
    foreach ($key in $labels.Keys) {
        $actionable = $key -in 'show', 'back', 'timeline'
        $node = Named $labels[$key] -Actionable:$actionable
        if (-not $node) { throw "Missing native element '$($labels[$key])'" }
        $bounds = $node.Current.BoundingRectangle
        if ($bounds.IsEmpty -or $bounds.Width -le 0 -or $bounds.Height -le 0) {
            throw "Empty bounds for '$($labels[$key])'"
        }
        $rects[$key] = $bounds
    }
    $client = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Could not measure the player' }
    $positions = ($labels.Keys | ForEach-Object { "$_=$($rects[$_])" }) -join ' '
    foreach ($bounds in $rects.Values) {
        if ($bounds.Left -lt $origin.X -or $bounds.Top -lt $origin.Y -or
            $bounds.Right -gt $origin.X + $client.Right + 1 -or $bounds.Bottom -gt $origin.Y + $client.Bottom + 1) {
            throw "Notice or timeline falls outside client $($client.Right)x$($client.Bottom): $positions"
        }
    }
    foreach ($key in 'detail', 'seek', 'show') {
        if ([Math]::Abs($rects[$key].Left - $rects.title.Left) -gt 2) { throw "Incorrect left alignment: $positions" }
    }
    if ($rects.title.Bottom -gt $rects.detail.Top + 1 -or $rects.detail.Bottom -gt $rects.seek.Top + 1 -or
        $rects.seek.Bottom -ge [Math]::Min($rects.show.Top, $rects.back.Top)) { throw "Incorrect row order: $positions" }
    if ([Math]::Abs($rects.show.Top - $rects.back.Top) -gt 1 -or
        [Math]::Abs($rects.show.Height - $rects.back.Height) -gt 1 -or $rects.show.Right -ge $rects.back.Left) {
        throw "Misaligned or overlapping actions: $positions"
    }
    $gap = $rects.timeline.Top - [Math]::Max($rects.show.Bottom, $rects.back.Bottom)
    if ($gap -lt 4) { throw "Notice overlaps the playback bar: $positions" }
    return @{width = $client.Right; height = $client.Bottom; actionHeight = $rects.show.Height; timelineGap = $gap}
}

function Test-StorageHold {
    $manager = $windowHandle
    $destination = [IO.File]::ReadAllText((Join-Path $Work 'destination.txt'))
    $shared = $StorageHold -eq 'shared'
    $compact = $StorageHold -in 'compact','shared'
    $title = if ($shared) { 'Esperando espacio' } else { 'En pausa por espacio' }
    $detail = if ($shared) { 'La descarga seguirá en cola hasta que haya espacio.' } else { 'Revisa el destino y los archivos seleccionados.' }
    $storageAction = if ($shared) { 'Cancelar espera' } else { 'Volver a comprobar el espacio' }
    if ($StorageHold -ne 'integrated') {
        Invoke-Button 'Reproducir en una ventana separada'
        $detached = Storage-PlayerWindow $manager
        $windowHandle = $manager
        Invoke-Button 'Completadas'
        $null = Wait-Until 'completed filter hides the unfinished transfer' { -not (Named $destination) }
        if ($compact) { Set-CompactPlayerSize 680 470 }
        $windowHandle = $detached
        if ($compact) {
            # Align both client bottoms, covering the inspector and library footer.
            Set-CompactPlayerSize 600 350 120
            Invoke-Button 'Mantener encima'
            $null = Wait-Until 'the separate player is pinned' { [StorageTarget]::Pinned($detached) }
        } else { Set-CompactPlayerSize }
    }
    $null = Wait-Until 'the verified opening plays from disk while the transfer is held' {
        (Playback-Time) -ge 3 -and (Frame-Colour) -eq 'red' -and (Named 'Pausar (Espacio)')
    }
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused on the opening before seeking' { Named 'Reproducir (Espacio)' }
    $before = Playback-Time
    if (Named 'Ver transferencia') { throw 'The storage warning covers a healthy paused scene' }

    Seek-Timeline 32
    $return = Wait-Until 'pending seek while the torrent stays paused' {
        if ((Playback-Time) -eq 32) { Return-Button }
    }
    $returnLabel = $return.Current.Name
    if ($returnLabel -cnotmatch '^Volver a (\d+):(\d\d)$') { throw "Invalid seek return label $returnLabel" }
    $origin = 60 * [int]$matches[1] + [int]$matches[2]
    if ([Math]::Abs($origin - $before) -gt 1) { throw "Return position $origin differs from viewed position $before" }
    try {
        $null = Wait-Until 'storage-specific cause and inspector action instead of resuming the torrent' {
            (Named $title) -and (Named 'Ver transferencia').Current.IsEnabled -and
                (Named 'Salto a 0:32') -and -not (Named 'Reanudar descarga') -and -not (Named 'Descargar ahora')
        }
        $layout = Wait-Until 'native bounds of the storage warning and playback timeline' {
            Measure-StorageNotice $returnLabel $title $detail
        }
    } finally { Save-StorageFrame 'waiting.png' }
    if ($compact) {
        if (-not [StorageTarget]::Pinned($detached)) { throw 'The pin disappeared before inspecting the transfer' }
        Click-StorageTarget 'Ver transferencia' $manager
    } else { Invoke-Button 'Ver transferencia' }
    $player = Storage-PlayerWindow $manager
    if ($StorageHold -ne 'integrated' -and $detached -ne $player) { throw 'Opening the inspector replaced the detached player' }
    $windowHandle = $manager
    if (-not $compact) { Set-StorageWindowActive }
    $null = Wait-Until 'the manager reveals the held transfer and its storage actions' {
        if ($shared) { return Test-SharedHold }
        (Get-StorageControl $destination).Current.IsEnabled -and (Get-StorageControl 'Archivos') -and
            (Named 'La selección cabe en el destino. Puedes reanudar la descarga.') -and
            (Get-StorageControl 'Volver a comprobar el espacio').Current.IsEnabled -and (Get-StorageControl 'Reanudar').Current.IsEnabled
    }
    try {
        if ($compact) {
            $layout.transferInkRows = Check-StorageTransfer
            $null = Wait-Until 'recovery is open and the pinned video yields to the library' {
                -not [StorageTarget]::Pinned($player) -and
                    (Get-StorageTarget 'Recuperación' $player) -and
                    (Get-StorageTarget $storageAction) -and
                    ($shared -or (Get-StorageTarget 'Reanudar ahora' $player)) -and
                    (Get-StorageTarget 'Elegir archivos…' $player) -and
                    (Get-StorageTarget 'Mover descarga…' $player) -and
                    (Get-StorageTarget 'Ver reproductor' $player)
            }
        } else {
            $null = Wait-Until 'the inspector opens the parent folder with the exact nested playback file selected' {
                Test-StorageFileSelected
            }
        }
    } finally { Save-StorageFrame 'inspector.png' }
    if ($compact) { Click-StorageTarget 'Elegir archivos…' $player }
    else { Invoke-Button 'Elegir archivos…' }
    $null = Wait-Until 'the editor focuses the checked video in Rodaje, not its namesake in Archivo' {
        $check = Get-StorageControl "Seleccionar $storageFilm"
        $check.Current.HasKeyboardFocus -and -not $check.Current.IsOffscreen -and
            $check.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
            [Windows.Automation.ToggleState]::On
    }
    if ($shared) {
        $null = Wait-Until 'the unchanged selection explains the same space conflict' {
            (Controls) | Where-Object { $_.Current.Name -clike 'Otras descargas necesitan *. Faltan * para completar todas.' }
        }
    }
    Save-StoragePainted 'editor.png' "Seleccionar $storageFilm" {
        param($image, $row, $origin, $scale)
        $x = [int]($row.Left - $origin.X + 16 * $scale)
        $y = [int](($row.Top + $row.Bottom) / 2 - $origin.Y)
        $accent = 0
        foreach ($dx in -3..3) {
            foreach ($dy in -3..3) {
                $pixel = $image.GetPixel($x + [int]($dx * $scale), $y + [int]($dy * $scale))
                if ([int]$pixel.R - [int]$pixel.G -gt 55) { $accent++ }
            }
        }
        return $accent -ge 14
    }
    if ($shared) { Invoke-Button 'Seleccionar Archivo' }
    else { Invoke-Button "Seleccionar $storageFilm" }
    $null = Wait-Until 'the editor has one unsaved file change' { Get-StorageControl '1 de 2 archivos seleccionados' }
    if ($shared) {
        $null = Wait-Until 'only the small film is checked and the new selection fits' {
            $selected = Get-StorageControl "Seleccionar $storageFilm"
            $text = @((Controls) | ForEach-Object { $_.Current.Name })
            $selected.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
                [Windows.Automation.ToggleState]::On -and ($text -ccontains 'Hay espacio para esta selección y las descargas activas.') -and
                -not ($text -clike 'Otras descargas necesitan *') -and (Get-StorageControl 'Guardar').Current.IsEnabled
        }
        Start-Sleep -Milliseconds 200
        Save-StorageFrame 'film-only.png'
    }
    Invoke-Button 'Cancelar'
    if ($compact) {
        $null = Wait-Until 'cancel restores recovery' {
            -not (Get-StorageControl 'Cancelar') -and (Get-StorageControl $storageAction)
        }
        Click-StorageTarget 'Archivos' $player
        $null = Wait-Until 'files tab leaves recovery and exposes the selected film' { Test-StorageFileSelected }
        Save-StorageFrame 'files.png'
        Click-StorageTarget 'Recuperación' $player
        $null = Wait-Until 'recovery restores the storage actions' { Get-StorageControl $storageAction }
        Click-StorageTarget 'Elegir archivos…' $player
    } else {
        $null = Wait-Until 'cancel restores the same selected inspector row' { Test-StorageFileSelected }
        Invoke-Button 'Elegir archivos…'
    }
    $null = Wait-Until 'the discarded change leaves both files selected' {
        (Get-StorageControl "Seleccionar $storageFilm").Current.HasKeyboardFocus -and (Get-StorageControl '2 de 2 archivos seleccionados')
    }
    Invoke-Button 'Cancelar'
    if ($compact) {
        $null = Wait-Until 'recovery survives another cancellation' {
            -not (Get-StorageControl 'Cancelar') -and (Get-StorageControl $storageAction)
        }
        if ([StorageTarget]::Pinned($player)) { throw 'The player rose before the return action' }
        Click-StorageTarget 'Ver reproductor' $player
        $null = Wait-Until 'the same player regains its pin' { [StorageTarget]::Pinned($player) }
        if ((Storage-PlayerWindow $manager) -ne $player) { throw 'Returning replaced the detached player' }
    }
    $windowHandle = $player
    $null = Wait-Until 'the original pending position and return action remain in the player' {
        (Playback-Time) -eq 32 -and (Named 'Reproducir (Espacio)') -and
            (Named $title) -and (Named $returnLabel).Current.IsEnabled -and -not (Named 'Descargar ahora')
    }
    if ($compact) {
        Save-StorageFrame 'repinned.png'
        Click-StorageTarget $returnLabel $manager
    } else { Invoke-Button $returnLabel }
    $null = Wait-Until 'the confirmed opening returns without resuming the torrent' {
        (Playback-Time) -eq $origin -and (Frame-Colour) -eq 'red' -and
            (Named 'Reproducir (Espacio)') -and -not (Named 'Ver transferencia')
    }
    Invoke-Button 'Reproducir (Espacio)'
    $null = Wait-Until 'verified local playback advances from the restored position' {
        (Playback-Time) -gt ($origin + 1) -and (Frame-Colour) -eq 'red' -and (Named 'Pausar (Espacio)')
    }
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'healthy scene paused before opening the film menu' { Named 'Reproducir (Espacio)' }
    if ($compact) {
        Invoke-Button 'Volver a transferencias (Esc)'
        $windowHandle = $manager
        $null = Wait-Until 'the space hold is still present after closing the video' {
            if ([SmokeWindow]::FindTitle($app.Id, 'Estudio de movimiento.avi · RustTorrent') -ne [IntPtr]::Zero) { return $false }
            if ($shared) { return Test-SharedHold }
            (Get-StorageControl $storageAction).Current.IsEnabled -and (Named 'Reanudar').Current.IsEnabled
        }
        return @{source=$StorageHold; returned=$origin; pending=32; layout=$layout; repinned=$true}
    }
    $scene = Playback-Time
    $windowHandle = $manager
    Enter-SearchText 'Buscar en el torrent' 'arc'
    $null = Wait-Until 'the inspector currently shows only the other copy of the film' {
        (Get-StorageControl $storageSibling) -and -not (Get-StorageControl $storageFilm)
    }
    $windowHandle = $player
    if ($StorageHold -eq 'integrated') {
        Invoke-Button 'Acoplar a la biblioteca'
        $windowHandle = $manager
        $null = Wait-Until 'the integrated surface shows the same paused scene' {
            (Playback-Time) -eq $scene -and (Named 'Reproducir (Espacio)')
        }
    }
    Open-StorageVideoMenu
    Save-StoragePainted 'menu.png' 'Ver archivo en la biblioteca' {
        param($image, $row, $origin, $scale)
        $x = [int]($row.Right - $origin.X - 3 * $scale)
        $y = [int](($row.Top + $row.Bottom) / 2 - $origin.Y)
        $pixel = $image.GetPixel($x, $y)
        # The dark menu covers a red frame at the centre of the fixture.
        return $pixel.R -lt 85 -and $pixel.G -lt 85 -and $pixel.B -lt 85
    }
    Invoke-Button 'Ver archivo en la biblioteca'
    $windowHandle = $manager
    $null = Wait-Until 'the video menu reveals the correct file from an unrelated search' { Test-StorageFileSelected }
    $samePlayer = Storage-PlayerWindow $manager
    if ($StorageHold -eq 'detached' -and $samePlayer -ne $player) { throw 'The video menu replaced the detached player' }
    $windowHandle = $samePlayer
    $null = Wait-Until 'the context menu preserved the paused video frame' {
        (Playback-Time) -eq $scene -and (Frame-Colour) -eq 'red' -and (Named 'Reproducir (Espacio)')
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    $windowHandle = $manager
    $null = Wait-Until 'the transfer is still held in the library after closing playback' {
        [SmokeWindow]::FindTitle($app.Id, 'Estudio de movimiento.avi · RustTorrent') -eq [IntPtr]::Zero -and
            (Named $destination).Current.IsEnabled -and (Named 'Reanudar').Current.IsEnabled
    }
    return @{source = $StorageHold; returned = $origin; pending = 32; layout = $layout}
}
