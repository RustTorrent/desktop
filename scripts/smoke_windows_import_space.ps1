# UI worker for smoke_windows_import_space.py on an unshown Windows desktop.
param([string]$Application, [string]$Work, [switch]$Short, [switch]$ReviewOnly, [switch]$SparsePreview, [switch]$ExistingPayload, [switch]$Capture, [switch]$Recheck,
      [switch]$CaptureRecovered, [switch]$CaptureSelection, [string]$Destination, [string]$OtherDestination,
      [ValidateSet('Save', 'Block', 'Resume', 'Sparse', 'ImportWait', 'WaitResume')][string]$HeldPhase)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero

function In-RowOrder([string[]]$names) {
    $nodes = @(Controls)
    $previous = -1
    foreach ($name in $names) {
        $node = $nodes | Where-Object { (Label $_) -ceq "Seleccionar Catalogo/$name" } | Select-Object -First 1
        if (-not $node) { return $false }
        $rect = $node.Current.BoundingRectangle
        if ($rect.IsEmpty -or $rect.Top -le $previous) { return $false }
        $previous = $rect.Top
    }
    return $true
}

function Test-Selection {
    Invoke-Button 'Expandir Catalogo'
    $null = Wait-Until 'alphabetical rows with the original selection' {
        (Named '3 de 3 archivos seleccionados') -and (In-RowOrder @('Archivo.mkv', 'Indice.txt', 'Zeta.txt'))
    }
    Invoke-Button 'Ordenar por Tamaño'
    $null = Wait-Until 'largest file first in the expanded folder' { In-RowOrder @('Archivo.mkv', 'Zeta.txt', 'Indice.txt') }
    if ($Capture) {
        $header = (Named 'Seleccionar todos los archivos').Current.BoundingRectangle
        $size = (Named 'Ordenar por Tamaño').Current.BoundingRectangle
        $count = (Named '3 de 3 archivos seleccionados').Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'No client coordinates' }
        $left = [Math]::Min($header.Left, $count.Left)
        $crop = [Drawing.Rectangle]::FromLTRB(
            [int]($left - $origin.X - 4), [int]($header.Top - $origin.Y - 3),
            [int]($size.Right - $origin.X + 4), [int]($count.Bottom - $origin.Y + 4))
        $image = Get-WindowBitmap
        try {
            $table = $image.Clone($crop, $image.PixelFormat)
            try { $table.Save((Join-Path $Work 'sorted.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $table.Dispose() }
        } finally { $image.Dispose() }
    }
    Invoke-Button 'Ordenar por Tamaño'
    $null = Wait-Until 'smallest file first in the same folder' { In-RowOrder @('Indice.txt', 'Zeta.txt', 'Archivo.mkv') }
    Invoke-Button 'Seleccionar Catalogo/Archivo.mkv'
    $null = Wait-Until 'destination has room for the reduced selection' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $add = Named 'Añadir'
        ($labels -ccontains '2 de 3 archivos seleccionados') -and ($labels -like '* libres en el destino') -and
            -not ($labels -like 'Faltan * en la unidad de destino.') -and $add -and $add.Current.IsEnabled
    }
    Invoke-Button 'Seleccionar Catalogo/Zeta.txt'
    $null = Wait-Until 'the 513-byte file is selected and its shared-piece cost is visible' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        ($labels -ccontains '1 de 3 archivos seleccionados') -and ($labels -ccontains '513 B') -and
            ($labels -ccontains '8,0 KiB adicionales en piezas compartidas con archivos desmarcados.')
    }
    if ($ReviewOnly) {
        Invoke-Button 'Cancelar'
    } else {
        $pause = Named 'Añadir en pausa'
        if ($pause.Current.ControlType -ne [Windows.Automation.ControlType]::CheckBox) {
            throw 'Paused import is not an explicit choice'
        }
        Invoke-Button 'Añadir en pausa'
        $null = Wait-Until 'the paused checkbox is checked' {
            $node = Named 'Añadir en pausa'
            $toggle = $node.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
            $toggle.Current.ToggleState -eq [Windows.Automation.ToggleState]::On
        }
        Invoke-Button 'Añadir'
        # The open details panel repeats the transfer name ahead of the library
        # row in UI Automation. Read the status from the row itself.
        Invoke-Button 'Cerrar detalle'
        $null = Wait-Until 'the selected transfer finished initializing and stayed paused' {
            (Named 'Estudio de archivo') -and (Get-UiDescription $windowHandle 'Estudio de archivo') -ceq 'En pausa'
        } 40
    }
}

