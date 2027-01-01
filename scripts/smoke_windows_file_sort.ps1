# Native Windows UI Automation worker for smoke_windows_file_sort.py.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$CaptureCompact,
      [switch]$SearchReturn, [switch]$SearchScope, [switch]$FileMenu)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$full = 'Costa 2/Plano 2.csv'
$empty = 'Costa 2/Plano 10.csv'
$partial = 'Costa 10/Plano 2.csv'
$omitted = 'Costa 10/Plano 10.csv'

function Wait-Order([string[]]$names) {
    $null = Wait-Until ('visible row order: ' + ($names -join ', ')) {
        $rows = @(Controls | Where-Object {
            $_.Current.IsKeyboardFocusable -and $_.Current.Name -cin $names -and
                -not $_.Current.BoundingRectangle.IsEmpty
        } | Sort-Object { $_.Current.BoundingRectangle.Top } | ForEach-Object { $_.Current.Name })
        ($rows -join '|') -ceq ($names -join '|')
    }
}

function Sort-Files($column, [string[]]$names) {
    Invoke-Button "Ordenar por $column"
    Wait-Order $names
}

function File-Action($name) {
    Invoke-Button 'Selección de archivos'
    Invoke-Button $name
}

function Sort-WithKeyboard($column, [string[]]$ordered) {
    $label = "Ordenar por $column"
    (Named $label).SetFocus()
    $null = Wait-Until "keyboard focus on $label" { (Named $label).Current.HasKeyboardFocus }
    $scan = [SmokeWindow]::MapVirtualKey(13, 0)
    $down = 1 -bor ($scan -shl 16)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]13, [IntPtr]$down)) { throw 'Enter down failed' }
    Start-Sleep -Milliseconds 80
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]13, [IntPtr]($down -bor 0xc0000000))) {
        throw 'Enter up failed'
    }
    Wait-Order $ordered
}

function Header-Fits {
    $labels = @('Ordenar por Nombre', 'Selección de archivos', 'Ordenar por Tamaño',
                'Ordenar por Descarga', 'Prioridad de descarga')
    $nodes = @(Controls)
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { return $false }
    $right = $origin.X
    foreach ($name in $labels) {
        $node = $nodes | Where-Object { $_.Current.Name -ceq $name } | Select-Object -First 1
        if (-not $node) { return $false }
        $box = $node.Current.BoundingRectangle
        if ($box.IsEmpty -or $box.Height -lt 22 -or $box.Width -lt 24 -or $box.Left -lt $right - 1 -or
                $box.Right -gt $origin.X + $client.Right + 1) {
            return $false
        }
        $right = $box.Right
    }
    return $true
}

function Save-Inspector($file) {
    $tab = (Named 'Archivos').Current.BoundingRectangle
    $bottom = (@(Controls) | Where-Object { $_.Current.Name -cin @($full, $partial, $empty, $omitted) } |
        ForEach-Object { $_.Current.BoundingRectangle.Bottom } | Measure-Object -Maximum).Maximum
    $right = (Named 'Ubicación').Current.BoundingRectangle.Right
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client bounds' }
    $bitmap = Get-WindowBitmap
    try {
        $crop = [Drawing.Rectangle]::FromLTRB(
            [Math]::Max(0, [Math]::Floor($tab.Left - $origin.X - 6)),
            [Math]::Max(0, [Math]::Floor($tab.Top - $origin.Y - 6)),
            [Math]::Min($bitmap.Width, [Math]::Ceiling($right - $origin.X + 6)),
            [Math]::Min($bitmap.Height, [Math]::Ceiling($bottom - $origin.Y + 6)))
        $panel = $bitmap.Clone($crop, $bitmap.PixelFormat)
        try { $panel.Save((Join-Path $Work $file), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $panel.Dispose() }
    } finally { $bitmap.Dispose() }
}

function Set-InspectorSize([int]$width, [int]$height) {
    $frame = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Missing library window' }
    $w = $width + $frame.Right - $frame.Left - $client.Right
    $h = $height + $frame.Bottom - $frame.Top - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 34, 30, $w, $h, $true)) { throw 'Cannot size the library' }
    $null = Wait-Until "Files inspector in a $width x $height client" {
        [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -and
            $client.Right -eq $width -and $client.Bottom -eq $height -and (Header-Fits)
    }
}

