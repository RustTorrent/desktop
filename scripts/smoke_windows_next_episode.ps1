param([string]$Application, [string]$Work, [switch]$ExpectPrepared, [switch]$CancelPreparation,
      [switch]$ChooseNext, [switch]$PreviousVersion, [switch]$Manual, [switch]$Capture,
      [switch]$SpeedWindow)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'fixture.json') | ConvertFrom-Json
$result = 1
$app = $null
$windowHandle = [IntPtr]::Zero
function Set-Stage($step) { [IO.File]::WriteAllText((Join-Path $Work 'stage'), $step) }
function Save-PlayerImage($name) {
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work $name), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}
function Save-ChosenEpisode($cancel) {
    Set-Stage 'capture pinned next episode'
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Player window closed' }
    $null = Wait-Until 'the pinned cancel icon is painted in the captured frame' {
        $control = Named $cancel
        if (-not $control) { return }
        $rect = $control.Current.BoundingRectangle
        $x = [int]($rect.Left + $rect.Width / 2 - $origin.X)
        $y = [int]($rect.Top + $rect.Height / 2 - $origin.Y)
        $image = Get-WindowBitmap
        try {
            # UIA exposes the new controls before PrintWindow catches up. This
            # area of the previous search row is empty until the X is drawn.
            $bright = 0
            for ($dx = -5; $dx -le 5; $dx++) {
                for ($dy = -5; $dy -le 5; $dy++) {
                    if ($image.GetPixel($x + $dx, $y + $dy).GetBrightness() -gt .45) { $bright++ }
                }
            }
            if ($bright -lt 6) { return }
            $image.Save((Join-Path $Work 'choice.png'), [Drawing.Imaging.ImageFormat]::Png)
            return $true
        } finally { $image.Dispose() }
    }
}
function Test-PendingPieces($episode) {
    if (-not (Named 'Inicio del siguiente')) { return $false }
    foreach ($node in (Controls)) {
        $value = [string](Label $node)
        if ($value -match '^(\d+) de (\d+) piezas$') {
            $missing = [int]$Matches[2] - [int]$Matches[1]
            $description = $node.Current.HelpText
            if (-not $description) { $description = Get-UiDescription $windowHandle $value }
            if ($description -ceq $episode -and $missing -eq 2) { return $true }
        }
    }
    return $false
}
function Wait-RateState($rate, [bool]$pending, [int]$from, [int]$until) {
    $step = "confirmed $rate at [$from, $until) with preparation=$pending"
    Set-Stage $step
    Wait-Until $step {
        $time = Playback-Time
        if ($time -lt $from) { return }
        if ($time -ge $until) { throw "Missed $step at $time seconds" }
        # Read the decoder's value in Statistics, not an item in the speed menu.
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $index = [array]::IndexOf($labels, 'Velocidad')
        if ($index -lt 0 -or $labels[$index + 1] -cne $rate) { return }
        if ($pending) {
            if (-not (Test-PendingPieces $case.next)) { return }
        } elseif ($labels -ccontains 'Inicio del siguiente') { return }
        return $time
    } 52
}
function Test-SpeedWindow {
    # Keep the peer choked throughout both changes. The same two pieces must
    # become eligible, lose priority and become eligible again as time passes.
    $normalStart = $case.duration - 30
    $slowStart = $case.duration - 15
    $normal = Wait-RateState '1×' $false 5 ($normalStart - 1)
    Invoke-Button '1×'
    Invoke-Button '2×'
    $fast = Wait-RateState '2×' $true $normal ($normalStart - 1)
    # Switch back as soon as preparation is confirmed. The speed menu and
    # accessibility tree can take several seconds on a busy test machine.
    Invoke-Button '2×'
    Invoke-Button '0,5×'
    $slow = Wait-RateState '0,5×' $false $fast ($slowStart - 2)
    # Require motion while outside the half-speed window. A transient reset
    # during a rate change is insufficient evidence that the window shrank.
    $advanced = [Math]::Max(($slow + 1), ($normalStart + 1))
    $null = Wait-RateState '0,5×' $false $advanced ($slowStart - 1)
    $ready = Wait-RateState '0,5×' $true ($slowStart - 1) ($slowStart + 6)
    $report = "Playback seconds: 1x idle $normal, 2x preparing $fast, 0.5x idle $slow, 0.5x preparing $ready."
    [IO.File]::WriteAllText((Join-Path $Work 'speed-window'), $report, [Text.Encoding]::ASCII)
}
function Check-Preparation($episode, [switch]$Offer) {
    Set-Stage "check preparation for $episode"
    Invoke-Button 'Imagen'
    Invoke-Button 'Estadísticas de reproducción'
    if ($SpeedWindow) { Test-SpeedWindow }
    else { $null = Wait-Until "two pending startup pieces for $episode" { Test-PendingPieces $episode } 38 }
    if ($Offer) { [IO.File]::WriteAllText((Join-Path $Work 'offer'), '') }
    if ($Capture -and -not $ChooseNext) { Save-PlayerImage 'preparation.png' }
    if ($SpeedWindow) {
        # Release the peer during the measured window, before closing Statistics.
        $null = Wait-RateState '0,5×' $true ($case.duration - 16) ($case.duration - 1)
        [IO.File]::WriteAllText((Join-Path $Work 'offer'), '')
    }
    Invoke-Button 'Cerrar estadísticas'
}
try {
    Set-Stage 'launch library'
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'isolated library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    Invoke-Button $case.title 30
    Invoke-Button 'Archivos'
    Set-Stage 'wait for loopback peer'
    $null = Wait-Until 'a connected loopback peer advertising all test ranges' {
        Test-Path -LiteralPath (Join-Path $Work 'peer-ready')
    } 40
    Play-FileRow $case.first
    $null = Wait-Until 'first episode advancing in red before offering any peer pieces' {
        (Playback-Time) -ge 5 -and (Frame-Colour) -eq 'red'
    } 30
    if (($ExpectPrepared -and -not $ChooseNext) -or $CancelPreparation) {
        Check-Preparation $case.next
    }
    if ($ChooseNext -or $PreviousVersion) {
        Set-Stage 'choose next episode in playlist'
        Invoke-Button 'Lista'
        $null = Wait-Until 'unplayed third episode visible in the native playlist' {
            foreach ($node in (Controls)) {
                if ([string]$node.Current.Name -ceq $case.choice -and $node.Current.IsKeyboardFocusable) { return $true }
            }
        }
        $options = "Opciones de $($case.choice)"
        $schedule = 'Reproducir a continuación'
        if ($PreviousVersion) {
            if (Named $options) {
                Invoke-Button $options
                $null = Wait-Until 'legacy menu for an unplayed episode' { Named 'Desde el principio' }
                if (Named $schedule) { throw 'Previous version already offers next episode selection' }
                Invoke-Button $options
            } elseif (Named $schedule) { throw 'Previous version already offers next episode selection' }
        } else {
            Invoke-Button $options
            Invoke-Button $schedule
            $cancel = "Cancelar la elección de $($case.choice)"
            $null = Wait-Until 'chosen episode pinned in the native playlist' { Named $cancel }
            if (-not $Manual) {
                Enter-SearchText 'Buscar en los archivos' 'norte'
                $null = Wait-Until 'filter hides the chosen row and preserves its cancel button' {
                    (Named $cancel) -and -not (Named $options) -and (Named $case.first)
                }
                Invoke-Button $cancel
                $null = Wait-Until 'choice cleared without clearing the search' { (Named 'Borrar búsqueda') -and -not (Named $cancel) }
                Invoke-Button 'Borrar búsqueda'
                # Check the original target immediately before retargeting it.
                # Filtering and cancelling can run before the final 30 seconds.
                Invoke-Button 'Lista'
                Check-Preparation $case.next
                Set-Stage 'redirect active preparation to the selected episode'
                Invoke-Button 'Lista'
                Invoke-Button $options
                Invoke-Button $schedule
                $null = Wait-Until 'chosen episode restored in playlist' { Named $cancel }
            }
            if ($Capture) { Save-ChosenEpisode $cancel }
        }
        Invoke-Button 'Lista'
        if ($ChooseNext -and -not $Manual) { Check-Preparation $case.choice -Offer }
        if ($PreviousVersion) { Check-Preparation $case.next -Offer }
    }
    if ($CancelPreparation) {
        Invoke-Button 'Lista'
        Invoke-Button 'Reproducir el siguiente'
        Invoke-Button 'Lista'
    }
    if ($CancelPreparation -or $Manual) {
        Invoke-Button 'Imagen'
        Invoke-Button 'Estadísticas de reproducción'
        $null = Wait-Until 'no preparation when autoplay is off' {
            (Named 'Cerrar estadísticas') -and -not (Named 'Inicio del siguiente')
        }
        Invoke-Button 'Cerrar estadísticas'
    }
    Set-Stage 'wait for two peer deliveries during playback'
    [IO.File]::WriteAllText((Join-Path $Work 'offer'), '')
    $clock = Wait-Until 'both deliveries while the first episode is still playing' {
        if (Test-Path -LiteralPath (Join-Path $Work 'delivered')) {
            $time = Playback-Time
            if ($time -ge 5 -and $time -lt $case.duration -and (Frame-Colour) -eq 'red') { $time }
        }
    } 23
    [IO.File]::WriteAllText((Join-Path $Work 'red-clock'), [string]$clock)
    if ($Manual) {
        Set-Stage 'wait for the native end card'
        $card = "Reproducir a continuación · $($case.choice)"
        $null = Wait-Until 'end card names the chosen episode with autoplay off' { Named $card } 65
        Invoke-Button $card
        $null = Wait-Until 'end card plays the green episode' { (Frame-Colour) -eq 'green' -and (Playback-Time) -ge 1 }
    } elseif ($ExpectPrepared) {
        Set-Stage 'wait for automatic handoff'
        $colour = if ($ChooseNext) { 'green' } else { 'blue' }
        $null = Wait-Until "natural advance to decoded $colour frames" {
            (Frame-Colour) -eq $colour -and (Playback-Time) -ge 1
        } 65
        if ($ChooseNext) {
            Set-Stage 'wait for the following episode'
            $null = Wait-Until 'following episode decodes in natural order after the chosen episode finishes' {
                (Frame-Colour) -eq 'red' -and (Playback-Time) -ge 1 -and (Named $case.following)
            } 38
        }
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'library after closing the player' { (Named 'Abrir torrent').Current.IsEnabled }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'Library did not close normally'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    $report = Join-Path $Work 'error.txt'
    $details | Set-Content -LiteralPath $report -Encoding UTF8
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { (((Controls) | ForEach-Object { Label $_ }) -join ' | ') | Add-Content -LiteralPath $report -Encoding UTF8 } catch {}
    }
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