function Set-SmallSelection([bool]$small, [switch]$AllowPeer) {
    Invoke-Button 'Elegir archivos…'
    $null = Wait-Until 'file editor tree' { (Named 'Expandir Catalogo') -or (Named 'Seleccionar Catalogo/Archivo.mkv') }
    if (Named 'Expandir Catalogo') { Invoke-Button 'Expandir Catalogo' }
    Invoke-Button 'Seleccionar Catalogo/Archivo.mkv'
    Invoke-Button 'Seleccionar Catalogo/Zeta.txt'
    $count = if ($small) { '1 de 3 archivos seleccionados' } else { '3 de 3 archivos seleccionados' }
    $null = Wait-Until 'the file editor reflects the intended selection' { Named $count }
    if ($AllowPeer) { [IO.File]::WriteAllText((Join-Path $Work 'saving-smaller-selection'), '') }
    Invoke-Button 'Guardar'
}

function Save-SpaceInspector([string]$name, [string]$lastRow = 'Catalogo') {
    $tab = (Named 'Archivos').Current.BoundingRectangle
    $close = (Named 'Cerrar detalle').Current.BoundingRectangle
    $toolbar = (Named 'Elegir archivos…').Current.BoundingRectangle
    $row = Named $lastRow
    $bottom = $toolbar.Bottom
    if ($row -and -not $row.Current.IsOffscreen) {
        $bottom = [Math]::Max($bottom, $row.Current.BoundingRectangle.Bottom)
    }
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'No client coordinates' }
    $image = Get-WindowBitmap
    try {
        # A smoke capture can show the real path on the common Windows scratch
        # directory. Hide user-specific temp roots in other runs.
        $sharedTemp = (Join-Path $env:SystemRoot 'Temp\rusttorrent-import-space-')
        if ($name -eq 'space-review.png' -and
            -not $Destination.StartsWith($sharedTemp, [StringComparison]::OrdinalIgnoreCase)) {
            $bounds = (Named $Destination).Current.BoundingRectangle
            if (-not $bounds -or $bounds.IsEmpty) { throw 'Cannot redact the destination in the inspector capture' }
            $graphics = [Drawing.Graphics]::FromImage($image)
            try {
                $graphics.FillRectangle([Drawing.Brushes]::DimGray, [int][Math]::Floor($bounds.Left - $origin.X),
                    [int][Math]::Floor($bounds.Top - $origin.Y), [int][Math]::Ceiling($bounds.Width + 1),
                    [int][Math]::Ceiling($bounds.Height + 1))
            } finally { $graphics.Dispose() }
        }
        $crop = [Drawing.Rectangle]::FromLTRB(
            [Math]::Max(0, [int]($tab.Left - $origin.X - 6)),
            [Math]::Max(0, [int]([Math]::Min($tab.Top, $close.Top) - $origin.Y - 5)),
            [Math]::Min($image.Width, [int]($close.Right - $origin.X + 6)),
            [Math]::Min($image.Height, [int]($bottom - $origin.Y + 5)))
        $review = $image.Clone($crop, $image.PixelFormat)
        try { $review.Save((Join-Path $Work $name), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $review.Dispose() }
    } finally { $image.Dispose() }
}

function Wait-MonitorInterval([string]$check) {
    [IO.File]::WriteAllText((Join-Path $Work $check), '')
    $null = Wait-Until "a full space-monitor interval while $check" {
        Test-Path -LiteralPath (Join-Path $Work ($check + '-checked'))
    } 30
}

