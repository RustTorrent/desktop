param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$case = Get-Content -Raw -Encoding UTF8 (Join-Path $Work 'case.json') | ConvertFrom-Json
$queued = $case.mode -eq 'queued'
$active = $case.mode -eq 'downloading'
$noPrefix = $case.mode -eq 'no-prefix'
$baseline = $case.mode -eq 'baseline'
$closeHeld = $case.mode -eq 'paused-close'
$app = $null
$windowHandle = [IntPtr]::Zero

function Save-BeginningFrame([string]$name) {
    if (-not $case.capture) { return }
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work "beginning-$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Assert-BookmarkUntouched {
    $history = Get-Content -LiteralPath (Join-Path $Work 'profile/reproductor.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $row = @($history.files | Where-Object { $_[0] -ceq $case.key })
    if ($row.Count -ne 1 -or $row[0][1] -ne 48000) { throw 'The unavailable saved scene changed before a replacement was confirmed' }
}

function Press-FocusedBeginning([string]$action) {
    (Named $action -Actionable).SetFocus()
    $null = Wait-Until 'keyboard focus on the restart action' { (Named $action -Actionable).Current.HasKeyboardFocus }
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey(13, 0) -shl 16)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]13, [IntPtr]$bits)) { throw 'Enter key down failed' }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]13, [IntPtr]($bits -bor 0xc0000000L))) { throw 'Enter key up failed' }
}

function Get-PausedMarker {
    # The button follows the user's intent immediately. Wait for VLC to stop
    # delivering frames before using the visible picture as a reference.
    Wait-Until 'a steady picture with a visible marker in pause' {
        if (-not (Named 'Reproducir (Espacio)')) { return }
        $marker = Green-FrameMarker
        if ($null -eq $marker) { return }
        Start-Sleep -Milliseconds 420
        $nextMarker = Green-FrameMarker
        if ($null -ne $nextMarker -and [Math]::Abs($marker - $nextMarker) -le 2) { $nextMarker }
    }
}

function Assert-PlayerActions([string]$alternative) {
    $seek = (Named 'Salto a 0:48').Current.BoundingRectangle
    $download = (Named $downloadAction -Actionable).Current.BoundingRectangle
    $other = (Named $alternative -Actionable).Current.BoundingRectangle
    if (-not $seek -or -not $download -or -not $other -or $download.Height -lt 32 -or
        [Math]::Abs($download.Height - $other.Height) -gt 1 -or
        [Math]::Abs($download.Top - $other.Top) -gt 1 -or
        $download.Top -lt $seek.Bottom + 4 -or $other.Left -lt $download.Right + 6) {
        throw "Misaligned actions for the missing scene. Time $seek, download $download, $alternative $other"
    }
    if ($active) {
        $trackers = (Named 'Ver trackers' -Actionable).Current.BoundingRectangle
        if (-not $trackers -or $trackers.Left -lt $download.Right + 6 -or $other.Left -lt $trackers.Right + 6 -or
            [Math]::Abs($trackers.Top - $download.Top) -gt 1 -or [Math]::Abs($trackers.Height - $download.Height) -gt 1) {
            throw "The tracker action is misplaced. Peers $download, trackers $trackers, $alternative $other"
        }
    }
}

