# Loaded on the isolated Windows desktop of the tracker inspector.
function Measure-TrackerRows([string]$sample, [string]$message, [string]$action) {
    foreach ($width in 1040, 640) {
        $height = if ($width -eq 1040) { 700 } else { 520 }
        [void][SmokeWindow]::MoveWindow($windowHandle, 48, 46, $width, $height, $true)
        $window = [SmokeWindow+Rect]::new()
        $null = Wait-Until "the toolbar follows the $width-pixel window" {
            [void][SmokeWindow]::GetWindowRect($windowHandle, [ref]$window)
            $edit = (Named 'Editar trackers…' -Actionable).Current.BoundingRectangle
            $inset = $window.Right - $edit.Right
            $window.Right - $window.Left -eq $width -and $inset -ge 0 -and $inset -lt 50
        }
        Start-Sleep -Milliseconds 250
        if ($message) {
            $controls = [ordered]@{ message = (Named $message); action = (Named $action -Actionable) }
        } else {
            $controls = [ordered]@{
                count = (Named '3 trackers')
                errors = (Named 'Con errores (2)' -Actionable)
                search = (Edit-Field 'Buscar un tracker')
                edit = (Named 'Editar trackers…' -Actionable)
            }
        }
        $file = "tracker-toolbar-$sample$width"
        $frame = Get-WindowBitmap -IncludeCaption
        try {
            if ($Capture) {
                $frame.Save((Join-Path $Work "$file.png"), [Drawing.Imaging.ImageFormat]::Png)
            }
            $baselines = [ordered]@{}
            $scale = (Edit-Field 'Buscar un tracker').Current.BoundingRectangle.Height / 32
            foreach ($key in $controls.Keys) {
                $box = $controls[$key].Current.BoundingRectangle
                # Leave borders and the search icon outside the text sample.
                $inset = if ($key -in 'count', 'message') { 0 } else { 4 }
                $left = if ($key -eq 'search') { 32 } else { $inset }
                $area = [Drawing.Rectangle]::FromLTRB(
                    [int][Math]::Ceiling($box.Left - $window.Left + $left * $scale),
                    [int][Math]::Ceiling($box.Top - $window.Top + $inset * $scale),
                    [int][Math]::Floor($box.Right - $window.Left - $inset * $scale),
                    [int][Math]::Floor($box.Bottom - $window.Top - $inset * $scale))
                $background = $frame.GetPixel($area.Left, $area.Top)
                $baselines[$key] = Get-TextBaseline $frame $area $background
            }
            $spread = $baselines.Values | Measure-Object -Minimum -Maximum
            $record = [ordered]@{ width = $width; height = $height; scale = $scale; baselines = $baselines }
            $record | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath (Join-Path $Work "$file.json") -Encoding UTF8
            if ($spread.Maximum - $spread.Minimum -gt 1) {
                "$file px: $($baselines | ConvertTo-Json -Compress)"
            }
        } finally { $frame.Dispose() }
    }
}

function Confirm-TrackerToolbar {
    $mismatches = @(
        Measure-TrackerRows
        Enter-SearchText 'Buscar un tracker' 'abcd'
        $empty = 'Ningún resultado para esta búsqueda.'
        $null = Wait-Until 'the search hides both failed trackers' { (Named $empty) -and (Named 'Quitar filtros') }
        Measure-TrackerRows 'no-results-' $empty 'Quitar filtros'
        Invoke-Button 'Borrar búsqueda'
        $null = Wait-Until 'both failed accounts return before recovery' { (Report-Row 2 '') -and (Report-Row 3 '') }
        [IO.File]::WriteAllText((Join-Path $Work 'allow-toolbar-recovery'), '')
        $empty = 'Ningún tracker tiene un error en su último anuncio.'
        $null = Wait-Until 'the active failure filter becomes empty after both loopback accounts recover' {
            (Named 'Con errores (0)') -and (Named $empty) -and (Named 'Ver todos los trackers')
        } 75
        Measure-TrackerRows 'no-errors-' $empty 'Ver todos los trackers'
    )
    if ($mismatches) { throw "Tracker text differs by more than one painted pixel. $($mismatches -join ' / ')" }
}