function Check-SelectionPreview([string]$count, [string]$status, [string]$capture) {
    # Limit the check to the area between the chooser's summary and footer. The
    # manager may also expose an inspector message for the saved selection.
    $result = Wait-Until "file chooser preview for $count ($status)" {
        $summary = Named $count
        $filter = Named 'Todos los archivos'
        $save = Named 'Guardar'
        if (-not $summary -or -not $filter -or -not $save -or $save.Current.IsOffscreen) { return }
        $above = $summary.Current.BoundingRectangle
        $filterBox = $filter.Current.BoundingRectangle
        if ($above.IsEmpty -or $filterBox.IsEmpty -or $filter.Current.IsOffscreen) { return }
        $below = $save.Current.BoundingRectangle
        $message = $null
        $free = $null
        foreach ($node in (Controls)) {
            $bounds = $node.Current.BoundingRectangle
            if ($bounds.IsEmpty -or $node.Current.IsOffscreen -or $bounds.Top -lt [Math]::Max($above.Bottom,$filterBox.Bottom) -or
                $bounds.Bottom -gt $below.Top) { continue }
            $label = Label $node
            if ($label -like $status) { $message = $bounds }
            if ($label -like '* libres en el destino') { $free = $bounds }
        }
        if ($message -and $free) { @{ Message = $message; Free = $free; Text = $above; Button = $below } }
    } 25
    $origin = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$origin)) { throw 'Missing chooser frame' }
    if ($result.Button.Bottom -gt $origin.Bottom - 3 -or $result.Text.Top -lt $origin.Top -or
        $result.Message.Left -lt $origin.Left -or $result.Free.Right -gt $origin.Right) {
        throw 'The file chooser summary or its footer is clipped'
    }
    if ($result.Message.Right -gt $result.Free.Left -and $result.Message.Bottom -gt $result.Free.Top) {
        throw 'The selection assessment overlaps the available capacity'
    }
    if ($CaptureSelection -and $capture) {
        $image = Wait-Until 'the compositor paints the selection assessment' {
            $frame = Get-WindowBitmap -IncludeCaption
            $x = [int]($result.Message.Left - $origin.Left)
            $y = [int]($result.Message.Top - $origin.Top)
            $background = $frame.GetPixel($x, $y)
            $ink = 0
            $accent = 0
            for ($dy = 1; $dy -lt $result.Message.Height; $dy += 2) {
                for ($dx = 1; $dx -lt $result.Message.Width; $dx += 3) {
                    $p = $frame.GetPixel($x + $dx, $y + $dy)
                    if ([Math]::Abs([int]$p.G - $background.G) -gt 55) { $ink++ }
                    if ([int]$p.R - $p.G -gt 30 -and [int]$p.R - $p.B -gt 45) { $accent++ }
                }
            }
            $short = $capture -in 'selection-short', 'selection-attached'
            if ($ink -gt 8 -and (($accent -gt 5) -eq $short)) { return $frame }
            $frame.Dispose()
        }
        try {
            $image.Save((Join-Path $Work "$capture.png"), [Drawing.Imaging.ImageFormat]::Png)
            $crop = [Drawing.Rectangle]::FromLTRB(
                [Math]::Max(0, [int]($result.Text.Left - $origin.Left - 6)),
                [Math]::Max(0, [int]($result.Text.Top - $origin.Top - 6)),
                [Math]::Min($image.Width, [int]($result.Button.Right - $origin.Left + 6)),
                [Math]::Min($image.Height, [int]($result.Button.Bottom - $origin.Top + 6)))
            $detail = $image.Clone($crop, $image.PixelFormat)
            try { $detail.Save((Join-Path $Work "$capture-detail.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $detail.Dispose() }
        } finally { $image.Dispose() }
    }
}

function Click-VisibleChooserFile([string]$file, [string]$header, [string]$count) {
    $row = Wait-Until "a complete file row below the header at minimum size" {
        $sort = Named $header
        $check = Named $file
        $filter = Named 'Todos los archivos'
        $summary = Named $count
        if (-not $sort -or -not $check -or -not $filter -or -not $summary) { return }
        $head = $sort.Current.BoundingRectangle
        $rect = $check.Current.BoundingRectangle
        $floor = [Math]::Min($filter.Current.BoundingRectangle.Top, $summary.Current.BoundingRectangle.Top)
        if (-not $sort.Current.IsOffscreen -and -not $check.Current.IsOffscreen -and
            $head.Height -ge 24 -and $rect.Height -ge 28 -and
            $rect.Top -ge $head.Bottom -and $rect.Bottom -le $floor) { $rect }
    }
    # Click the painted checkbox. UI Automation can invoke a row even when a
    # scrolling frame clips it, which would mask the minimum-size regression.
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client origin' }
    $x = [int]($row.Left + 16 - $origin.X)
    $y = [int](($row.Top + $row.Bottom) / 2 - $origin.Y)
    Click-ImportPoint $x $y
}

function Click-ImportPoint([int]$x, [int]$y) {
    $point = [IntPtr](($y -shl 16) -bor $x)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point.ToInt64() + 1))
    foreach ($msg in @(0x200, 0x201, 0x202)) {
        $flags = if ($msg -eq 0x201) { 1 } else { 0 }
        if (-not [SmokeWindow]::PostMessage($windowHandle, $msg, [IntPtr]$flags, $point)) {
            throw "Could not click the native import control at client point $x, $y"
        }
    }
}

