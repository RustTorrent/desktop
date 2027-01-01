# Invoke only through smoke_windows_selection_history.py on its isolated desktop.
param([string]$Application, [string]$Work, [ValidateSet('import','files')][string]$Editor,
    [switch]$Detached, [switch]$Capture, [switch]$Scroll)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$sizes = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'sizes.json') | ConvertFrom-Json
$search = 'Buscar en los archivos'
$undo = 'Deshacer selección'
$redo = 'Rehacer selección'
$scope = 'Seleccionar resultados de búsqueda'
$north = 'Seleccionar Costa/Norte1.avi'
$south = 'Seleccionar Costa/Sur1.avi'
$outside = @('Notas.txt', 'Costa/Mapa.txt')
$hasReview = $Editor -eq 'files' -and $Detached
$title = if ($Editor -eq 'import') { 'Añadir torrent' } else { 'Elegir archivos' }
$caption = "$title · Atlas de costa · RustTorrent"
$primary = if ($Editor -eq 'import') { 'Añadir' } else { 'Guardar' }
$app = $null
$windowHandle = [IntPtr]::Zero
$reference = @{}

function Confirm-Selection([int]$count, [string]$total, [bool]$canUndo, [bool]$canRedo, [int]$checked = -1) {
    $label = "$count de 4 archivos seleccionados"
    $summary = if ($checked -ge 0) {
        $bytes = @($sizes.none, $sizes.north, $sizes.both)[$checked]
        "Selección en esta vista ($checked de 2) · $bytes"
    }
    $null = Wait-Until "$label, $total, undo $canUndo, redo $canRedo, $summary" {
        $row = (Named $label).Current.BoundingRectangle
        if (-not $row -or $row.IsEmpty) { return $false }
        $totalInk = (Controls) | Where-Object {
            $box = $_.Current.BoundingRectangle
            $_.Current.Name -ceq $total -and $box.Left -ge $row.Right -and
                [Math]::Abs(($box.Top + $box.Bottom - $row.Top - $row.Bottom) / 2) -le 2
        } | Select-Object -First 1
        if (-not $totalInk -or (Named $undo).Current.IsEnabled -ne $canUndo -or
            (Named $redo).Current.IsEnabled -ne $canRedo) { return $false }
        $value = (Named $search).GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
        if ($checked -lt 0) { return $value -ceq '' -and -not (Named $scope) }
        $value -ceq '1' -and (Get-UiDescription $windowHandle $scope) -ceq $summary -and
            (Named $north) -and (Named $south) -and -not (Named 'Seleccionar Notas.txt')
    }
}

function Send-HistoryKey([int]$letter, [switch]$Shift, [switch]$InSearch) {
    $target = if ($InSearch) { $search } else { $north }
    $node = Named $target -Actionable
    if (-not $node.Current.HasKeyboardFocus) { $node.SetFocus() }
    $null = Wait-Until "keyboard focus on $target" { (Named $target).Current.HasKeyboardFocus }
    Invoke-Modified 17 {
        [SelectionModifier]::ModifierEvent($windowHandle, $letter, $true)
        [SelectionModifier]::ModifierEvent($windowHandle, $letter, $false)
    } -WithShift:$Shift
}

function Confirm-SteadyControl([string]$control, $box, [string]$name) {
    if (-not $box -or $box.IsEmpty) { throw "Missing $control in $name" }
    if (-not $reference.ContainsKey($control)) { $reference[$control] = $box }
    foreach ($edge in @('Left','Top','Right','Bottom')) {
        if ([Math]::Abs($box.$edge - $reference[$control].$edge) -gt 1) {
            throw "$control moved from $($reference[$control]) to $box in $name"
        }
    }
}

