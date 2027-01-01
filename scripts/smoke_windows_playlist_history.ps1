# Native UI Automation worker for the two processes in smoke_windows_playlist_history.py.
param([string]$Application, [string]$Work, [switch]$Reopen, [switch]$Capture, [switch]$Autoplay, [switch]$Skipped,
      [switch]$RecoverSkipped, [switch]$EpisodeStart, [switch]$SearchHistory, [switch]$HoldReader, [switch]$HoldFinalReader)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -LiteralPath (Join-Path $Work 'fixture.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero

function Read-Clock([switch]$WithBounds) {
    foreach ($node in (Controls)) {
        if ($node.Current.Name -match '^Ir a un momento \(Ctrl\+G\) · (\d+):(\d\d)$') {
            $seconds = 60 * [int]$matches[1] + [int]$matches[2]
            if ($WithBounds) { return [pscustomobject]@{ Second = $seconds; Bounds = $node.Current.BoundingRectangle } }
            return $seconds
        }
    }
    if (-not $WithBounds) { return -1 }
}

function Decoded-Colour($colour, [string]$captureName) {
    $image = Get-WindowBitmap
    try {
        $pixel = $image.GetPixel([int]($image.Width * .38), [int]($image.Height * .49))
        $matched = switch ($colour) {
            green { $pixel.G -gt 125 -and $pixel.R -lt 100 -and $pixel.B -lt 110 }
            blue { $pixel.B -gt 125 -and $pixel.R -lt 100 -and $pixel.G -lt 110 }
            default { $pixel.R -gt 140 -and $pixel.G -lt 100 -and $pixel.B -lt 110 }
        }
        if ($matched -and $Capture -and $captureName) {
            $image.Save((Join-Path $Work $captureName), [Drawing.Imaging.ImageFormat]::Png)
        }
        return $matched
    } finally { $image.Dispose() }
}

function Playlist-Row($caption) {
    foreach ($node in (Controls)) {
        if ($node.Current.Name -ceq $caption -and $node.Current.IsKeyboardFocusable -and
            $node.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsTogglePatternAvailableProperty)) {
            return $node
        }
    }
}

function Save-ControlRegion([string[]]$labels, $filename, [Drawing.Bitmap]$source, [int]$leadingInset = 8) {
    $bounds = [Windows.Rect]::Empty
    foreach ($label in $labels) {
        $control = Named $label
        if (-not $control -or $control.Current.BoundingRectangle.IsEmpty) { throw "Cannot locate $label for capture" }
        $bounds = [Windows.Rect]::Union($bounds, $control.Current.BoundingRectangle)
    }
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Window closed' }
    $frame = if ($source) { $source } else { Get-WindowBitmap }
    try {
        $crop = [Drawing.Rectangle]::FromLTRB(
            [Math]::Max(0, [Math]::Floor($bounds.Left - $origin.X) - $leadingInset),
            [Math]::Max(0, [Math]::Floor($bounds.Top - $origin.Y) - $leadingInset),
            [Math]::Min($frame.Width, [Math]::Ceiling($bounds.Right - $origin.X) + 16),
            [Math]::Min($frame.Height, [Math]::Ceiling($bounds.Bottom - $origin.Y) + 16))
        $region = $frame.Clone($crop, $frame.PixelFormat)
        try { $region.Save((Join-Path $Work $filename), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $region.Dispose() }
    } finally { if (-not $source) { $frame.Dispose() } }
}

function Bookmark-RowPainted($target, $neighbour) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return $false }
    $image = Get-WindowBitmap
    try {
        # Sample empty space between the checkbox and the indented filename on each row.
        $samples = foreach ($label in $target, $neighbour) {
            $node = Named $label
            if (-not $node) { return $false }
            $row = $node.Current.BoundingRectangle
            $x = [int]($row.Left - $origin.X + .94 * $row.Height)
            $y = [int]($row.Top - $origin.Y + .5 * $row.Height)
            $image.GetPixel($x, $y)
        }
        $mark, $plain = $samples
        # The focused row has a rust tint, even when its native window is in the background.
        $contrast = [Math]::Max([Math]::Abs($mark.R-$plain.R),
            [Math]::Max([Math]::Abs($mark.G-$plain.G), [Math]::Abs($mark.B-$plain.B)))
        return $mark.R -gt $mark.G + 12 -and $mark.R -gt $mark.B + 20 -and
            [Math]::Abs($plain.R - $plain.G) -lt 10 -and $contrast -gt 12
    } finally { $image.Dispose() }
}