function Assert-FileMenu([bool]$group, [string]$captureName) {
    $plural = @('Copiar nombres', 'Copiar rutas relativas')
    $single = @('Copiar nombre', 'Copiar ruta relativa', 'Ver piezas del archivo', 'Mostrar en el Explorador',
                'Abrir carpeta en el sistema', 'Buscar archivos *.csv')
    $required = if ($group) { $plural } else { $single }
    $forbidden = if ($group) { $single } else { $plural }
    $required += 'Omitir de la descarga'
    $null = Wait-Until "file commands for $($required[0])" { Named $required[0] -Actionable }
    Start-Sleep -Milliseconds 300
    # Snapshot the whole menu together. A second call for each name can combine
    # the last frame of the group menu with the first frame of a single file.
    $cache = [Windows.Automation.CacheRequest]::new()
    foreach ($property in 'NameProperty', 'ControlTypeProperty', 'BoundingRectangleProperty', 'IsEnabledProperty') {
        $cache.Add([Windows.Automation.AutomationElement]::$property)
    }
    $active = $cache.Activate()
    try { $nodes = Controls } finally { $active.Dispose() }
    $bounds = @{}
    $heading = $null
    foreach ($node in $nodes) {
        $item = $node.Cached
        if ($item.Name -ceq '2 elementos seleccionados' -and $item.ControlType -eq [Windows.Automation.ControlType]::Text) {
            $heading = $item.BoundingRectangle
        }
        if ($item.Name -cin $forbidden) { throw "Wrong selection scope for '$($item.Name)'" }
        if ($item.Name -cnotin $required -or $item.ControlType -eq [Windows.Automation.ControlType]::Text) { continue }
        if (-not $item.IsEnabled -or $bounds.ContainsKey($item.Name)) { throw "Disabled or duplicate '$($item.Name)'" }
        $bounds[$item.Name] = $item.BoundingRectangle
    }
    foreach ($label in $required) {
        if (-not $bounds.ContainsKey($label)) { throw "Missing file command '$label'" }
    }
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client origin' }
    $image = Get-WindowBitmap
    try {
        $reference = $bounds[$required[0]]
        $bottom = $origin.Y + 4
        if ($group) {
            if (-not $heading -or $heading.IsEmpty -or $heading.Top -lt $bottom -or
                $heading.Left -lt $origin.X + 4 -or $heading.Right -gt $origin.X + $image.Width - 4) {
                throw "Missing or clipped selection count at $heading"
            }
            # Align the count with the menu text after padding, icon and gap.
            if ([Math]::Abs($heading.Left - $reference.Left - (9 + 16 + 9)) -gt 1) {
                throw "Selection count does not line up with menu captions"
            }
            $bottom = $heading.Bottom
        }
        foreach ($label in ($required | Sort-Object { $bounds[$_].Top })) {
            $rect = $bounds[$label]
            if ($rect.IsEmpty -or $rect.Left -lt $origin.X + 4 -or $rect.Right -gt $origin.X + $image.Width - 4 -or
                $rect.Top -lt $bottom -or $rect.Bottom -gt $origin.Y + $image.Height - 4 -or
                $rect.Height -lt 28 -or [Math]::Abs($rect.Height - $reference.Height) -gt 1 -or
                [Math]::Abs($rect.Left - $reference.Left) -gt 1 -or [Math]::Abs($rect.Right - $reference.Right) -gt 1) {
                throw "Clipped, overlapping or misaligned '$label' at $rect relative to $reference"
            }
            # UIA also exposes clipped rows. Look for painted letters beyond the icon.
            $text = [Drawing.Rectangle]::FromLTRB($rect.Left - $origin.X + 29, $rect.Top - $origin.Y + 2,
                $rect.Right - $origin.X - 4, $rect.Bottom - $origin.Y - 2)
            $background = $image.GetPixel($text.Left, $text.Top)
            if ($label -ceq $required[1]) {
                # The final shortcut is painted separately from the accessible name.
                $shortcut = [Drawing.Rectangle]::new($text.Right - 52, $text.Top, 52, $text.Height)
                $null = Get-TextBaseline $image $shortcut $background
                $text.Width -= $shortcut.Width
            }
            $null = Get-TextBaseline $image $text $background
            $bottom = $rect.Bottom
        }
        if ($captureName) { $image.Save((Join-Path $Work "$captureName.png"), [Drawing.Imaging.ImageFormat]::Png) }
    } finally { $image.Dispose() }
    [TrackerText]::Press($windowHandle, 0x1b)
    $null = Wait-Until 'Escape dismisses the file menu' { -not (Named $required[0] -Actionable) }
}