$result = 1
try {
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
    [void][SmokeWindow]::MoveWindow($manager, 50, 35, 984, 665, $true)
    $filter = if ($queued) { 'En cola' } elseif ($active) { 'En curso' } else { 'En pausa' }
    Invoke-Button $filter
    Invoke-Button $case.file
    Invoke-Button 'Piezas'
    $null = Wait-Until 'all original pieces verified before reopening the bookmark' { Named $case.pieces } 30
    Invoke-Button 'Continuar viendo'
    Invoke-Button "Continuar $($case.file), $($case.file), desde 0:48"
    if ($queued) {
        Invoke-Button 'Reproducir en una ventana separada'
        $windowHandle = Wait-Until 'separate player for the queued film' {
            $h = [SmokeWindow]::FindTitle($app.Id, "$($case.file) · RustTorrent")
            if ($h -ne [IntPtr]::Zero) { $h }
        }
    }
    $state = if ($queued) { 'En cola · 2 de 2' } elseif ($active) { 'Esperando piezas del torrent' } else { 'Descarga en pausa' }
    $downloadAction = if ($queued) { 'Descargar ahora' } elseif ($active) { 'Ver pares' } else { 'Reanudar descarga' }
    $null = Wait-Until 'missing saved scene, with the expected download recovery action' {
        (Named $state) -and (Named $downloadAction -Actionable).Current.IsEnabled -and
            (Playback-Time) -eq 48 -and -not (Named 'Continuar desde 0:48')
    } 35
    if ((Frame-Colour) -in 'red','blue') { throw 'Playback presented a scene before the user gave up the unavailable bookmark' }
    Assert-BookmarkUntouched
    Save-BeginningFrame 'waiting'
    $action = 'Desde el principio'
    if ($noPrefix) {
        if (Named $action -Actionable) { throw 'The player offered the beginning even though its first piece is absent' }
    } else {
        if ($baseline) {
            if (Named $action -Actionable) { throw 'Unexpected direct restart action on the baseline' }
            Invoke-Button 'Volver a transferencias (Esc)'
            Invoke-Button 'Archivos'
            Play-FileRow $case.file
            $null = Wait-Until 'ordinary file opening offers the separate saved-position prompt' {
                (Named 'Continuar desde 0:48' -Actionable) -and (Named $action -Actionable)
            }
        } else {
            $button = Wait-Until 'restart action inside the waiting player' { Named $action -Actionable }
            if (-not $button.Current.IsEnabled) { throw 'Restart from the verified beginning is disabled' }
            Assert-PlayerActions $action
        }
        if (-not $queued -and -not $baseline) {
            Invoke-Button 'Pausar (Espacio)'
            $null = Wait-Until 'user pause retained while the saved range is unavailable' {
                (Named 'Reproducir (Espacio)') -and (Named $action -Actionable).Current.IsEnabled
            }
        }
        if ($closeHeld) { Press-FocusedBeginning $action } else { Invoke-Button $action }
        $opening = Wait-Until 'decoded red intro after abandoning the saved scene' {
            $time = Playback-Time
            if ($time -ge 0 -and $time -le 3 -and (Frame-Colour) -eq 'red' -and -not (Named $state)) {
                @{time=$time; marker=(Green-FrameMarker)}
            }
        } 25
        Save-BeginningFrame 'returned'
        if (-not $queued -and -not $baseline) {
            Start-Sleep -Milliseconds 1400
            if (-not (Named 'Reproducir (Espacio)') -or $opening.time -ne 0 -or (Playback-Time) -ne 0 -or
                $null -eq $opening.marker -or [Math]::Abs((Green-FrameMarker) - $opening.marker) -gt 2) {
                throw 'The opening picture did not stay paused at 0:00'
            }
            if ($closeHeld) { Assert-BookmarkUntouched } else { Invoke-Button 'Reproducir (Espacio)' }
        }
    }
    if (-not $noPrefix -and -not $closeHeld) {
        $null = Wait-Until 'intro clock advances far enough to save its new local resume position' {
            $clock = Playback-Time
            $clock -ge 11 -and $clock -lt 22 -and (Frame-Colour) -eq 'red'
        } 24
        Invoke-Button 'Pausar (Espacio)'
        $null = Wait-Until 'the verified intro pauses before seeking' { Named 'Reproducir (Espacio)' }
        if (-not $baseline) {
            $originMarker = Get-PausedMarker
            $originTime = Playback-Time
            Save-BeginningFrame 'origin'
            Seek-Timeline 48
            $return = Wait-Until 'a return to the confirmed scene takes precedence on the next unavailable seek' {
                if ($active -and -not (Named 'Ver trackers' -Actionable)) { return }
                (Controls) | Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
                    $_.Current.IsEnabled -and $_.Current.Name -match '^Volver a 0:\d\d$' } | Select-Object -First 1
            } 25
            $label = $return.Current.Name
            $promised = [int]$label.Substring($label.Length - 2)
            if ((Named $action -Actionable) -or [Math]::Abs($originTime-$promised) -gt 1 -or -not (Named 'Salto a 0:48')) {
                throw "Expected only a return to the confirmed $originTime s scene, got '$label'"
            }
            Assert-PlayerActions $label
            Save-BeginningFrame 'previous-scene'
            Invoke-Button $label
            $null = Wait-Until 'return to the original paused frame and playhead' {
                [Math]::Abs((Playback-Time)-$originTime) -le 1 -and (Frame-Colour) -eq 'red' -and
                    (Named 'Reproducir (Espacio)') -and -not (Named 'Salto a 0:48') -and
                    [Math]::Abs((Green-FrameMarker)-$originMarker) -le 2
            } 25
            # A freshly opened input can publish a neighbouring frame after
            # the controls have already returned to the requested position.
            Start-Sleep -Milliseconds 1400
            $returnedMarker = Get-PausedMarker
            if ([Math]::Abs($returnedMarker - $originMarker) -gt 2 -or [Math]::Abs((Playback-Time)-$originTime) -gt 1) {
                throw "Paused return changed the scene at $originTime s, marker $originMarker to $returnedMarker"
            }
            Save-BeginningFrame 'restored'
            Invoke-Button 'Reproducir (Espacio)'
            $null = Wait-Until 'the restored frame moves again after pressing Play' {
                $marker = Green-FrameMarker
                $null -ne $marker -and [Math]::Abs($marker - $returnedMarker) -gt 2 -and
                    (Playback-Time) -gt $originTime -and (Named 'Pausar (Espacio)')
            } 12
        }
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    $windowHandle = $manager
    $null = Wait-Until 'library remains usable after abandoning the cold bookmark' { (Named 'Abrir torrent').Current.IsEnabled }
    Invoke-Button $filter
    $null = Wait-Until 'the film remains in its original download state' { Named $case.file -Actionable }
    if (-not [SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'The primary did not close cleanly' }
    $result = 0
} catch {
    $why = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { Save-BeginningFrame 'failure'; $why += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $why | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