function Test-OutsideSummary {
    # The same byte total also appears in the main count. Only accept the
    # second reading and complete path labels inside the space above the footer.
    $above = (Named 'Todos los archivos' -Actionable).Current.BoundingRectangle
    $below = (Named 'Cancelar' -Actionable).Current.BoundingRectangle
    if (-not $above -or -not $below -or $above.IsEmpty -or $below.IsEmpty) { return $false }
    $panel = @((Controls) | Where-Object {
        $box = $_.Current.BoundingRectangle
        -not $box.IsEmpty -and $box.Top -ge $above.Bottom -and $box.Bottom -le $below.Top
    })
    $names = @($panel | ForEach-Object { Label $_ })
    foreach ($expected in @('Otros incluidos', $sizes.hidden) + $outside) {
        if ($names -cnotcontains $expected) { return $false }
    }
    $review = $panel | Where-Object { $_.Current.Name -ceq 'Revisar' -and $_.Current.IsEnabled -and
        $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button }
    return [bool]$review
}

function Confirm-Frame([string]$name, [int]$checked) {
    # A disabled icon still owns the same slot. Measure the rendered header and
    # the checkbox fills in the same frame as the toolbar's accessibility bounds.
    $null = Wait-Until "painted checkboxes and toolbar in $name" {
        if ($name -eq 'hidden' -and $hasReview -and -not (Test-OutsideSummary)) { return $false }
        $bounds = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$bounds)) { return $false }
        $field = (Named $search).Current.BoundingRectangle
        $scale = $field.Height / 32
        $last = $field
        foreach ($control in @($undo, $redo, 'Seleccionar')) {
            $box = (Named $control -Actionable).Current.BoundingRectangle
            if (-not $box -or $box.IsEmpty -or $box.Left -le $last.Right -or
                [Math]::Abs($box.Top - $field.Top) -gt 1 -or [Math]::Abs($box.Bottom - $field.Bottom) -gt 1 -or
                ($control -ne 'Seleccionar' -and [Math]::Abs($box.Width - $box.Height) -gt 1)) {
                throw "Misaligned $control ($box) beside $last in $name"
            }
            Confirm-SteadyControl $control $box $name
            $last = $box
        }
        Confirm-SteadyControl $search $field $name
        # The shared-piece notice appears and disappears as the draft changes.
        foreach ($control in @('Cancelar', $primary)) {
            $box = (Named $control -Actionable).Current.BoundingRectangle
            Confirm-SteadyControl $control $box $name
        }
        $scopeBox = (Named $scope).Current.BoundingRectangle
        $header = (Controls) | Where-Object {
            $_.Current.Name -ceq 'Ordenar por Nombre' -and
                [Math]::Abs($_.Current.BoundingRectangle.Left - $scopeBox.Right) -le 1 -and
                [Math]::Abs($_.Current.BoundingRectangle.Top - $scopeBox.Top) -le 1
        } | Select-Object -First 1
        if (-not $header) { return $false }
        $image = Get-WindowBitmap -IncludeCaption
        try {
            $index = 0
            foreach ($file in @($north, $south)) {
                $row = (Named $file).Current.BoundingRectangle
                $x = [int]($row.Left - $bounds.Left + 16 * $scale)
                $y = [int](($row.Top + $row.Bottom) / 2 - $bounds.Top)
                if ((Test-PaintedPickerCheckbox $image $x $y $scale) -ne ($index -lt $checked)) { return $false }
                $index++
            }
            if ($Capture) { $image.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
            $rect = $header.Current.BoundingRectangle
            $left = [int]($rect.Left - $bounds.Left)
            $right = [int]($rect.Right - $bounds.Left)
            $top = [int]($rect.Top - $bounds.Top + 3 * $scale)
            $bottom = [int]($rect.Bottom - $bounds.Top - 3 * $scale)
            $background = $image.GetPixel($right - 3, $top)
            $column = [Drawing.Rectangle]::FromLTRB($left, $top, ($left + 76 * $scale), $bottom)
            $subtotal = [Drawing.Rectangle]::FromLTRB(($left + 86 * $scale), $top, ($right - 4), $bottom)
            $a = Get-TextBaseline $image $column $background
            $b = Get-TextBaseline $image $subtotal $background
            if ([Math]::Abs($a - $b) -gt 1) { throw "Header and subtotal baselines differ in $name ($a, $b)" }
            return $true
        } finally { $image.Dispose() }
    }
}