function Save-BookmarkWindow([string]$name) {
    if (-not $Capture) { return }
    $image = Get-WindowBitmap -IncludeCaption
    try { $image.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Start-HistoryReader {
    [IO.File]::WriteAllText((Join-Path $Work 'history-reader.request'), '')
    $null = Wait-Until 'playback history reader active' { Test-Path -LiteralPath (Join-Path $Work 'history-reader.ready') }
}

function Test-HistoryReader {
    if ($Reopen) {
        Invoke-Button 'Continuar viendo' 30
        if ($HoldFinalReader) {
            $clock = [IO.File]::ReadAllText((Join-Path $Work 'history-position'))
        }
        $null = Wait-Until 'the untouched 0:48 episode and the expected green episode state after relaunch' {
            if (-not (Named "Continuar $($case.current), $($case.title), desde 0:48").Current.IsEnabled -or
                -not (Named "Olvidar la posición de $($case.current)").Current.IsEnabled) { return $false }
            if ($HoldFinalReader) {
                return (Named "Continuar $($case.bookmark), $($case.title), desde $clock").Current.IsEnabled
            }
            -not (Named "Olvidar la posición de $($case.bookmark)")
        }
        Save-BookmarkWindow 'history-reopened'
        Invoke-Button 'Continuar viendo'
        return
    }

    Invoke-Button $case.title 30
    Invoke-Button 'Archivos'
    $null = Wait-Until 'both local videos verified on the paused transfer' {
        (Get-UiDescription $windowHandle $case.current) -match '100\s*% descargado' -and
            (Get-UiDescription $windowHandle $case.bookmark) -match '100\s*% descargado'
    } 30
    Play-FileRow $case.bookmark
    $null = Wait-Until 'green episode advancing from its saved position' {
        (Read-Clock) -ge 38 -and (Decoded-Colour 'green')
    } 30
    if ($HoldFinalReader) {
        # Arm before the desired frame exists. Keep the controls visible without
        # seeking or changing settings, both of which would cause another save.
        (Named 'Pausar (Espacio)' -Actionable).SetFocus()
        Start-HistoryReader
        $before = [int][IO.File]::ReadAllText((Join-Path $Work 'history-before'))
        $null = Wait-Until 'green episode two seconds beyond the locked bookmark' {
            (Read-Clock) -ge ($before + 2) -and (Decoded-Colour 'green')
        }
    }
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'green episode paused with sound off' {
        (Named 'Reproducir (Espacio)') -and (Named 'Activar sonido (M)')
    }
    $paused = Read-Clock
    if ($HoldFinalReader) {
        if ($paused -lt ($before + 2)) { throw 'The paused scene did not advance beyond the saved position' }
        Save-BookmarkWindow 'history-closing'
        $back = Wait-Until 'leave the paused video' {
            $button = Named 'Volver a transferencias (Esc)' -Actionable
            if ($button -and $button.Current.IsEnabled) {
                $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
            }
        }
        $pending = Join-Path $Work 'history-closing.pending'
        [IO.File]::WriteAllText($pending, [string]$paused)
        [IO.File]::Move($pending, (Join-Path $Work 'history-closing'))
        $back.Invoke()
        $null = Wait-Until 'the last decoder checkpoint replaced the locked profile' {
            Test-Path -LiteralPath (Join-Path $Work 'history-reader.checked')
        }
        return
    }
    Invoke-Button 'Lista'
    $other = "$($case.current) · Continuar desde 0:48"
    $options = "Opciones de $($case.bookmark)"
    $null = Wait-Until 'the other episode still saved at 0:48' { Playlist-Row $other }
    Invoke-Button $options
    Start-HistoryReader
    # Only the lookup can retry. Repeating the invocation could hide a lost edit.
    $forget = Wait-Until 'Forget progress on the active episode' {
        $button = Named 'Olvidar el progreso' -Actionable
        if ($button -and $button.Current.IsEnabled) {
            $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
        }
    }
    $forget.Invoke()
    $null = Wait-Until 'the exact staged history committed after releasing the reader' {
        Test-Path -LiteralPath (Join-Path $Work 'history-reader.checked')
    }
    $null = Wait-Until 'only the currently selected episode lost its bookmark and history actions' {
        $row = Playlist-Row $case.bookmark
        $row -and $row.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
            [Windows.Automation.ToggleState]::On -and (Playlist-Row $other) -and -not (Named $options)
    }
    Save-BookmarkWindow 'history-forgotten'
    Invoke-Button 'Lista'

    # Keep the same decoder alive so its next settings save must also handle
    # the paused sample it still holds for the forgotten episode.
    Invoke-Button 'Activar sonido (M)'
    $null = Wait-Until 'the unmuted decoder saved without restoring the forgotten position' {
        (Test-Path -LiteralPath (Join-Path $Work 'history-mute.checked')) -and
            (Named 'Silenciar (M)') -and (Named 'Reproducir (Espacio)') -and
            [Math]::Abs((Read-Clock) - $paused) -le 1 -and (Decoded-Colour 'green')
    }
    Invoke-Button 'Volver a transferencias (Esc)'
}

function Save-CheckedBookmarkEditor([string]$checkbox) {
    $origin = [SmokeWindow+Point]::new()
    [void][SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin)
    $buttons = Get-BookmarkFooter
    $button = $buttons['Guardar y continuar']
    $frame = Wait-Until 'the enabled bookmark action is painted after the checkbox change' {
        $image = Get-WindowBitmap
        $painted = $false
        try {
            $face = $image.GetPixel([int]($button.Left-$origin.X+8),[int](($button.Top+$button.Bottom)/2-$origin.Y))
            $painted = $face.R -gt $face.G+45 -and $face.R -gt $face.B+60
            if ($painted) { return $image }
        } finally { if (-not $painted) { $image.Dispose() } }
    }
    try {
        $baselines = foreach ($bounds in $buttons.Values) {
            $area = [Drawing.Rectangle]::FromLTRB([int]($bounds.Left-$origin.X+6),[int]($bounds.Top-$origin.Y+5),
                [int]($bounds.Right-$origin.X-6),[int]($bounds.Bottom-$origin.Y-5))
            $face = $frame.GetPixel($area.Left,[int](($area.Top+$area.Bottom)/2))
            Get-TextBaseline $frame $area $face
        }
        $range = $baselines | Measure-Object -Minimum -Maximum
        if ($range.Maximum - $range.Minimum -gt 1) { throw "The bookmark action captions are not on one baseline: $baselines" }
        if (-not $Capture) { return }
        $frame.Save((Join-Path $Work 'checked.png'),[Drawing.Imaging.ImageFormat]::Png)
        if ($case.action -eq 'attached') {
            Save-ControlRegion @('Elegir archivos','Cerrar diálogo',$case.target,"Posición guardada · 0:$($case.at)",
                $checkbox,'Buscar en los archivos','Cancelar','Guardar','Guardar y continuar') 'editor.png' $frame 16
        }
    } finally { $frame.Dispose() }
}

# Measure the printed frame inside the native controls. A disabled slider
# can have the correct name and still paint a full rail and a thumb at EOF.
function Assert-BookmarkTimeline([Drawing.Bitmap]$image, $rail, $clock, [int]$second, [int]$duration) {
    if ($rail.Width -lt $image.Width * .8 -or $rail.Height -lt 8 -or $clock.Top -lt $rail.Bottom - 1) {
        throw 'The timeline or clock is clipped or misplaced'
    }
    $y = [int][Math]::Floor($rail.Top + $rail.Height / 2)
    $offset = [int][Math]::Max(3, [Math]::Round($rail.Height * .24))
    $inset = [int][Math]::Ceiling($rail.Height * .1)
    $left = [int]$rail.Left + $inset
    $right = [int]$rail.Right - $inset
    $fill = $gaps = $thumb = $bright = 0
    for ($x = $left; $x -lt $right; $x++) {
        $mid = $image.GetPixel($x, $y)
        # The two test scenes are dark or blue. Compare red to the same
        # column above the rail so the video's letterbox edges don't count.
        $base = $image.GetPixel($x, $y - 3 * $offset).R
        if ($mid.R -gt $mid.G + 28 -and $mid.R -gt $mid.B + 28) { $fill++ }
        if ($mid.R -lt $base + 12) { $gaps++ }
        if ($mid.R -gt $base + 110 -or [Math]::Abs($mid.R - $mid.B) -gt 20) { $bright++ }
        if ($image.GetPixel($x, $y - $offset).R -gt $base + 16 -and
                $image.GetPixel($x, $y + $offset).R -gt $base + 16) {
            if (-not $thumb) { $start = $x }
            $end = $x
            $thumb++
        }
    }
    if ($gaps) { throw "The track has $gaps missing pixels across its centre" }
    if (-not $duration) {
        if ($fill -or $thumb) {
            throw "Unknown duration at $second s painted $fill pixels of progress and $thumb pixels of playhead"
        }
        if ($bright) { throw 'The unknown-duration track must be dim and neutral' }
    } else {
        if ($thumb -lt .3 * $rail.Height -or $thumb -gt 1.3 * $rail.Height) {
            throw "The playing scene has no single visible playhead ($thumb px)"
        }
        # The handle centre travels between the rounded rail ends. The clock
        # shows elapsed whole seconds, while the slider keeps milliseconds.
        $radius = $rail.Height / 2.5
        $centre = ($start + $end + 1) / 2
        $painted = $duration * ($centre - $rail.Left - $radius) / ($rail.Width - 2 * $radius)
        if ($painted -lt $second - .15 -or $painted -gt $second + 1.15 -or
                [Math]::Abs($left + $fill - $centre) -gt $radius) {
            throw "The $second/$duration s clock disagrees with the painted position ($painted s, $fill px of fill)"
        }
    }
    # The unknown-length clock has one time. The running clock includes
    # the duration. Measure the visible ink separately from the UIA caption.
    $first = $top = [int]::MaxValue
    $last = $bottom = -1
    for ($x = [int]$clock.Left + 1; $x -lt $clock.Right - 1; $x++) {
        for ($y = [int]$clock.Top + 1; $y -lt $clock.Bottom - 1; $y++) {
            $pixel = $image.GetPixel($x, $y)
            if ($pixel.R -lt 70 -or $pixel.G -lt 70) { continue }
            $first = [Math]::Min($first, $x)
            $last = [Math]::Max($last, $x)
            $top = [Math]::Min($top, $y)
            $bottom = [Math]::Max($bottom, $y)
        }
    }
    if ($last -lt 0) { throw 'The playback clock has no visible text' }
    $width = $last - $first + 1
    $height = $bottom - $top + 1
    if ($height -lt 6 -or $width -lt .55 * $clock.Width -or
            ($duration -and $width -lt 5 * $height) -or (-not $duration -and $width -gt 4 * $height)) {
        throw "The playback clock is missing, cropped or has the wrong duration display ($width x $height px)"
    }
}

function Save-BookmarkPlayer([switch]$Waiting) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin)) { throw 'Missing player origin' }
    $slider = Wait-Until 'the native timeline control' { Named 'Posición de reproducción' }
    $rail = $slider.Current.BoundingRectangle
    $rail.Offset(-$origin.X, -$origin.Y)
    $duration = 0
    if ($Waiting) {
        $caption = (Named 'Descarga en pausa').Current.BoundingRectangle
    } else {
        $range = $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current
        $duration = $case.duration
        if ([Math]::Abs($range.Maximum - 1000 * $duration) -gt 125) { throw 'Unexpected duration of the winter episode' }
    }
    $sample = Wait-Until 'a painted bookmark and a stable playback second around the capture' {
        $reading = Read-Clock -WithBounds
        $second = $reading.Second
        if (-not $reading -or $second -lt $case.at -or ($Waiting -and $second -ne $case.at)) { return $false }
        $clock = $reading.Bounds
        $clock.Offset(-$origin.X, -$origin.Y)
        $image = Get-WindowBitmap
        $keep = $false
        try {
            if ((Read-Clock) -ne $second) { return $false }
            if ($Waiting) {
                for ($y = [int]$caption.Top-$origin.Y; -not $keep -and $y -lt $caption.Bottom-$origin.Y; $y++) {
                    for ($x = [int]$caption.Left-$origin.X; $x -lt $caption.Right-$origin.X; $x++) {
                        if ($image.GetPixel($x,$y).GetBrightness() -ge 0.64) { $keep = $true; break }
                    }
                }
            } else {
                $pixel = $image.GetPixel([int]($image.Width * .38), [int]($image.Height * .49))
                $keep = $pixel.B -gt 125 -and $pixel.R -lt 100 -and $pixel.G -lt 110
            }
            if ($keep) { [pscustomobject]@{ Image = $image; Clock = $clock; Second = $second } }
        } finally { if (-not $keep) { $image.Dispose() } }
    }
    try {
        if ($Capture) { $sample.Image.Save((Join-Path $Work 'player.png'),[Drawing.Imaging.ImageFormat]::Png) }
        Assert-BookmarkTimeline $sample.Image $rail $sample.Clock $sample.Second $duration
    } finally { $sample.Image.Dispose() }
}

