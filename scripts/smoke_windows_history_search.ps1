# Loaded by the viewing history worker on its private Windows desktop.
function Test-HistorySearch {
    $search = 'Buscar por archivo, carpeta o torrent'
    $target = "Continuar $($case.target), $($case.title), desde 0:$('{0:d2}' -f [int]$case.at)"
    $other = "Continuar $($case.other), $($case.title), desde 0:37"
    $latest = 'Continuar Plano 09.avi, Cuaderno de planos, desde 0:24'
    [void][SmokeWindow]::MoveWindow($windowHandle, 48, 50, 940, 660, $true)
    Invoke-Button 'Continuar viendo' 30
    try { $null = Wait-Until 'search in the long bookmark list' { Named $search } 6 }
    catch {
        if ($Capture) {
            $frame = Get-WindowBitmap -IncludeCaption
            try { $frame.Save((Join-Path $Work 'history-search.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $frame.Dispose() }
        }
        throw
    }

    function Set-HistoryQuery([string]$text) {
        if (Named 'Borrar búsqueda' -Actionable) { Invoke-Button 'Borrar búsqueda' }
        Enter-SearchText $search $text
    }

    function Wait-Pilots {
        $null = Wait-Until 'both pilot bookmarks, without the recent film' {
            (Named $target -Actionable) -and (Named $other -Actionable) -and -not (Named $latest -Actionable)
        }
    }

    if (-not $Reopen) {
        $null = Wait-Until 'newer films fill the visible list before either pilot' {
            (Named $latest -Actionable) -and -not (Named $target -Actionable) -and -not (Named $other -Actionable)
        }
        foreach ($step in @(@(0x28, $latest), @(0x23, $other), @(0x24, $latest), @(0x26, $search))) {
            Send-HistoryKey $step[0]
            $null = Wait-Until "keyboard focus on '$($step[1])' after key $($step[0])" {
                (Named $step[1]).Current.HasKeyboardFocus
            }
        }
        Set-HistoryQuery 'cronicas'
        Wait-Pilots
        Send-HistoryKey 0x1b
        $null = Wait-Until 'Escape closes the filtered history' { -not (Named $search) -and -not (Named $target -Actionable) }
        Invoke-Button 'Continuar viendo'
        $null = Wait-Until 'reopening offers a focused empty search and the newest bookmark again' {
            $field = Named $search
            $field.Current.HasKeyboardFocus -and
                $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq '' -and
                (Named $latest -Actionable)
        }
        Set-HistoryQuery 'nada'
        $null = Wait-Until 'an empty search retains the input and a way back' {
            (Named $search) -and (Named 'Borrar búsqueda' -Actionable) -and
                (Named 'Ningún archivo coincide.') -and
                -not (Named $target -Actionable) -and -not (Named $other -Actionable) -and -not (Named $latest -Actionable)
        }
        Invoke-Button 'Borrar búsqueda'
        $null = Wait-Until 'clearing the query restores the most recent film' { Named $latest -Actionable }
        Set-HistoryQuery 'piloto'
        Wait-Pilots
        Start-Sleep -Milliseconds 300
        if ($Capture) {
            $frame = Get-WindowBitmap -IncludeCaption
            try { $frame.Save((Join-Path $Work 'history-search-window.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $frame.Dispose() }
            Save-ControlRegion @('Continuar viendo', $search, $other, $target,
                "Olvidar la posición de $($case.target)", "Olvidar la posición de $($case.other)") 'history-search.png'
        }
        Compare-HistoryCaptions (Named $target -Actionable) (Named $other -Actionable)
    }

    Set-HistoryQuery 'otono'
    $null = Wait-Until 'unaccented season name selects the autumn pilot and excludes the summer one' {
        (Named $target -Actionable) -and -not (Named $other -Actionable) -and -not (Named $latest -Actionable)
    }
    Send-HistoryKey 0x28
    $null = Wait-Until 'Down from the filter focuses the only matching bookmark' {
        (Named $target -Actionable).Current.HasKeyboardFocus
    }
    Send-HistoryKey 0x0d
    $null = Wait-Until 'the autumn pilot resumes in its blue scene at the saved second' {
        $time = Read-Clock
        $time -ge $case.at -and $time -lt ($case.at + 8) -and (Decoded-Colour 'blue') -and
            (Named 'Pausar (Espacio)') -and -not (Named 'Desde el principio')
    } 30
    $null = Wait-Until 'playback advances before the new position is saved' { (Read-Clock) -ge $case.at + 2 }
    Invoke-Button 'Pausar (Espacio)'
    Invoke-Button 'Volver a transferencias (Esc)'
}

function Send-HistoryKey([int]$key) {
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16)
    if ($key -ge 0x21 -and $key -le 0x28) { $bits = $bits -bor (1 -shl 24) }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)) { throw 'Key down failed' }
    Start-Sleep -Milliseconds 60
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000))) { throw 'Key up failed' }
}

function Compare-HistoryCaptions($first, $second) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'The library window closed' }
    $frame = Get-WindowBitmap
    try {
        $rows = @($first.Current.BoundingRectangle, $second.Current.BoundingRectangle)
        if ($rows[0].IntersectsWith($rows[1])) { throw 'Both pilot bookmarks occupy the same row' }
        # Compare just the painted second lines. These rows share their title,
        # transfer, immediate parent and saved time, so only the season distinguishes them.
        $width = [int][Math]::Min(180, [Math]::Min($rows[0].Width,$rows[1].Width) - 22)
        $height = [int]([Math]::Min($rows[0].Height,$rows[1].Height) / 2 - 4)
        $masks = foreach ($row in $rows) {
            $left = [int]($row.Left - $origin.X)
            $top = [int]($row.Top - $origin.Y + $row.Height / 2)
            $mask = [byte[]]::new($width * $height)
            for ($y = 0; $y -lt $height; $y++) {
                $bg = $frame.GetPixel($left + 3, $top + $y)
                for ($x = 0; $x -lt $width; $x++) {
                    $ink = $frame.GetPixel($left + 5 + $x, $top + $y)
                    if ([Math]::Abs($ink.R - $bg.R) + [Math]::Abs($ink.G - $bg.G) + [Math]::Abs($ink.B - $bg.B) -gt 120) {
                        $mask[$y * $width + $x] = 1
                    }
                }
            }
            ,$mask
        }
        $least = [int]::MaxValue
        foreach ($shift in -1, 0, 1) {
            $different = 0
            for ($y = 1; $y -lt $height - 1; $y++) {
                for ($x = 0; $x -lt $width; $x++) {
                    if ($masks[0][$y * $width + $x] -ne $masks[1][($y + $shift) * $width + $x]) { $different++ }
                }
            }
            $least = [Math]::Min($different, $least)
        }
        if ($least -lt 40) { throw "Both seasons paint the same location in the library ($least differing pixels)" }
    } finally { $frame.Dispose() }
}