function Save-SelectionFrame([string]$name) {
    if (-not $Capture) { return }
    $picture = Get-WindowBitmap -IncludeCaption
    try { $picture.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $picture.Dispose() }
}

function Confirm-ImportDestination([string]$captureName = '') {
    if ($Editor -ne 'import') { return }
    # Both fixtures select the two text files outside the search. The rest
    # of their shared pieces must still be explained below the destination.
    $folder = 'Cambiar carpeta de destino'
    $options = 'Opciones de destino'
    $refresh = 'Volver a comprobar el espacio'
    $pause = 'Añadir en pausa'
    $controls = @('Todos los archivos', 'Guardar en', $folder, $options, $refresh,
        'capacity', 'pieces', $pause, 'Cancelar', $primary)
    $boxes = Wait-Until 'complete destination, available space and shared-piece note after Escape' {
        $rows = @{}
        foreach ($node in (Controls)) {
            $name = Label $node
            if ($name -like '* libres en el destino') { $name = 'capacity' }
            if ($name -like '* adicionales en piezas compartidas con archivos desmarcados.') { $name = 'pieces' }
            if ($name -in $controls -and -not $node.Current.IsOffscreen) {
                $rect = $node.Current.BoundingRectangle
                if (-not $rect.IsEmpty) { $rows[$name] = $rect }
            }
        }
        if ($rows.Count -eq $controls.Count) { $rows }
    }
    $bounds = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$bounds)) { throw 'Missing import window' }
    $footer = [Math]::Min($boxes['Cancelar'].Top, $boxes[$pause].Top)
    foreach ($name in $controls) {
        $rect = $boxes[$name]
        $limit = if ($name -in @($pause, 'Cancelar', $primary)) { $bounds.Bottom } else { $footer }
        if ($rect.Left -lt $bounds.Left -or $rect.Right -gt $bounds.Right -or
            $rect.Top -lt $bounds.Top -or $rect.Bottom -gt $limit) {
            throw "Clipped '$name' ($rect) in the import window, lower limit $limit"
        }
    }
    $path = $boxes[$folder]
    $height = $boxes['Cancelar'].Height
    if ([Math]::Abs($path.Height - $height) -gt 1 -or
        [Math]::Abs($boxes[$options].Bottom - $path.Bottom) -gt 1 -or
        $path.Top -lt $boxes['Todos los archivos'].Bottom -or
        $boxes['capacity'].Top -lt $path.Bottom -or $boxes['pieces'].Top -lt $boxes['capacity'].Bottom) {
        throw "Overlapping import controls around the destination ($path), expected height $height"
    }
    # UI Automation also exposes widgets below a scroll clip. Look for
    # the field's painted bottom border and ink on both lines of help.
    $frame = Get-WindowBitmap -IncludeCaption
    try {
        $x = [int]($path.Left - $bounds.Left + $height / 2)
        $y = [int]($path.Bottom - $bounds.Top)
        $fill = $frame.GetPixel($x, $y - 4).G
        $border = -2..0 | Where-Object { [Math]::Abs([int]$frame.GetPixel($x, $y + $_).G - $fill) -ge 15 }
        if ($null -eq $border) { throw "Missing painted bottom border of the destination ($path)" }
        foreach ($name in 'Guardar en', 'capacity', 'pieces') {
            $rect = $boxes[$name]
            $area = [Drawing.Rectangle]::new(($rect.Left - $bounds.Left), ($rect.Top - $bounds.Top), $rect.Width, $rect.Height)
            $null = Get-TextBaseline $frame $area $frame.GetPixel($area.Left, $area.Top)
        }
        # UIA can report the restored list one frame before it is painted.
        # Save the exact bitmap whose border and help text we just measured.
        if ($Capture -and $captureName) {
            $frame.Save((Join-Path $Work "$captureName.png"), [Drawing.Imaging.ImageFormat]::Png)
        }
    } finally { $frame.Dispose() }
}

