param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_player_storage.ps1')

$app = $null
function Save-AudioWindow([string]$name) {
    $null = Wait-Until "paint the audio $name window" {
        $image = Get-WindowBitmap
        try {
            if ($name -in 'waiting', 'compact') {
                $heading = (Named 'Descarga en pausa').Current.BoundingRectangle
                $seek = (Named 'Salto a 0:48').Current.BoundingRectangle
                $resume = (Named 'Reanudar descarga').Current.BoundingRectangle
                $back = (Named $label).Current.BoundingRectangle
                $timeline = (Named 'Posición de reproducción').Current.BoundingRectangle
                if (-not $heading -or $heading.IsEmpty -or $heading.Bottom -gt $seek.Top -or
                    $seek.Bottom -gt $resume.Top -or $resume.Top -ne $back.Top -or $resume.Right + 4 -gt $back.Left -or
                    $back.Bottom -gt $timeline.Top) { return $false }
                # The accessibility tree can arrive before the overlay fades in.
                # Capture the frame that actually paints the heading at its final position.
                $origin = [SmokeWindow+Point]::new()
                if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return $false }
                $ink = 0
                for ($y = [int]$heading.Top - $origin.Y; $y -lt [int]$heading.Bottom - $origin.Y; $y++) {
                    for ($x = [int]$heading.Left - $origin.X; $x -lt [int]$heading.Right - $origin.X; $x += 2) {
                        $pixel = $image.GetPixel($x, $y)
                        if ($pixel.R -ge 190 -and $pixel.G -ge 190 -and $pixel.B -ge 185) { $ink++ }
                    }
                }
                if ($ink -lt 20) { return $false }
            }
            $image.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
            return $true
        } finally { $image.Dispose() }
    } 8
}

function Confirm-AudioReturn([int]$origin) {
    $steady = [Diagnostics.Stopwatch]::new()
    $null = Wait-Until 'verified paused audio remains unobstructed through read-ahead' {
        $settled = [Math]::Abs((Playback-Time) - $origin) -le 1 -and (Named 'Reproducir (Espacio)') -and
            -not (Named 'Reanudar descarga') -and -not (Named 'Salto a 0:48')
        if (-not $settled) { $steady.Reset(); return $false }
        if (-not $steady.IsRunning) { $steady.Start() }
        # Exceed the presentation stall interval. A speculative read can be
        # pending beyond the confirmed position even while this cursor is valid.
        return $steady.ElapsedMilliseconds -ge 3200
    } 22
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'audio library window' {
        $candidate = [SmokeWindow]::Find($app.Id)
        if ($candidate -ne [IntPtr]::Zero) { $candidate }
    } 30
    $manager = $windowHandle
    $window = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    Invoke-Button 'Todas'
    Invoke-Button 'Archivo de sonido'
    Invoke-Button 'Piezas'
    $verified = [IO.File]::ReadAllText((Join-Path $Work 'verified.txt'))
    $null = Wait-Until 'verified opening and missing middle of the WAV' { Named $verified } 30
    Invoke-Button 'Archivos'
    Invoke-Button 'Reproducir'
    $null = Wait-Until 'audio playback advances using the verified opening' { (Playback-Time) -ge 2 } 30
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'pause the audible position' { Named 'Reproducir (Espacio)' }
    $before = Playback-Time
    if (Named 'Reanudar descarga') { throw 'Unrelated reading ahead covered the healthy paused audio' }
    Seek-Timeline 48
    $back = Wait-Until 'an unavailable audio seek offers both recovery and return in pause' {
        if ((Playback-Time) -eq 48 -and (Named 'Descarga en pausa') -and (Named 'Salto a 0:48') -and
            (Named 'Reanudar descarga').Current.IsEnabled) {
            (Controls) | Where-Object { $_.Current.Name -cmatch '^Volver a \d+:\d\d$' -and $_.Current.IsEnabled } | Select-Object -First 1
        }
    } 18
    $label = $back.Current.Name
    if ($label -cnotmatch '^Volver a (\d+):(\d\d)$') { throw "Invalid return action $label" }
    $origin = 60 * [int]$matches[1] + [int]$matches[2]
    if ([Math]::Abs($origin - $before) -gt 1) { throw "The seek replaced the audible position $before with $origin" }
    Save-AudioWindow 'waiting'
    Invoke-Button $label
    Confirm-AudioReturn $origin
    Save-AudioWindow 'returned'
    Seek-Timeline 48
    $null = Wait-Until 'a fresh seek in pause again offers recovery from the original position' {
        (Playback-Time) -eq 48 -and (Named 'Salto a 0:48') -and
            (Named 'Reanudar descarga').Current.IsEnabled -and (Named $label).Current.IsEnabled
    }
    Invoke-Button 'Reproducir en una ventana separada'
    $windowHandle = Wait-Until 'detached window for the same pending audio' {
        $h = [SmokeWindow]::FindTitle($app.Id, 'Lectura de mareas.wav · RustTorrent')
        if ($h -ne [IntPtr]::Zero -and $h -ne $manager) { $h }
    }
    $window = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    Set-CompactPlayerSize
    $null = Wait-Until 'the compact player keeps the pending target and both actions together' {
        (Named 'Salto a 0:48') -and (Named 'Reanudar descarga').Current.IsEnabled -and (Named $label).Current.IsEnabled
    }
    Save-AudioWindow 'compact'
    Invoke-Button $label
    Confirm-AudioReturn $origin
    Save-AudioWindow 'compact-returned'
    Invoke-Button 'Reproducir (Espacio)'
    $null = Wait-Until 'the verified audio clock advances again' { (Playback-Time) -ge $origin + 2 }
    if (-not [SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'The audio player did not close normally'
    }
} catch {
    $reason = $_.ToString()
    if ($windowHandle) {
        try {
            Save-AudioWindow 'failure'
            $reason += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
            if (Named 'Superficie de vídeo') {
                Open-StorageVideoMenu
                Invoke-Button 'Estadísticas de reproducción' 3
                $null = Wait-Until 'audio failure statistics' { Named 'Cerrar estadísticas' } 3
                $reason += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
            }
        } catch { }
    }
    $reason | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill() }
}