function Check-TrackerRetry {
    $case = Get-Content -LiteralPath (Join-Path $Work 'failures.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $denied = 'Acceso denegado (HTTP 403)'
    $refused = 'El tracker rechazó el anuncio'
    $retry = 'Reintentar anuncio'
    [void][SmokeWindow]::MoveWindow($windowHandle, 48, 46, 1040, 700, $true)
    Invoke-Button 'Reanudar'
    $null = Wait-Until 'distinct reports from three accounts on the same URL path' {
        (Report-Row 1 'Seeders 9') -and (Report-Row 2 $denied) -and (Report-Row 3 $refused)
    } 35
    Invoke-Button 'Con errores (2)'
    $row = Wait-Until 'the failed account is visible with its identical-origin sibling filtered out' {
        if (-not (Report-Row 1 '') -and (Report-Row 3 $refused)) { Report-Row 2 $denied }
    }
    if ($ToolbarLayout) {
        Confirm-TrackerToolbar
        Invoke-Button 'Pausar'
        $null = Wait-Until 'the toolbar fixture is paused again' { (Named 'Reanudar').Current.IsEnabled }
        return
    }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    if ($Baseline) {
        # On 0.118 Shift+F10 only applied to peer rows.
        Invoke-Control 'the denied tracker' { Report-Row 2 $denied }
        $null = Wait-Until 'the original tracker menu' { Named 'Gestionar este tracker…' }
    } else {
        $row.SetFocus()
        $null = Wait-Until 'keyboard focus on the denied account' { (Report-Row 2 $denied).Current.HasKeyboardFocus }
        Invoke-Modified 16 {
            [TrackerText]::Press($windowHandle, 0x79)
            $null = Wait-Until 'Shift+F10 opens the failed account menu' { Named 'Gestionar este tracker…' }
        }
    }
    Check-Redaction
    if ($Capture) {
        Start-Sleep -Milliseconds 300
        $frame = Get-WindowBitmap -IncludeCaption
        try { $frame.Save((Join-Path $Work 'retry-menu.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $frame.Dispose() }
    }
    function Close-TrackerMenu {
        [TrackerText]::Press($windowHandle, 0x1b)
        $null = Wait-Until 'the tracker menu closes' { -not (Named 'Gestionar este tracker…') }
    }
    if ($Baseline) {
        if (Named $retry -Actionable) { throw 'The baseline already offers a manual tracker retry' }
        Close-TrackerMenu
    } else {
        $null = Wait-Until 'manual retry is enabled for the selected 403' { (Named $retry -Actionable).Current.IsEnabled }
        # Use the published retry times instead of guessing the randomized backoff.
        # At least 15 seconds must remain on *both* accounts before the click.
        $margin = Wait-Until 'two independent automatic retries more than 15 seconds away' {
            $target = (Report-Row 2 $denied).Current.Name
            $sibling = (Report-Row 3 $refused).Current.Name
            if ($target -match 'Reintento en (\d+) s') {
                $first = [int]$matches[1]
                if ($sibling -match 'Reintento en (\d+) s') {
                    $remaining = [Math]::Min($first, [int]$matches[1])
                    if ($remaining -ge 15) { return $remaining }
                }
            }
        } 90
        [IO.File]::WriteAllText((Join-Path $Work 'retry-window'), "$margin")
        $null = Wait-Until 'wire counter armed before the click' { Test-Path -LiteralPath (Join-Path $Work 'retry-ready') } 3
        Invoke-Button $retry
        $null = Wait-Until 'only the requested account is retrying while its HTTP response is held' {
            (Test-Path -LiteralPath (Join-Path $Work 'retry-on-wire')) -and
                (Report-Row 2 'Reintentando anuncio…') -and (Report-Row 2 $denied) -and
                (Report-Row 3 $refused) -and -not (Report-Row 3 'Reintentando anuncio…') -and
                -not (Report-Row 1 '') -and -not (Named $retry)
        } 10
        if ($Capture) {
            $frame = Get-WindowBitmap -IncludeCaption
            try { $frame.Save((Join-Path $Work 'retry-pending.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $frame.Dispose() }
        }
        [IO.File]::WriteAllText((Join-Path $Work 'observed-retrying'), '')
        $null = Wait-Until 'only the unrelated failure remains in the live filter' {
            (Named 'Con errores (1)') -and (Report-Row 3 $refused) -and
                -not (Report-Row 2 '') -and -not (Report-Row 1 '') -and -not (Named $retry)
        } 7
        [IO.File]::WriteAllText((Join-Path $Work 'recovered'), '')
        $null = Wait-Until 'only the chosen tracker announced before the deadline' {
            Test-Path -LiteralPath (Join-Path $Work 'checked-announce')
        } 3
        Invoke-Button 'Con errores (1)'
        $null = Wait-Until 'seed counts belong to the right same-origin account' {
            (Report-Row 1 'Seeders 9') -and (Report-Row 2 'Seeders 23') -and (Report-Row 3 $refused)
        }
        Invoke-Control 'the healthy tracker' { Report-Row 1 'Seeders 9' }
        $null = Wait-Until 'the healthy tracker has a management menu' { Named 'Gestionar este tracker…' }
        if ((Named $retry -Actionable).Current.IsEnabled) { throw 'A healthy tracker offered an early retry' }
        Close-TrackerMenu
    }
    Invoke-Button 'Pausar'
    $null = Wait-Until 'the remaining failed account has no automatic retry while paused' {
        (Named 'Reanudar').Current.IsEnabled -and (Report-Row 3 'Sin reintento programado')
    }
    Invoke-Control 'the failed account on a paused transfer' { Report-Row 3 $refused }
    $null = Wait-Until 'the paused tracker menu is available' { Named 'Gestionar este tracker…' }
    if ((Named $retry -Actionable).Current.IsEnabled) { throw 'A paused transfer offered to contact the tracker' }
    Check-Redaction
    Close-TrackerMenu
}