function Set-SelectionFocus([string]$name) {
    $node = Wait-Until "enabled $name" {
        $control = Named $name -Actionable
        if ($control -and $control.Current.IsEnabled) { $control }
    }
    $node.SetFocus()
    $null = Wait-Until "keyboard focus on $name" { (Named $name -Actionable).Current.HasKeyboardFocus }
    # Activate the private editor after the UIA focus change, as in the
    # category layout smoke. A focused node can belong to an inactive window.
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0086, [IntPtr]1, [IntPtr](-1)) -or
        -not [SmokeWindow]::PostMessage($windowHandle, 0x0006, [IntPtr]1, [IntPtr]::Zero) -or
        -not [SmokeWindow]::PostMessage($windowHandle, 0x0007, [IntPtr]::Zero, [IntPtr]::Zero)) {
        throw "Could not activate the private window for $name"
    }
}

function Wait-OutsideFiles([int]$total) {
    $null = Wait-Until 'only the two checked text files remain while reviewing search exclusions' {
        if (-not (Named 'Otros incluidos' -Actionable) -or (Named $north) -or (Named $south) -or
            -not (Named "2 de $total archivos seleccionados")) { return $false }
        if (-not (Named 'Fuera de «1»') -or -not (Named 'Volver a los resultados' -Actionable)) { return $false }
        foreach ($path in $outside) {
            $file = Named "Seleccionar $path" -Actionable
            if (-not $file -or -not $file.Current.IsEnabled) { return $false }
            $state = $file.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
            if ($state -ne [Windows.Automation.ToggleState]::On) { return $false }
        }
        return $true
    }
}

function Confirm-OutsideReview {
    if ($hasReview) {
        Set-SelectionFocus 'Revisar'
        # Allow the native focus outline to paint before taking the bitmap.
        Start-Sleep -Milliseconds 350
        $null = Wait-Until 'the focused review is fully inside the summary' {
            (Test-OutsideSummary) -and (Named 'Revisar' -Actionable).Current.HasKeyboardFocus
        }
        Save-SelectionFrame 'focus'
        Invoke-Button 'Revisar'
    } else {
        Set-FileView 'Todos los archivos' 'Incluidos fuera de la búsqueda' 'Otros incluidos'
    }
    Wait-OutsideFiles 4
    Save-SelectionFrame 'outside'
    # Focus the nested file by its complete path without toggling its checkbox.
    $target = "Seleccionar $($outside[1])"
    Set-SelectionFocus $target
    [TrackerText]::Press($windowHandle, 0x1b)
    Confirm-Selection 2 $sizes.hidden $true $false 0
    $null = Wait-Until 'Escape restored the original search and its file identities' {
        (Named 'Todos los archivos' -Actionable) -and -not (Named $target -Actionable) -and
            -not (Named 'Otros incluidos' -Actionable)
    }
}

function Send-ResultKey([int]$key, [scriptblock]$observe) {
    # Distinguish the navigation cluster from the numeric keypad in winit.
    $bits = 0x01000001 -bor ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16)
    if ($observe) {
        # PrintWindow on an unshown desktop can leave the editor inactive.
        # Activate its HWND without directing focus to any particular row.
        [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)) { throw 'Key down failed' }
    try {
        if ($observe) { & $observe }
    } finally {
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000))) {
            throw 'Key up failed'
        }
    }
}