function Test-DraftWhileWaiting {
    Invoke-Button 'Elegir archivos…'
    Check-SelectionPreview '3 de 3 archivos seleccionados' 'Faltan al menos * en la unidad de destino.' 'selection-attached'
    if (Named 'Expandir Catalogo') { Invoke-Button 'Expandir Catalogo' }
    Invoke-Button 'Separar diálogo en una ventana'
    $title = 'Elegir archivos · Estudio de archivo · RustTorrent'
    $manager = $windowHandle
    $windowHandle = Wait-Until 'detached file chooser' {
        $h = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    Check-SelectionPreview '3 de 3 archivos seleccionados' 'Faltan al menos * en la unidad de destino.' 'selection-short'
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 40, 42, 536, 405, $true)) { throw 'Cannot resize chooser' }
    Invoke-Button 'Seleccionar Catalogo/Archivo.mkv'
    Invoke-Button 'Seleccionar Catalogo/Zeta.txt'
    Check-SelectionPreview '1 de 3 archivos seleccionados' 'La selección cabe en el destino.' 'selection-fits'
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 40, 42, $minimum.X, $minimum.Y, $true)) {
        throw 'Cannot resize the chooser to the minimum reported by Windows'
    }
    Check-SelectionPreview '1 de 3 archivos seleccionados' 'La selección cabe en el destino.' 'selection-minimum'
    Click-VisibleChooserFile 'Seleccionar Catalogo/Archivo.mkv' 'Ordenar por Nombre' '1 de 3 archivos seleccionados'
    Check-SelectionPreview '2 de 3 archivos seleccionados' 'Faltan al menos * en la unidad de destino.' ''
    Click-VisibleChooserFile 'Seleccionar Catalogo/Archivo.mkv' 'Ordenar por Nombre' '2 de 3 archivos seleccionados'
    Check-SelectionPreview '1 de 3 archivos seleccionados' 'La selección cabe en el destino.' ''
    Wait-MonitorInterval 'draft'
    Invoke-Button 'Cancelar'
    $windowHandle = $manager
    $null = Wait-Until 'cancelled chooser closed' { [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero }
    Check-WaitPanel
    Invoke-Button 'Elegir archivos…'
    Check-SelectionPreview '3 de 3 archivos seleccionados' 'Faltan al menos * en la unidad de destino.' ''
    Invoke-Button 'Cancelar'
}

function Check-Destination([string]$expected = $Destination) {
    $null = Wait-Until 'the visible copy control identifies the exact selected transfer folder' {
        $path = Named $expected
        $path -and $path.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
            $path.Current.IsEnabled -and -not $path.Current.IsOffscreen -and
            -not $path.Current.BoundingRectangle.IsEmpty -and
            (Get-UiDescription $windowHandle $expected) -ceq 'Copiar ubicación'
    }
}

