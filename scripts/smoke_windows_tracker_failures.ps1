# Sourced by smoke_windows_trackers.ps1 on its isolated desktop.
function Report-Row([int]$number, [string]$result) {
    $prefix = "Tracker $($case.origin) ($number),"
    foreach ($node in (Controls)) {
        $name = $node.Current.Name
        if ($name -and $name.StartsWith($prefix) -and $name.Contains($result)) { return $node }
    }
}

function Save-FailureTable {
    $first = (Named 'Editar trackers…').Current.BoundingRectangle
    $rows = @((Controls) | Where-Object { $_.Current.Name -like 'Tracker http://127.0.0.1:*' })
    $left = ($rows | ForEach-Object { $_.Current.BoundingRectangle.Left } | Measure-Object -Minimum).Minimum
    $bottom = ($rows | ForEach-Object { $_.Current.BoundingRectangle.Bottom } | Measure-Object -Maximum).Maximum
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Failed to locate the native inspector' }
    $bitmap = Get-WindowBitmap
    try {
        $area = [Drawing.Rectangle]::FromLTRB([Math]::Max(0, [int]($left - $origin.X - 8)),
            [Math]::Max(0, [int]($first.Top - $origin.Y - 4)),
            [Math]::Min($bitmap.Width, [int]($first.Right - $origin.X + 10)),
            [Math]::Min($bitmap.Height, [int]($bottom - $origin.Y + 4)))
        $crop = $bitmap.Clone($area, $bitmap.PixelFormat)
        try { $crop.Save((Join-Path $Work 'failures.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $crop.Dispose() }
    } finally { $bitmap.Dispose() }
}

function Check-Failures {
    $case = Get-Content -LiteralPath (Join-Path $Work 'failures.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $denied = 'Acceso denegado (HTTP 403)'
    $refused = 'El tracker rechazó el anuncio'
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 1130, 770, $true)
    Invoke-Button 'Reanudar'
    $null = Wait-Until 'three real reports from the same origin with two different failures' {
        (Report-Row 1 'Seeders 9') -and (Report-Row 2 $denied) -and (Report-Row 3 $refused)
    } 40
    Check-Redaction
    if ($Baseline) {
        if (Named 'Con errores (2)') { throw 'This executable already has the failure filter' }
        Enter-SearchText 'Buscar un tracker' '403'
        $null = Wait-Until 'the status text search only finds the HTTP error' {
            (Report-Row 2 $denied) -and -not (Report-Row 1 '') -and -not (Report-Row 3 '')
        }
        if ($Capture) { Save-FailureTable }
    } else {
        Invoke-Button 'Con errores (2)'
        $null = Wait-Until 'the healthy sibling is hidden and both failure types remain' {
            -not (Report-Row 1 '') -and (Report-Row 2 $denied) -and (Report-Row 3 $refused)
        }
        if ($Capture) { Save-FailureTable }
        Check-Redaction
        Enter-SearchText 'Buscar un tracker' '403'
        $null = Wait-Until 'search narrows the active failure filter without changing its count' {
            (Named 'Con errores (2)') -and (Report-Row 2 $denied) -and -not (Report-Row 1 '') -and -not (Report-Row 3 '')
        }
        Invoke-Button 'Borrar búsqueda'
        $null = Wait-Until 'clearing text restores both failing trackers only' {
            -not (Report-Row 1 '') -and (Report-Row 2 $denied) -and (Report-Row 3 $refused)
        }
        Invoke-Control 'the failed second tracker' { Report-Row 2 $denied }
        $null = Wait-Until 'tracker actions' { Named 'Gestionar este tracker…' }
        Check-Redaction
        Invoke-Button 'Gestionar este tracker…'
        $null = Wait-Until 'editor opens with the failed tracker selected' { (Named 'Editar dirección').Current.IsEnabled }
        Check-Redaction
        Invoke-Button 'Editar dirección'
        $caption = 'Dirección del tracker'
        $field = Wait-Until 'the explicit address editor has the second private URL' {
            if ((Field-Value $caption) -ceq $case.original) { Edit-Field $caption }
        }
        $field.SetFocus()
        $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).DocumentRange.Select()
        $null = Wait-Until 'the current failed URL is selected for replacement' {
            (Edit-Field $caption).GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()[0].GetText(-1) -ceq $case.original
        }
        [TrackerText]::Type($windowHandle, $case.replacement)
        $null = Wait-Until 'the replacement URL was entered' { (Field-Value $caption) -ceq $case.replacement }
        Invoke-Button 'Aplicar a la lista'
        $null = Wait-Until 'the ordinary tracker list is visible after applying the edit' {
            (Named 'Añadir trackers') -and -not (Edit-Field $caption)
        }
        Check-Redaction
        Invoke-Button 'Guardar'
        $null = Wait-Until 'only the independent protocol refusal remains in the live filter' {
            (Named 'Con errores (1)') -and (Report-Row 3 $refused) -and -not (Report-Row 1 '') -and -not (Report-Row 2 '')
        } 30
        [IO.File]::WriteAllText((Join-Path $Work 'recover'), '')
        $null = Wait-Until 'the active filter empties when the third tracker recovers' {
            (Named 'Con errores (0)') -and (Named 'Ningún tracker tiene un error en su último anuncio.') -and
                (Named 'Ver todos los trackers') -and -not (Report-Row 3 '')
        } 100
        Invoke-Button 'Ver todos los trackers'
        $null = Wait-Until 'updated seeder counts are attached to the right occurrences' {
            (Report-Row 1 'Seeders 9') -and (Report-Row 2 'Seeders 23') -and (Report-Row 3 'Seeders 5')
        }
        Check-Redaction
    }
    Invoke-Button 'Pausar'
    $null = Wait-Until 'the selected transfer is paused again' { (Named 'Reanudar').Current.IsEnabled }
}