function Read-ResultPosition([bool]$find) {
    # Read one UIA tree per sample. A virtualized checkbox can exist above
    # the clip, and an attached dialog can recenter when the list shrinks.
    $nodes = @{}
    foreach ($node in (Controls)) {
        $name = $node.Current.Name
        if ($name) { $nodes[$name] = $node }
    }
    $row = $nodes["Seleccionar $($sizes.target)"]
    $field = $nodes[$search]
    $heading = $nodes[$scope]
    $filter = $nodes['Todos los archivos']
    if (-not $row -or -not $field -or -not $heading -or -not $filter -or $nodes[$north] -or
        $nodes['Volver a los resultados'] -or -not $nodes["2 de $($sizes.total) archivos seleccionados"]) { return }
    $focused = if ($find) { $field } else { $row }
    if (-not $focused.Current.HasKeyboardFocus -or
        $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -cne '1' -or
        $row.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -ne
            [Windows.Automation.ToggleState]::Off) { return }
    $box = $row.Current.BoundingRectangle
    $top = $heading.Current.BoundingRectangle.Bottom
    if ($box.IsEmpty -or $box.Top -lt $top - 1 -or $box.Bottom -gt $filter.Current.BoundingRectangle.Top - 3) { return }
    [pscustomobject]@{Offset = $box.Top - $top; Height = $box.Height}
}

function Wait-ResultReturn([string]$route, $expected) {
    $null = Wait-Until "$route restores the query, focus and result offset $($expected.Offset)" {
        $actual = Read-ResultPosition ($route -eq 'find')
        $actual -and [Math]::Abs($actual.Offset - $expected.Offset) -le 1 -and
            [Math]::Abs($actual.Height - $expected.Height) -le 1
    }
}

function Confirm-ScrolledReview {
    Enter-SearchText $search '1'
    Invoke-Button $scope
    $null = Wait-Until 'all matching files are omitted with both text files still selected' {
        (Named "2 de $($sizes.total) archivos seleccionados") -and
            (Get-UiDescription $windowHandle $scope) -ceq "Selección en esta vista (0 de $($sizes.total - 2)) · $($sizes.none)"
    }
    # Keep both navigation keys on the active private input queue. A UIA
    # checkbox can report focus just as Windows deactivates the test window.
    $inputQueue = [SelectionModifier]::new($windowHandle, $app.Id, 0, $false)
    try {
        $null = $inputQueue.Activate()
        Set-SelectionFocus $north
        Start-Sleep -Milliseconds 350
        Save-SelectionFrame 'first'
        Send-ResultKey 0x23 {
            $null = Wait-Until 'End focuses the last result' {
                (Named "Seleccionar $($sizes.last)" -Actionable).Current.HasKeyboardFocus
            }
        }
        $expected = Send-ResultKey 0x26 {
            Wait-Until 'Up focuses the previous complete row' { Read-ResultPosition $false }
        }
        Save-SelectionFrame 'origin'
    } finally { $inputQueue.Dispose() }
    foreach ($route in 'back', 'alt-left', 'escape', 'find') {
        Set-FileView 'Todos los archivos' 'Incluidos fuera de la búsqueda' 'Otros incluidos'
        Wait-OutsideFiles $sizes.total
        Set-SelectionFocus "Seleccionar $($outside[1])"
        # Never assign focus to the original file here. Each return must do
        # that itself, except Ctrl+F which explicitly targets the search.
        switch ($route) {
            'back' {
                Invoke-Button 'Volver a los resultados'
                Wait-ResultReturn $route $expected
            }
            'alt-left' {
                Invoke-Modified 18 -Activate {
                    Send-ResultKey 0x25
                    Wait-ResultReturn $route $expected
                }
            }
            'escape' {
                [TrackerText]::Press($windowHandle, 0x1b)
                Wait-ResultReturn $route $expected
            }
            'find' {
                Invoke-Modified 17 -Activate {
                    [TrackerText]::Press($windowHandle, 0x46)
                    Wait-ResultReturn $route $expected
                }
            }
        }
        if ($route -eq 'escape' -and $Editor -eq 'import') {
            Confirm-ImportDestination $route
        } else {
            Save-SelectionFrame $route
        }
    }
}