function Check-WaitPanel([string]$expected = $Destination) {
    $null = Wait-Until 'explicit wait and cancel action in the selected transfer' {
        (Named 'La descarga se reanudará cuando quepan los archivos seleccionados.') -and
          (Named 'Cancelar espera').Current.IsEnabled -and -not (Named 'Reanudar cuando haya espacio')
    }
    Check-Destination $expected
}

function Test-ResumedWait {
    $arm = 'Reanudar cuando haya espacio'
    Invoke-Button $arm
    Check-WaitPanel

    # A second oversized transfer shares the actual volume but has its own
    # destination. Hand it to the running process through the normal shell path.
    $start.Arguments = '"' + (Join-Path $Work 'second\import.torrent') + '"'
    $handoff = [Diagnostics.Process]::Start($start)
    try {
        if (-not $handoff.WaitForExit(10000) -or $handoff.ExitCode -ne 0) { throw 'Second torrent handoff failed' }
    } finally { $handoff.Dispose() }
    Invoke-Button 'Añadir y esperar espacio' 25
    Check-WaitPanel $OtherDestination
    Invoke-Button 'Cerrar detalle'
    Invoke-Button 'Estudio de archivo'
    Check-WaitPanel
    Invoke-Button 'Cancelar espera'
    $null = Wait-Until 'monitor cancelled and manual resume restored' {
        (Named $arm).Current.IsEnabled -and -not (Named 'Cancelar espera')
    }
    Check-Destination
    Invoke-Button 'Cerrar detalle'
    Invoke-Button 'Segundo archivo'
    Check-WaitPanel $OtherDestination
    Invoke-Button 'Cerrar detalle'
    Invoke-Button 'Estudio de archivo'
    Check-Destination
    Set-SmallSelection $true
    $fit = 'La selección cabe en el destino. Puedes reanudar la descarga.'
    $null = Wait-Until 'cancelled wait leaves the smaller selection paused' { Named $fit }
    Wait-MonitorInterval 'cancelled'
    if (-not (Named $fit) -or -not (Named 'Reanudar').Current.IsEnabled) {
        throw 'Cancelled monitoring resumed a transfer or lost the manual action'
    }

    Set-SmallSelection $false
    Invoke-Button $arm
    Check-WaitPanel
    Test-DraftWhileWaiting
    Set-SmallSelection $true -AllowPeer
    $null = Wait-Until 'the loopback peer receives the first piece request without a manual resume' {
        Test-Path -LiteralPath (Join-Path $Work 'peer-request')
    } 35
    [IO.File]::WriteAllText((Join-Path $Work 'release-piece'), '')
    Invoke-Button 'Cerrar detalle'
    Invoke-Button 'Completadas'
    $null = Wait-Until 'the automatically resumed transfer verifies its selected file' { Named 'Estudio de archivo' } 35
    Invoke-Button 'Estudio de archivo'
    $null = Wait-Until 'completion clears the disk-space panel' {
        (Named 'Elegir archivos…') -and -not (Named 'Volver a comprobar el espacio') -and -not (Named 'Cancelar espera')
    }
    Invoke-Button 'Catalogo'
    $null = Wait-Until 'the selected file is visible inside its folder' { Named 'Catalogo/Indice.txt' }
    if ($CaptureRecovered) { Save-SpaceInspector 'space-recovered.png' 'Catalogo/Zeta.txt' }
}