function Test-FileMenu {
    Invoke-Button 'Costa 2'
    $null = Wait-Until 'the completed file and its pending neighbour' {
        (Get-UiDescription $windowHandle $full -Focusable) -match '100\s*% descargado' -and
        (Get-UiDescription $windowHandle $empty -Focusable) -match '\b0\s*% descargado'
    } 30
    foreach ($width in 1120, 680) {
        if ($width -eq 1120) {
            Set-InspectorSize 1120 720
            $prefix = if ($Capture) { 'file-sort' }
        } else {
            Set-InspectorSize 680 470
            $prefix = if ($CaptureCompact) { 'file-sort-compact' }
        }
        File-Action 'Seleccionar todo'
        $null = Wait-Until 'both file rows selected in Costa 2' {
            -not (Named 'Invertir selección') -and
            (Get-UiDescription $windowHandle $full -Focusable) -like 'Fila seleccionada,*' -and
            (Get-UiDescription $windowHandle $empty -Focusable) -like 'Fila seleccionada,*'
        }
        Open-RowContextMenuAtRight $full
        Assert-FileMenu $true $(if ($prefix) { "$prefix-group" })
        Invoke-Button $full
        $null = Wait-Until 'only the completed file selected' {
            (Get-UiDescription $windowHandle $full -Focusable) -like 'Fila seleccionada,*' -and
            (Get-UiDescription $windowHandle $empty -Focusable) -like 'Fila no seleccionada,*'
        }
        Open-RowContextMenuAtRight $full
        Assert-FileMenu $false $prefix
        Invoke-Modified 16 -Activate {
            $null = Wait-Until 'keyboard focus on the complete file' {
                $row = Named $full -Actionable
                if (-not $row.Current.HasKeyboardFocus) { $row.SetFocus(); return $false }
                return $true
            }
            [TrackerText]::Press($windowHandle, 0x79)
            $null = Wait-Until 'Shift+F10 opens the file menu' { Named 'Copiar ruta relativa' -Actionable }
        }
        $null = Wait-Until 'Shift+F10 focuses the first file command' {
            (Named 'Buscar archivos *.csv' -Actionable).Current.HasKeyboardFocus
        }
        Assert-FileMenu $false $(if ($prefix) { "$prefix-keyboard" })
        $null = Wait-Until 'Escape restores the original file row' {
            (Named $full -Actionable).Current.HasKeyboardFocus
        }
    }
}