function Confirm-SelectionHistory {
    Confirm-Selection 4 $sizes.all $false $false
    Invoke-Button 'Seleccionar'
    Invoke-Button 'Solo vídeos'
    Confirm-Selection 2 $sizes.both $true $false

    # The search owns Ctrl+Z while editing. The same two videos must remain
    # selected when the query disappears and when it is entered a second time.
    Enter-SearchText $search '1'
    Confirm-Selection 2 $sizes.both $true $false 2
    Send-HistoryKey 0x5a -InSearch
    Confirm-Selection 2 $sizes.both $true $false
    Enter-SearchText $search '1'
    Confirm-Selection 2 $sizes.both $true $false 2

    # Undo the bulk action while the two affected text files are hidden.
    Send-HistoryKey 0x5a
    Confirm-Selection 4 $sizes.all $false $true 2
    Confirm-Frame 'all' 2
    Send-HistoryKey 0x59
    Confirm-Selection 2 $sizes.both $true $false 2
    Invoke-Button $south
    Confirm-Selection 1 $sizes.north $true $false 1
    Confirm-Frame 'north' 1
    Invoke-Button $undo
    Confirm-Selection 2 $sizes.both $true $true 2
    Confirm-Frame 'videos' 2
    Invoke-Button $redo
    Confirm-Selection 1 $sizes.north $true $false 1
    Send-HistoryKey 0x5a
    Confirm-Selection 2 $sizes.both $true $true 2
    Send-HistoryKey 0x5a -Shift
    Confirm-Selection 1 $sizes.north $true $false 1

    # Branch from the original selection. Only hidden files should remain
    # checked, and neither of the old gestures should be available to redo.
    Invoke-Button $undo
    Confirm-Selection 2 $sizes.both $true $true 2
    Invoke-Button $undo
    Confirm-Selection 4 $sizes.all $false $true 2
    Invoke-Button $scope
    Confirm-Selection 2 $sizes.hidden $true $false 0
    Confirm-Frame 'hidden' 0
    Confirm-OutsideReview
    Confirm-ImportDestination
    Invoke-Button 'Borrar búsqueda'
    Confirm-Selection 2 $sizes.hidden $true $false
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    if ($Editor -eq 'import') { $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"' }
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'RustTorrent library' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 30, 30, 1120, 720, $true)
    if ($Editor -eq 'files') {
        Invoke-Button 'Atlas de costa'
        Invoke-Button 'Archivos'
        Invoke-Button 'Elegir archivos…'
    }
    $null = Wait-Until "open $title" { (Named $title) -and (Named $search) }
    if ($Detached) {
        Invoke-Button 'Separar diálogo en una ventana'
        $windowHandle = Wait-Until $caption {
            $h = [SmokeWindow]::FindTitle($app.Id, $caption)
            if ($h -ne [IntPtr]::Zero -and $h -ne $manager) { $h }
        }
        [void][SmokeWindow]::MoveWindow($windowHandle, 48, 46, 550, 490, $true)
    }
    if ($Scroll) { Confirm-ScrolledReview } else { Confirm-SelectionHistory }

    Invoke-Button 'Cancelar'
    $windowHandle = $manager
    $null = Wait-Until 'only the library remains after cancelling' {
        [SmokeWindow]::FindTitle($app.Id, $caption) -eq [IntPtr]::Zero -and
            -not (Named $search) -and (Named 'Abrir torrent').Current.IsEnabled
    }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(30000) -or $app.ExitCode -ne 0) { throw 'Library did not close normally' }
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            if ($Capture) {
                $picture = Get-WindowBitmap -IncludeCaption
                try { $picture.Save((Join-Path $Work 'failure.png'), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $picture.Dispose() }
            }
            $details += [Environment]::NewLine + ((Controls | ForEach-Object { Label $_ }) -join ' | ')
            $details += [Environment]::NewLine + (Get-UiDescription $windowHandle $scope)
        } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