function Test-HeldTransfer {
    if ($HeldPhase -in @('Save', 'ImportWait')) {
        $button = if ($HeldPhase -eq 'ImportWait') { 'Añadir y esperar espacio' } else { 'Añadir en pausa' }
        Invoke-Button $button
        $null = Wait-Until 'oversized draft closed and transfer selected' { Named 'Cerrar detalle' } 40
    }
    # The inspector title repeats the row name. Close it before checking the
    # row's accessible description, then select the row to see the disk review.
    if (Named 'Cerrar detalle') { Invoke-Button 'Cerrar detalle' }
    $expectedState = if ($HeldPhase -eq 'ImportWait') { 'Esperando espacio' } else { 'En pausa por espacio' }
    $null = Wait-Until 'expected disk-space state in the library row' {
        (Get-UiDescription $windowHandle 'Estudio de archivo') -ceq $expectedState
    } 40
    if ($HeldPhase -eq 'Sparse') {
        [IO.File]::WriteAllText((Join-Path $Work 'reserve-sparse'), '')
        $null = Wait-Until 'existing sparse file in the paused destination' { Test-Path -LiteralPath (Join-Path $Work 'sparse-ready') }
    }
    Invoke-Button 'Estudio de archivo'
    $spaceAction = if ($HeldPhase -eq 'ImportWait') { 'Cancelar espera' } else { 'Volver a comprobar el espacio' }
    $null = Wait-Until 'actual shortfall in the transfer inspector' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        ($labels -like 'Faltan al menos * en la unidad de destino.') -and
            ($labels -like '* libres en el destino') -and (Named $spaceAction) -and
            (Named 'Mover descarga…') -and (Named 'Elegir archivos…')
    }
    Check-Destination
    if ($Capture) { Save-SpaceInspector 'space-review.png' }
    if ($HeldPhase -eq 'Save') {
        return
    }
    if ($HeldPhase -eq 'ImportWait') {
        Check-WaitPanel
        Wait-MonitorInterval 'oversized'
        Check-WaitPanel
        return
    }
    if ($HeldPhase -eq 'WaitResume') {
        Test-ResumedWait
        return
    }
    if ($HeldPhase -in @('Block', 'Sparse')) {
        Invoke-Button 'Volver a comprobar el espacio'
        $null = Wait-Until 'the explicit refresh found the same shortfall' {
            (Named 'Volver a comprobar el espacio') -and (Named 'Reanudar').Current.IsEnabled
        }
        Invoke-Button 'Reanudar'
        $null = Wait-Until 'insufficient space keeps the selected transfer paused' {
            (Named 'Volver a comprobar el espacio') -and (Named 'Reanudar').Current.IsEnabled -and
                -not (Named 'Pausar')
        }
        return
    }

    Set-SmallSelection $true
    $null = Wait-Until 'the new selection fits while the torrent is still paused' {
        (Named 'La selección cabe en el destino. Puedes reanudar la descarga.') -and (Named 'Reanudar').Current.IsEnabled
    }
    Invoke-Button 'Reanudar'
    $null = Wait-Until 'the transfer entered the live state' {
        (Named 'Pausar').Current.IsEnabled -and -not (Named 'Volver a comprobar el espacio')
    }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    if (-not $HeldPhase -or $HeldPhase -in @('Save', 'ImportWait')) {
        $start.Arguments = '"' + (Join-Path $Work 'import.torrent') + '"'
    }
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native import window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 52, 50, 960, 736, $true)
    if ($Short -and -not $Recheck) {
        $null = Wait-Until 'actual volume shortfall and explicit paused action' {
            $labels = @((Controls) | ForEach-Object { Label $_ })
            $pause = Named 'Añadir en pausa'
            ($labels -like 'Faltan * en la unidad de destino.') -and $pause -and
                $pause.Current.IsEnabled -and $pause.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
                ($labels -cnotcontains 'Añadir') -and -not ($labels -like 'Añadir y reproducir*')
        }
    }
    if ($Recheck) {
        . (Join-Path $PSScriptRoot 'smoke_windows_import_recheck.ps1')
        Test-ImportRecheck
    }
    elseif ($SparsePreview) { Invoke-Button 'Cancelar' }
    elseif ($ExistingPayload) {
        $null = Wait-Until 'all three existing files are selected at import' { Named '3 de 3 archivos seleccionados' }
        Invoke-Button 'Añadir'
        Invoke-Button 'Cerrar detalle'
        Invoke-Button 'Completadas'
        $null = Wait-Until 'the peerless transfer completed using its existing pieces' { Named 'Estudio de archivo' } 30
    }
    elseif ($HeldPhase) { Test-HeldTransfer }
    else { Test-Selection }
    $null = Wait-Until 'import dialog closed' { -not (Named 'Seleccionar todos los archivos') }
    [void][SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Clean application exit failed' }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
