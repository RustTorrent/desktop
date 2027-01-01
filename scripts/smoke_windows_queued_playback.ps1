# Run by smoke_windows_queued_playback.py on an isolated Windows desktop.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$Baseline)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$files = Get-Content -LiteralPath (Join-Path $Work 'files.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero
function Phase([string]$name) { [IO.File]::WriteAllText((Join-Path $Work 'phase.txt'), $name) }

function Save-QueueWindow([string]$name, [switch]$AfterMenu) {
    if (-not $Capture) { return }
    $image = if ($AfterMenu) {
        # The accessibility tree can close the Image menu one paint ahead of the
        # native bitmap. Wait until its corner shows the actual red/blue chart.
        Wait-Until 'the picture menu no longer covers the statistics capture' {
            $frame = Get-WindowBitmap
            $pixel = $frame.GetPixel([int](.82*$frame.Width),[int](.22*$frame.Height))
            if ([Math]::Max($pixel.R,$pixel.B) -gt $pixel.G + 70) { return $frame }
            $frame.Dispose()
        }
    } else { Get-WindowBitmap }
    try { $image.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Get-Statistic($labels, [string]$name) {
    $index = [Array]::IndexOf($labels, $name)
    if ($index -ge 0 -and $index + 1 -lt $labels.Length) { $labels[$index + 1] }
}

function Check-SeekStatistics([string]$origin, [switch]$Settled) {
    if ($Baseline) { return }
    Invoke-Button 'Imagen'
    Invoke-Button 'Estadísticas de reproducción'
    $null = Wait-Until 'statistics for the pending or settled seek' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        if ($labels -notcontains 'Cerrar estadísticas' -or $labels -notcontains 'Ventana de vídeo') { return $false }
        if ($Settled) { return $labels -notcontains 'Salto pendiente' -and $labels -notcontains 'Posición anterior' }
        (Get-Statistic $labels 'Salto pendiente') -ceq '0:48' -and (Get-Statistic $labels 'Posición anterior') -ceq $origin
    } 10
    $labels = @((Controls) | ForEach-Object { Label $_ })
    $offset = Get-Statistic $labels 'Lectura pendiente'
    if (-not $Settled -and $offset -and ($offset -notmatch '^(\d+) B$' -or
            [long]$matches[1] -lt $files.missing_start -or [long]$matches[1] -ge $files.missing_end)) {
        throw "The blocked read does not belong to the missing region: $offset"
    }
    $sample = if ($Settled) { 'settled' } else { 'pending' }
    Phase "statistics $sample; seek=$(Get-Statistic $labels 'Salto pendiente'); from=$(Get-Statistic $labels 'Posición anterior'); blocked read=$offset"
    Save-QueueWindow $sample -AfterMenu
    Invoke-Button 'Cerrar estadísticas'
    $null = Wait-Until 'statistics closed' { -not (Named 'Cerrar estadísticas') }
}

function Frame-Marker {
    # Only the synthetic film's moving central stripe is green. The queue overlay
    # and transport can redraw as the cursor goes idle, independently of the film.
    $image = Get-WindowBitmap
    try {
        $sum = $count = 0
        for ($y = [int](.43 * $image.Height); $y -lt .58 * $image.Height; $y += 4) {
            for ($x = [int](.5 * $image.Width); $x -lt .98 * $image.Width; $x += 2) {
                $pixel = $image.GetPixel($x, $y)
                if ($pixel.G -gt 165 -and $pixel.R -lt 110 -and $pixel.B -lt 115) { $sum += $x; $count++ }
            }
        }
        if ($count -lt 3) { throw 'Missing green frame marker' }
        return [int]($sum / $count)
    } finally { $image.Dispose() }
}

$result = 1
try {
    Phase 'verify that the first transfer is downloading'
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'native library' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    $windowHandle = $manager
    $null = Wait-Until 'a piece received and verified by the initial slot owner' {
        Test-Path -LiteralPath (Join-Path $Work 'active-piece')
    } 30

    Phase 'open the queued video from its library row'
    Invoke-Button 'En cola'
    Invoke-Button $files.film
    $toolbar = Wait-Until 'Download now in the manager' { Named 'Descargar ahora' }
    $toolbar.SetFocus()
    $null = Wait-Until 'the focused toolbar button identifies the transfer that would lose its slot' {
        (Get-UiDescription $manager 'Descargar ahora').Contains($files.atlas)
    }
    Invoke-Button 'Archivos'
    Invoke-Button 'Reproducir'
    Invoke-Button 'Reproducir en una ventana separada'
    $windowHandle = Wait-Until 'detached player window' {
        $h = [SmokeWindow]::FindTitle($app.Id, "$($files.film) · RustTorrent")
        if ($h -ne [IntPtr]::Zero -and $h -ne $manager) { $h }
    }
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 48, 40, 780, 500, $true)) { throw 'Could not size the player' }
    $null = Wait-Until 'playable red footage from verified local pieces' {
        (Playback-Time) -ge 1 -and (Frame-Colour) -eq 'red'
    } 25
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'the red frame is paused' { Named 'Reproducir (Espacio)' }
    Start-Sleep -Milliseconds 2300
    if (Named 'Descargar ahora') { throw 'A healthy paused frame displayed a download warning' }

    $place = 'En cola · 2 de 2'
    $effect = "Volverá a la cola «$($files.atlas)»"
    for ($cycle = 1; $cycle -le $files.cycles; $cycle++) {
        Phase "paused seek $cycle of $($files.cycles) to 0:48 while the other transfer holds the slot"
        $before = Playback-Time
        Seek-Timeline 48
        $null = Wait-Until 'queue place and displaced transfer at the missing scene' {
            (Playback-Time) -eq 48 -and (Named 'Reproducir (Espacio)') -and
                (Named $place) -and (Named $effect) -and (Named 'Descargar ahora').Current.IsEnabled
        } 20
        if ((Frame-Colour) -eq 'blue') { throw 'The missing blue frame appeared before its pieces arrived' }
        if ($cycle -eq $files.cycles) { break }
        Phase "return to a verified red frame before queued seek $($cycle + 1)"
        $returnTo = 'Volver a {0}:{1:00}' -f [Math]::Floor($before/60), ($before%60)
        Invoke-Button $returnTo
        $null = Wait-Until 'a healthy paused red frame replaces the queue notice' {
            (Playback-Time) -eq $before -and (Frame-Colour) -eq 'red' -and (Named 'Reproducir (Espacio)') -and
                -not (Named 'Descargar ahora') -and -not (Named 'Esperando piezas del torrent')
        } 15
    }
    Save-QueueWindow 'queued'
    Check-SeekStatistics ('{0}:{1:00}' -f [Math]::Floor($before/60), ($before%60))
    Invoke-Button 'Descargar ahora'
    [IO.File]::WriteAllText((Join-Path $Work 'promoted'), '')

    Phase 'verify the paused blue frame after the peer supplies the missing pieces'
    $null = Wait-Until 'blue frame at the chosen time' {
        (Playback-Time) -eq 48 -and (Named 'Reproducir (Espacio)') -and (Frame-Colour) -eq 'blue' -and
            -not (Named $place) -and -not (Named 'Esperando piezas del torrent')
    } 32
    Start-Sleep -Milliseconds 350
    $marker = Frame-Marker
    Start-Sleep -Milliseconds 2400
    $end = Playback-Time
    $colour = Frame-Colour
    $nextMarker = Frame-Marker
    if ($end -ne 48 -or -not (Named 'Reproducir (Espacio)') -or $colour -ne 'blue' -or
        [Math]::Abs($nextMarker - $marker) -gt 2) {
        throw "The recovered video changed while paused: clock $end, colour $colour, marker $marker -> $nextMarker"
    }
    Check-SeekStatistics -Settled
    Phase 'resume and see the recovered scene advance on screen'
    Invoke-Button 'Reproducir (Espacio)'
    $null = Wait-Until 'the green marker moves when the recovered film plays' {
        $position = Green-FrameMarker
        $null -ne $position -and [Math]::Abs($position - $nextMarker) -gt 4
    } 12
    $null = Wait-Until 'the clock advances through the verified scene after pressing Play' {
        $now = Playback-Time
        $colour = Frame-Colour
        (Named 'Pausar (Espacio)') -and (($now -ge 49 -and $now -le 51 -and $colour -eq 'blue') -or
            ($now -ge 52 -and $now -le 55 -and $colour -eq 'red'))
    } 12
    Invoke-Button 'Pausar (Espacio)'
    Phase 'check the displaced file in the library'
    $windowHandle = $manager
    $null = Wait-Until 'the earlier transfer is now in the queue' {
        (Get-UiDescription $manager $files.atlas) -ceq 'En cola · Puesto 2 de 2'
    }
    Invoke-Button 'En curso'
    $null = Wait-Until 'the film now owns the first slot' {
        # The peer can finish sending all available pieces before the library refreshes its rates.
        (Get-UiDescription $manager $files.film).EndsWith(' · Puesto 1 de 2')
    }
    if (-not [SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'The app did not exit normally after checking the library'
    }
    $result = 0
} catch {
    $message = ($_ | Out-String) + $_.ScriptStackTrace
    if ($windowHandle -ne [IntPtr]::Zero -and $app -and -not $app.HasExited) {
        try { $message += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') }
        catch { }
        try {
            Save-QueueWindow 'failure'
            if (Named 'Superficie de vídeo') {
                $message += [Environment]::NewLine + "Player: clock=$(Playback-Time), colour=$(Frame-Colour), " +
                    "marker=$(Green-FrameMarker), paused=$([bool](Named 'Reproducir (Espacio)'))."
                if (-not (Named 'Cerrar estadísticas')) {
                    Invoke-Button 'Imagen' 3
                    Invoke-Button 'Estadísticas de reproducción' 3
                }
                $null = Wait-Until 'failure diagnostics' { Named 'Cerrar estadísticas' } 5
                $message += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
                Save-QueueWindow 'statistics'
            }
        } catch { $message += [Environment]::NewLine + "Failure diagnostics unavailable: $_" }
    }
    $message | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) {
        [void]$app.CloseMainWindow()
        if (-not $app.WaitForExit(3000)) { $app.Kill(); $app.WaitForExit() }
    }
}
exit $result