function Test-FileSort {
    Wait-Order @('Costa 2', 'Costa 10', 'Hojas', 'Notas.txt')
    Enter-SearchText 'Buscar en el torrent' 'plano'
    $null = Wait-Until 'verified completion, partial progress, zero bytes, and one omitted file' {
        (Get-UiDescription $windowHandle $full) -match '100\s*% descargado' -and
        (Get-UiDescription $windowHandle $partial) -match '25\s*% descargado' -and
        (Get-UiDescription $windowHandle $empty) -match '\b0\s*% descargado' -and
        (Get-UiDescription $windowHandle $omitted) -match 'Omitido'
    } 30
    Sort-Files 'Tamaño' @($partial, $omitted, $empty, $full)
    $null = Wait-Until 'separate sort and selection hit targets' { Header-Fits }
    Sort-Files 'Tamaño' @($full, $empty, $omitted, $partial)
    Sort-Files 'Descarga' @($full, $partial, $empty, $omitted)
    Invoke-Button $partial
    File-Action 'Omitir de la descarga'
    Wait-Order @($full, $empty, $partial, $omitted)
    $null = Wait-Until 'the newly omitted row remains selected as its position changes' {
        (Get-UiDescription $windowHandle $partial) -match 'Fila seleccionada,.*Omitido'
    }
    File-Action 'Incluir en la descarga'
    Wait-Order @($full, $partial, $empty, $omitted)
    if ($Capture) {
        File-Action 'Quitar selección'
        $null = Wait-Until 'restored file with its verified bytes visible' {
            (Get-UiDescription $windowHandle $partial) -match 'Fila no seleccionada,.*25\s*% descargado'
        }
        Save-Inspector 'file-sort.png'
    }
    # Invert a single row to create a group that includes an omitted file and spans both folders.
    Invoke-Button $empty
    File-Action 'Invertir selección'
    Sort-Files 'Descarga' @($empty, $partial, $full, $omitted)
    Sort-Files 'Nombre' @($full, $partial, $empty, $omitted)
    Sort-Files 'Nombre' @($empty, $omitted, $full, $partial)
    Sort-Files 'Nombre' @($full, $partial, $empty, $omitted)
    [void][SmokeWindow]::MoveWindow($windowHandle, 34, 30, 681, 710, $true)
    $null = Wait-Until 'compact sort controls and selected count fit beside each other' { Header-Fits }
    Sort-WithKeyboard 'Nombre' @($empty, $omitted, $full, $partial)
    $null = Wait-Until 'three selected original paths in the compact inspector' {
        foreach ($name in @($full, $partial, $omitted)) {
            if ((Get-UiDescription $windowHandle $name) -notlike 'Fila seleccionada,*') { return $false }
        }
        (Get-UiDescription $windowHandle $empty) -like 'Fila no seleccionada,*'
    }
    Invoke-Button 'Selección de archivos'
    $null = Wait-Until 'selection menu opens for the compact group' {
        (Named 'Omitir de la descarga').Current.IsEnabled -and (Named 'Incluir en la descarga').Current.IsEnabled
    }
    Invoke-Button 'Selección de archivos'
    $null = Wait-Until 'compact selection menu closed' { -not (Named 'Invertir selección') }
    if ($CaptureCompact) { Save-Inspector 'file-sort-compact.png' }
    Invoke-Button 'Prioridad de descarga'
    $null = Wait-Until 'three original files remain selected despite reordering' { Named '3 elementos seleccionados' }
    Invoke-Button 'Alta'
    $null = Wait-Until 'priority applied to the same three paths' {
        foreach ($name in @($full, $partial, $omitted)) {
            if ((Get-UiDescription $windowHandle $name) -notmatch 'Prioridad alta') { return $false }
        }
        (Get-UiDescription $windowHandle $empty) -match 'Prioridad baja'
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 34, 30, 1170, 790, $true)
    Invoke-Button 'Borrar búsqueda'
    Sort-Files 'Tamaño' @('Hojas', 'Costa 10', 'Costa 2', 'Notas.txt')
    Sort-Files 'Tamaño' @('Costa 2', 'Costa 10', 'Hojas', 'Notas.txt')
    # The folders have 1/3, 1/4 and no wanted bytes. A complete root file stays after them.
    Sort-Files 'Descarga' @('Costa 2', 'Costa 10', 'Hojas', 'Notas.txt')
    Sort-Files 'Descarga' @('Costa 10', 'Costa 2', 'Hojas', 'Notas.txt')
    Sort-Files 'Nombre' @('Costa 2', 'Costa 10', 'Hojas', 'Notas.txt')
    Enter-SearchText 'Buscar en el torrent' 'hoja'
    $null = Wait-Until 'start of a virtualized 160-row result' {
        (Named 'Hojas/Hoja 1.csv') -and -not (Named 'Hojas/Hoja 117.csv')
    }
    Invoke-Button 'Ordenar por Tamaño'
    Wait-Order @('Hojas/Hoja 117.csv', 'Hojas/Hoja 1.csv', 'Hojas/Hoja 2.csv')
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 34, 30, 1170, 790, $true)
    if ($SearchReturn -or $SearchScope -or $FileMenu) {
        . (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
    }
    if ($SearchScope) {
        . (Join-Path $PSScriptRoot 'smoke_windows_library_search.ps1')
        Test-LibrarySearch
    } else {
        Invoke-Button 'Cartas de costa'
        Invoke-Button 'Archivos'
        if ($FileMenu) {
            Test-FileMenu
        } elseif ($SearchReturn) {
            . (Join-Path $PSScriptRoot 'smoke_windows_file_search_return.ps1')
            Test-FileSearchReturn
        } else {
            Test-FileSort
        }
    }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not close normally'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    $focusLog = Join-Path $Work 'input-focus.txt'
    if (Test-Path -LiteralPath $focusLog) { $details += (Get-Content -Raw -LiteralPath $focusLog) }
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
            if ($SearchScope) {
                foreach ($node in (Controls | Where-Object { $_.Current.HasKeyboardFocus -or $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit })) {
                    $details += [Environment]::NewLine + ("Focus={0}, name={1}, value={2}, bounds={3}" -f $node.Current.HasKeyboardFocus,
                        $node.Current.Name, $node.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true), $node.Current.BoundingRectangle)
                }
            }
            foreach ($name in @($full, $partial, $empty, $omitted)) {
                $details += [Environment]::NewLine + "$name - " + (Get-UiDescription $windowHandle $name)
            }
        } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