function Bookmark-Step([string]$message) {
    $message | Set-Content -LiteralPath (Join-Path $Work 'bookmark-step.txt') -Encoding UTF8
}

function Check-BookmarkAction([bool]$enabled) {
    $null = Wait-Until "Save and continue is visible and enabled=$enabled" {
        $button = Named 'Guardar y continuar' -Actionable
        $button -and -not $button.Current.IsOffscreen -and $button.Current.IsEnabled -eq $enabled
    }
    $time = "0:$($case.at)"
    $description = (Get-UiDescription $windowHandle 'Guardar y continuar').Replace('\','/')
    if (-not $description.Contains($case.target) -or -not $description.Contains($time)) {
        throw "The bookmark action does not identify the episode and its time: $description"
    }
    $path = (Named $case.target).Current.BoundingRectangle
    $position = (Named "Posición guardada · $time").Current.BoundingRectangle
    if (-not $path -or -not $position -or $path.IsEmpty -or $position.IsEmpty -or
            $path.Right -gt $position.Left+1 -or [Math]::Abs($path.Top-$position.Top) -gt 1) {
        throw "The bookmark path and its saved time do not fit on the same line: $path / $position"
    }
}

function Get-BookmarkFooter {
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    [void][SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)
    [void][SmokeWindow]::GetClientRect($windowHandle, [ref]$client)
    $height = (Named 'Buscar en los archivos').Current.BoundingRectangle.Height
    $seen = [ordered]@{}
    foreach ($name in 'Cancelar','Guardar','Guardar y continuar') {
        $row = (Named $name -Actionable).Current.BoundingRectangle
        if ($row.IsEmpty -or [Math]::Abs($row.Height-$height) -gt 1 -or $row.Left -lt $origin.X -or
                $row.Right -gt $origin.X+$client.Right -or $row.Bottom -gt $origin.Y+$client.Bottom) {
            throw "The '$name' footer control does not fit its window: $row"
        }
        foreach ($other in $seen.Values) {
            if ($other.IntersectsWith($row) -or [Math]::Abs($other.Top-$row.Top) -gt 1) {
                throw "The '$name' footer control overlaps or is out of line: $row / $other"
            }
        }
        $seen[$name] = $row
    }
    return $seen
}

function Recover-OpenEpisode {
    $waiting = $case.action -eq 'open-waiting'
    $resume = "Continuar $($case.target), $($case.title), desde 0:$($case.at)"
    $review = "Elegir archivos para $($case.target) en $($case.title)"
    $checkbox = "Seleccionar $($case.target)"
    $playerTitle = [IO.Path]::GetFileName($case.target) + ' · RustTorrent'
    $excluded = 'Incluye este archivo en la descarga para reproducirlo.'
    Bookmark-Step 'opening the included winter episode at its saved time'
    Invoke-Button 'Continuar viendo' 30
    Invoke-Button $resume 30
    Invoke-Button 'Reproducir en una ventana separada'
    $player = Wait-Until 'the original detached player' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $playerTitle)
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    $script:windowHandle = $player
    if ($waiting) {
        $null = Wait-Until 'the reader waiting for the missing opening pieces' {
            (Named 'Descarga en pausa') -and (Named 'Reanudar descarga' -Actionable).Current.IsEnabled -and
                (Read-Clock) -eq $case.at
        } 30
    } else {
        $null = Wait-Until 'the winter episode playing at the saved scene before exclusion' {
            $time = Read-Clock
            $time -ge $case.at -and $time -lt ($case.at + 4) -and (Decoded-Colour 'blue')
        } 30
        Invoke-Button 'Pausar (Espacio)'
        $null = Wait-Until 'the video paused on the bookmark' { Named 'Reproducir (Espacio)' }
    }
    $originalTime = Read-Clock
    Save-BookmarkWindow 'original'
    Bookmark-Step 'excluding the active incomplete episode from the manager'
    $script:windowHandle = $manager
    Invoke-Button $case.title
    Invoke-Button 'Archivos'
    Invoke-Button 'Elegir archivos…'
    Invoke-Button 'Expandir Temporadas'
    Invoke-Button 'Expandir Temporadas/Invierno'
    $null = Wait-Until 'only the two videos are included initially' {
        $winter = Named $checkbox
        $winter -and (Named '2 de 3 archivos seleccionados') -and
            $winter.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
                [Windows.Automation.ToggleState]::On
    }
    Invoke-Button $checkbox
    $null = Wait-Until 'only the summer episode remains selected' { Named '1 de 3 archivos seleccionados' }
    Invoke-Button 'Guardar'
    $script:windowHandle = $player
    $null = Wait-Until 'the old reader is revoked on the detached video' {
        [SmokeWindow]::FindTitle($app.Id, $playerTitle) -eq $player -and (Named $excluded)
    } 30
    Save-BookmarkWindow 'excluded'
    $session = Get-Content -LiteralPath (Join-Path $Work 'profile/session/session.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $transfer = $session.torrents.'0'
    if (-not $transfer.is_paused -or ($transfer.only_files -join ',') -cne '0') {
        throw 'Omission did not preserve the paused transfer and the summer episode alone'
    }
    if (-not $waiting) {
        # A few frames may have played while the window detached. Require the
        # actual saved second, including any progress recorded on pause.
        $marks = Get-Content -LiteralPath (Join-Path $Work 'profile/reproductor.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        $position = @($marks.files | Where-Object { $_[0] -like '*/2' })
        if ($position.Count -ne 1) { throw 'Missing or duplicate bookmark for the omitted winter episode' }
        $saved = [int][Math]::Floor($position[0][1] / 1000)
        if ($saved -lt $case.at -or $saved -gt $originalTime + 1) { throw 'Playback lost its original bookmark on exclusion' }
        $case.at = $saved
    }
    Bookmark-Step 'recovering the same episode through Continue watching'
    $script:windowHandle = $manager
    Invoke-Button 'Continuar viendo'
    Invoke-Button $review
    Check-BookmarkAction $false
    $null = Wait-Until 'the omitted winter episode in the picker' {
        $winter = Named $checkbox
        $winter -and (Named '1 de 3 archivos seleccionados') -and
            $winter.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
                [Windows.Automation.ToggleState]::Off
    }
    Save-BookmarkWindow 'focused'
    Invoke-Button $checkbox
    Check-BookmarkAction $true
    Invoke-Button 'Guardar y continuar'
    Bookmark-Step 'checking the replacement reader in the original detached window'
    $script:windowHandle = $player
    $started = Wait-Until 'the original player reading the re-included episode at its bookmark' {
        if ([SmokeWindow]::FindTitle($app.Id, $playerTitle) -ne $player) {
            throw 'Save and continue replaced or closed the original player window'
        }
        $names = @((Controls) | ForEach-Object { $_.Current.Name })
        if ($names -contains 'No se pudo leer este archivo de audio o vídeo.' -or $names -contains 'Reintentar') {
            throw 'The same player reported a read error after re-including the incomplete episode'
        }
        if ($names -contains 'Desde el principio') { throw 'Save and continue showed a second start prompt' }
        if ($names -contains $excluded) { return $false }
        $time = Read-Clock
        if ($waiting) {
            return ($names -contains 'Descarga en pausa') -and (Named 'Reanudar descarga' -Actionable).Current.IsEnabled -and
                $time -eq $originalTime
        }
        if ($time -ge $case.at -and $time -lt ($case.at + 4) -and
                $names -contains 'Pausar (Espacio)' -and (Decoded-Colour 'blue')) { $time }
    } 30
    Save-BookmarkPlayer -Waiting:$waiting
    if (-not $waiting) {
        # The revoked decoder can leave a blue still and a Pause button on
        # screen. Verify that playback actually advances in this same window.
        $null = Wait-Until 'the recovered winter episode progresses beyond the saved frame' {
            if (Named 'Reintentar') { throw 'The new reader failed before advancing' }
            [SmokeWindow]::FindTitle($app.Id, $playerTitle) -eq $player -and
                (Read-Clock) -gt $started -and (Decoded-Colour 'blue')
        } 8
    }
    $script:windowHandle = $manager
    $null = Wait-Until 'the picker closed and the manager stayed visible' {
        -not (Named 'Guardar y continuar') -and (Named 'Continuar viendo' -Actionable).Current.IsEnabled
    }
    $script:windowHandle = $player
    Invoke-Button 'Volver a transferencias (Esc)'
    $script:windowHandle = $manager
}

function Recover-SkippedEpisode {
    $review = "Elegir archivos para $($case.target) en $($case.title)"
    $resume = "Continuar $($case.target), $($case.title), desde 0:$($case.at)"
    $other = "Continuar $($case.other), $($case.title), desde 0:37"
    $checkbox = "Seleccionar $($case.target)"
    $note = 'Seleccionar Temporadas/Invierno/Notas.txt'
    $direct = $case.action -in @('attached','detached','waiting')
    $save = if ($direct) { 'Guardar y continuar' } else { 'Guardar' }
    Bookmark-Step 'selecting the unrelated transfer in the manager'
    Invoke-Button 'Diario de costa' 30
    Invoke-Button 'Archivos'
    $null = Wait-Until 'another transfer is selected in the file inspector' { Named 'Mareas.txt' }
    if ($direct) {
        Invoke-Button 'Elegir archivos…'
        $null = Wait-Until 'the normal picker opens without a bookmark action' {
            (Named 'Guardar' -Actionable) -and -not (Named 'Guardar y continuar' -Actionable)
        }
        Invoke-Button 'Cancelar'
    }
    foreach ($decision in 'Cancelar', $save) {
        $existing = [IntPtr]::Zero
        $expectedCount = '1 de 3 archivos seleccionados'
        $editorTitle = "Elegir archivos · $($case.title) · RustTorrent"
        if ($case.action -eq 'detached' -and $decision -ne 'Cancelar') {
            Bookmark-Step 'opening a normal detached file editor and changing an unrelated file before visiting history'
            Invoke-Button $case.title
            Invoke-Button 'Archivos'
            Invoke-Button 'Elegir archivos…'
            Invoke-Button 'Separar diálogo en una ventana'
            $existing = Wait-Until 'a normal detached editor for the bookmarked transfer' {
                $h = [SmokeWindow]::FindTitle($app.Id,$editorTitle)
                if ($h -ne [IntPtr]::Zero) { $h }
            }
            $script:windowHandle = $existing
            [void][SmokeWindow]::MoveWindow($existing,40,40,490,445,$true)
            Enter-SearchText 'Buscar en los archivos' 'notas'
            Invoke-Button $note
            $expectedCount = '2 de 3 archivos seleccionados'
            $null = Wait-Until 'the normal detached draft includes the note without a playback action' {
                (Named $expectedCount) -and -not (Named 'Guardar y continuar' -Actionable)
            }
            $script:windowHandle = $manager
            Invoke-Button 'Diario de costa'
            $null = Wait-Until 'the manager is browsing another transfer' { Named 'Mareas.txt' }
        }
        Bookmark-Step "opening the editor from the winter bookmark before '$decision'"
        Invoke-Button 'Continuar viendo' 30
        $null = Wait-Until 'the skipped episode offers its editor and the other season remains playable' {
            (Named $review).Current.IsEnabled -and (Named $other).Current.IsEnabled -and -not (Named $resume)
        }
        $description = Get-UiDescription $windowHandle $review
        if (-not $description.Contains("0:$($case.at)") -or -not $description.Contains('Incluye este archivo')) {
            throw "Skipped bookmark is missing its time or explanation for screen readers: $description"
        }
        Invoke-Button $review
        if ($existing -ne [IntPtr]::Zero) {
            $script:windowHandle = $existing
            $null = Wait-Until 'the same detached draft is reused and keeps the unrelated note checked' {
                [SmokeWindow]::FindTitle($app.Id,$editorTitle) -eq $existing -and (Named 'Guardar y continuar' -Actionable) -and
                    (Named $note).GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
                        [Windows.Automation.ToggleState]::On
            }
        }
        $null = Wait-Until 'the exact skipped episode has keyboard focus and retains its saved priority' {
            $node = Named $checkbox
            $node -and $node.Current.HasKeyboardFocus -and
                $node.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
                    [Windows.Automation.ToggleState]::Off -and
                (Named "Prioridad alta · $($case.target)") -and (Named $expectedCount)
        }
        $null = Wait-Until 'the unchecked bookmarked row is visibly highlighted beside the other file' {
            Bookmark-RowPainted $checkbox $note
        }
        if ($Capture -and $decision -eq 'Cancelar') {
            if ($direct) { Save-BookmarkWindow 'focused' }
            else { Save-ControlRegion @('Elegir archivos', $checkbox, 'Guardar') 'focused.png' }
        }
        if ($direct) { Check-BookmarkAction $false }
        if ($existing -ne [IntPtr]::Zero) {
            Invoke-Button $note
            $null = Wait-Until 'only the original summer episode remains selected' { Named '1 de 3 archivos seleccionados' }
        } elseif ($decision -ne 'Cancelar' -and $case.action -ne 'attached') {
            Bookmark-Step 'reopening the existing detached draft from the manager'
            Invoke-Button 'Separar diálogo en una ventana'
            $detached = Wait-Until 'the editor in its own window' {
                $handle = [SmokeWindow]::FindTitle($app.Id, "Elegir archivos · $($case.title) · RustTorrent")
                if ($handle -ne [IntPtr]::Zero) { $handle }
            }
            $script:windowHandle = $detached
            if ($direct) { [void][SmokeWindow]::MoveWindow($detached, 40, 40, 490, 445, $true) }
            Invoke-Button $note
            $null = Wait-Until 'a separate draft selection' { Named '2 de 3 archivos seleccionados' }
            if ($direct) { Check-BookmarkAction $false }
            $script:windowHandle = $manager
            Invoke-Button 'Continuar viendo'
            Invoke-Button $review
            $script:windowHandle = $detached
            $null = Wait-Until 'the same detached draft focuses the bookmark and keeps the other change' {
                (Named $checkbox).Current.HasKeyboardFocus -and (Named '2 de 3 archivos seleccionados') -and
                    (Named $note).GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
                        [Windows.Automation.ToggleState]::On
            }
            $null = Wait-Until 'the existing detached editor paints focus on the bookmarked file' {
                Bookmark-RowPainted $checkbox $note
            }
            Invoke-Button $note
        }
        if ($direct) { $initialFooter = Get-BookmarkFooter }
        Bookmark-Step "checking the target episode before '$decision'"
        Invoke-Button $checkbox
        $null = Wait-Until 'the explicit checkbox edit can be saved' {
            (Named '2 de 3 archivos seleccionados') -and (Named 'Guardar').Current.IsEnabled
        }
        if ($direct) {
            Check-BookmarkAction $true
            $currentFooter = Get-BookmarkFooter
            foreach ($name in $initialFooter.Keys) {
                if ($initialFooter[$name] -ne $currentFooter[$name]) { throw "Checking the episode moved the '$name' action" }
            }
            if ($decision -ne 'Cancelar') {
                Invoke-Button $checkbox
                Check-BookmarkAction $false
                Invoke-Button $checkbox
                Check-BookmarkAction $true
                Save-CheckedBookmarkEditor $checkbox
            }
        }
        Invoke-Button $decision
        Bookmark-Step "waiting for the result of '$decision'"
        $script:windowHandle = $manager
        if ($decision -eq 'Guardar y continuar') { break }
        $null = Wait-Until 'the file inspector still shows the unrelated transfer after closing the editor' {
            -not (Named 'Buscar en los archivos') -and (Named 'Continuar viendo').Current.IsEnabled -and (Named 'Mareas.txt')
        }
    }
    if (-not $direct) {
        Invoke-Button 'Continuar viendo'
        $null = Wait-Until 'the chosen episode can resume at its original time' {
            (Named $resume).Current.IsEnabled -and (Named $other).Current.IsEnabled -and -not (Named $review)
        }
        Invoke-Button $resume
    }
    if ($case.action -eq 'waiting') {
        Bookmark-Step 'waiting for the explicit resume-download command while opening the missing episode'
        $null = Wait-Until 'the chosen episode waits for the explicit resume download command' {
            (Named 'Reanudar descarga' -Actionable).Current.IsEnabled -and -not (Named 'Desde el principio')
        } 30
        Save-BookmarkPlayer -Waiting
    } else {
        Bookmark-Step 'reading the playback clock and decoding the selected blue scene'
        $picture = if ($direct) { 'player.png' }
        $null = Wait-Until 'native winter video decoded at its bookmark, without a second prompt' {
            $time = Read-Clock
            $time -ge $case.at -and $time -lt ($case.at + 4) -and -not (Named 'Desde el principio') -and (Decoded-Colour 'blue' $picture)
        } 30
    }
    Bookmark-Step 'returning from the player to the library'
    Invoke-Button 'Volver a transferencias (Esc)'
}

function Painted-Mark($image, $bounds, $origin) {
    # Each root-level filename has its mark on the second line. The accessible
    # row already excludes its separate actions button.
    $right = [int]($bounds.Right - $origin.X - 2)
    $bottom = [int]($bounds.Bottom - $origin.Y - 3)
    for ($y = $bottom - 20; $y -lt $bottom; $y++) {
        for ($x = $right - 90; $x -lt $right; $x++) {
            if ($image.GetPixel($x,$y).GetBrightness() -gt .54) { return $true }
        }
    }
    return $false
}

function Save-EpisodeCapture([switch]$Next) {
    if (-not $Capture) { return }
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Window closed' }
    if ($Next) {
        $card = (Named "Reproducir a continuación · $($case.bookmark)").Current.BoundingRectangle
        $filename = 'next.png'
    } else {
        $seen = (Playlist-Row "$($case.finished) · Reproducción finalizada").Current.BoundingRectangle
        $bookmark = (Playlist-Row "$($case.bookmark) · Continuar desde 0:37").Current.BoundingRectangle
        $current = (Playlist-Row $case.current).Current.BoundingRectangle
        $filename = 'episodes.png'
    }
    $image = Wait-Until 'native frame shows the same state as UI Automation' {
        $frame = Get-WindowBitmap
        $ready = $false
        try {
            if ($Next) {
                # The left part of the dark card covers the bright red video.
                $colour = $frame.GetPixel([int]($card.Left - $origin.X + 8), [int]($card.Top - $origin.Y + 7))
                $outside = $frame.GetPixel([int]($card.Left - $origin.X - 5), [int]($card.Top - $origin.Y + 7))
                $ready = $colour.R -lt 65 -and $colour.G -lt 65 -and $colour.B -lt 65 -and
                    $outside.R -gt 140 -and $outside.G -lt 100 -and $outside.B -lt 110
            } else {
                $colour = $frame.GetPixel([int]($current.Left - $origin.X + 7), [int]($current.Top - $origin.Y + 7))
                $ready = [Math]::Abs(73 - $colour.R) -le 7 -and [Math]::Abs(48 - $colour.G) -le 7 -and
                    (Painted-Mark $frame $seen $origin) -and (Painted-Mark $frame $bookmark $origin)
            }
            if ($ready) { return $frame }
        } finally { if (-not $ready) { $frame.Dispose() } }
    }
    try { $image.Save((Join-Path $Work $filename), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'private library window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    if ($HoldReader -or $HoldFinalReader) {
        Test-HistoryReader
    } elseif ($SearchHistory) {
        . (Join-Path $PSScriptRoot 'smoke_windows_history_search.ps1')
        Test-HistorySearch
    } elseif ($EpisodeStart) {
        Invoke-Button $case.title 30
        Invoke-Button 'Archivos'
        $null = Wait-Until 'both complete episodes verified in the paused torrent' {
            (Get-UiDescription $windowHandle $case.current) -match '100\s*% descargado' -and
                (Get-UiDescription $windowHandle $case.bookmark) -match '100\s*% descargado'
        } 30
        Play-FileRow $case.bookmark
        $null = Wait-Until 'automatic resume decodes the bookmarked green episode' {
            (Read-Clock) -ge 37 -and (Decoded-Colour 'green')
        } 30
        Invoke-Button 'Lista'
        Invoke-Button "Opciones de $($case.current)"
        $null = Wait-Until 'both explicit start positions for the chart' {
            (Named 'Desde el principio') -and (Named 'Continuar desde 0:48') -and (Named 'Olvidar el progreso')
        } 8
        if ($Capture) {
            Save-ControlRegion @('Lista de reproducción', "$($case.unstarted) · Continuar desde 0:22", "$($case.current) · Continuar desde 0:48",
                "Opciones de $($case.current)", 'Continuar desde 0:48', 'Desde el principio', 'Olvidar el progreso') 'episode-start.png'
        }
        (Named 'Desde el principio').SetFocus()
        $null = Wait-Until 'keyboard focus on restart for this episode' { (Named 'Desde el principio').Current.HasKeyboardFocus }
        $bits = 1 -bor ([SmokeWindow]::MapVirtualKey(13, 0) -shl 16)
        foreach ($event in @(0x100, 0x101)) {
            if ($event -eq 0x101) { $bits = $bits -bor 0xc0000000 }
            if (-not [SmokeWindow]::PostMessage($windowHandle, $event, [IntPtr]13, [IntPtr]$bits)) {
                throw 'Could not activate the focused restart action with Enter'
            }
        }
        $null = Wait-Until 'chart decodes the red opening instead of jumping to its saved blue scene' {
            $clock = Read-Clock
            $clock -ge 1 -and $clock -lt 10 -and (Decoded-Colour 'red')
        } 25
        Invoke-Button "Opciones de $($case.unstarted)"
        Invoke-Button 'Desde el principio'
        $null = Wait-Until 'the missing episode waits on the paused torrent without a prompt' {
            (Named 'Reanudar descarga') -and -not (Named 'Desde el principio')
        } 25
        Invoke-Control 'normal activation of the earlier green episode' {
            foreach ($node in (Controls)) {
                if ($node.Current.Name.StartsWith("$($case.bookmark) · Continuar desde ") -and $node.Current.IsKeyboardFocusable) {
                    return $node
                }
            }
        }
        $null = Wait-Until 'ordinary episode selection still uses the global saved position' {
            (Read-Clock) -ge 37 -and (Decoded-Colour 'green')
        } 25
        Invoke-Button 'Volver a transferencias (Esc)'
    } elseif ($RecoverSkipped) {
        if ($case.action -in @('open-waiting', 'open-scene')) { Recover-OpenEpisode }
        else { Recover-SkippedEpisode }
    } elseif ($Skipped) {
        $missing = "Elegir archivos para $($case.unstarted) en $($case.title)"
        $present = "Continuar $($case.bookmark), $($case.title), desde 0:37"
        $included = "Continuar $($case.current), $($case.title), desde 0:30"
        $forget = "Olvidar la posición de $($case.unstarted)"
        Invoke-Button 'Continuar viendo' 30
        $null = Wait-Until 'skipped incomplete bookmark offers its editor and complete bookmark can play' {
            $row = Named $missing
            $row -and $row.Current.IsEnabled -and (Named $forget).Current.IsEnabled -and
                (Named $present).Current.IsEnabled -and (Named $included).Current.IsEnabled
        }
        if (Named 'Buscar por archivo, carpeta o torrent') { throw 'Three bookmarks should open as a direct list' }
        if ($Capture) {
            Save-ControlRegion @('Continuar viendo', $missing, $present, $included, $forget,
                "Olvidar la posición de $($case.bookmark)", "Olvidar la posición de $($case.current)") 'skipped.png'
        }
        Invoke-Button $forget
        $null = Wait-Until 'the library closes the bookmark menu' { -not (Named $present) }
        Invoke-Button 'Continuar viendo'
        $null = Wait-Until 'only the forgotten entry disappeared' {
            (Named $included) -and (Named $present) -and -not (Named $missing)
        }
        Invoke-Button $present
        $null = Wait-Until 'the complete skipped episode plays at its saved time' {
            (Read-Clock) -ge 37 -and (Decoded-Colour 'green')
        } 30
        Invoke-Button 'Volver a transferencias (Esc)'
    } elseif (-not $Reopen) {
        Play-LibraryFile $case.title $case.finished
        $null = Wait-Until 'decoded red video running before the end' {
            (Named 'Pausar (Espacio)') -and (Read-Clock) -ge 1 -and (Decoded-Colour 'red')
        } 40
        if ($Autoplay) {
            $null = Wait-Until 'autoplay advances to the saved episode and respects the resume preference' {
                (Named 'Reanudar reproducción') -and (Named 'Continuar desde 0:37') -and
                (Named 'Desde el principio') -and (Named $case.bookmark)
            } 35
            Invoke-Button 'Continuar desde 0:37'
            $null = Wait-Until 'autoplayed episode decoded after the resume choice' {
                (Read-Clock) -ge 37 -and (Decoded-Colour 'green')
            } 20
        } else {
            $null = Wait-Until 'natural EOF and the correct following selected episode' {
                (Named 'Volver a reproducir (Espacio)') -and (Named "Reproducir a continuación · $($case.bookmark)")
            } 35
            Save-EpisodeCapture -Next
        }
        Invoke-Button 'Volver a transferencias (Esc)'
    } else {
        Play-LibraryFile $case.title $case.current
        Invoke-Button 'Reproducir en una ventana separada'
        $player = Wait-Until 'detached player for a different episode' {
            $handle = [SmokeWindow]::FindTitle($app.Id, "$($case.current) · RustTorrent")
            if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
        }
        $windowHandle = $player
        $null = Wait-Until 'the current test chart is playing' { (Read-Clock) -ge 1 -and (Decoded-Colour 'red') } 20
        Invoke-Button 'Pausar (Espacio)'
        $null = Wait-Until 'paused current video' { Named 'Reproducir (Espacio)' }
        Invoke-Button 'Lista'
        $resume = "$($case.bookmark) · Continuar desde 0:37"
        $null = Wait-Until 'distinct completed, bookmarked, untouched and current episode rows' {
            $previous = -1
            foreach ($name in "$($case.finished) · Reproducción finalizada", $resume, $case.unstarted, $case.current) {
                $row = Playlist-Row $name
                if (-not $row -or $row.Current.BoundingRectangle.Top -le $previous) { return $false }
                $selected = $row.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
                if (($selected -eq [Windows.Automation.ToggleState]::On) -ne ($name -ceq $case.current)) { return $false }
                $previous = $row.Current.BoundingRectangle.Top
            }
            return $true
        }
        Save-EpisodeCapture
        Invoke-Button "Opciones de $($case.finished)"
        Invoke-Button 'Olvidar el progreso'
        $null = Wait-Until 'only the completed episode lost its marker' {
            (Playlist-Row $case.finished) -and (Playlist-Row $resume) -and (Playlist-Row $case.unstarted) -and
                (Named "Opciones de $($case.finished)") -and (Named 'Reproducir (Espacio)')
        }
        Invoke-Button "Opciones de $($case.finished)"
        $null = Wait-Until 'the forgotten episode can be scheduled and has no history commands' {
            (Named 'Reproducir a continuación') -and -not (Named 'Desde el principio') -and
                -not (Named 'Olvidar el progreso')
        }
        Invoke-Button "Opciones de $($case.finished)"
        $null = Wait-Until 'closing the menu keeps the current episode paused' {
            -not (Named 'Reproducir a continuación') -and (Named 'Reproducir (Espacio)')
        }
        Invoke-Button "Opciones de $($case.bookmark)"
        $null = Wait-Until 'both actions on the bookmarked episode' {
            (Named 'Continuar desde 0:37') -and (Named 'Olvidar el progreso')
        }
        Invoke-Button 'Continuar desde 0:37'
        $null = Wait-Until 'the legacy episode actually decodes in green at its saved time' {
            # The departing playlist menu also offers 'Desde el principio'.
            # The modal has its own heading, checked in the autoplay case above.
            if (Named 'Reanudar reproducción') { throw 'Direct resume unexpectedly opened the ordinary resume prompt' }
            $time = Read-Clock
            [SmokeWindow]::FindTitle($app.Id, "$($case.bookmark) · RustTorrent") -eq $player -and
                $time -ge 37 -and $time -lt 75 -and (Decoded-Colour 'green')
        } 20
        Invoke-Button 'Volver a transferencias (Esc)'
        $windowHandle = $manager
    }
    if ($RecoverSkipped) { Bookmark-Step 'checking the manager is active after playback' }
    $null = Wait-Until 'manager active after leaving playback' { (Named 'Abrir torrent').Current.IsEnabled }
    if ($RecoverSkipped) { Bookmark-Step 'closing the main window and flushing the local session' }
    if (-not [SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Library did not close normally' }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        if ($Capture -and $RecoverSkipped) { try { Save-BookmarkWindow 'failure' } catch {} }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
