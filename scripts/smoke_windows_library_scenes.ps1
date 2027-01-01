# Run on an unshown Windows desktop by smoke_windows_scenes.py --library.
param([string]$Application, [string]$Work, [switch]$Baseline, [switch]$Capture, [switch]$Detached)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$open = 'Escenas guardadas…'
$search = 'Buscar escena o archivo'
$harbour = 'Abrir Marea alta en Puerto/Diario.avi, 0:49'
$coast = 'Abrir Marea alta en Costa/Diario.avi, 0:05'
$untitled = 'Abrir Escena sin nombre en Puerto/Diario.avi, 0:12'
$missing = 'Elegir archivos para Faro viejo en Reserva/Diario.avi, 0:08'
$target = 'Reserva/Diario.avi'
$continueScene = 'Guardar y continuar'
$pickerTitle = 'Elegir archivos · Cuaderno de mareas · RustTorrent'

function Save-Capture($filename, [switch]$IncludeCaption) {
    $image = Get-WindowBitmap -IncludeCaption:$IncludeCaption
    try { $image.Save((Join-Path $Work $filename), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Open-Collection {
    Invoke-Button $open
    $null = Wait-Until 'both recordings of Marea alta and the unnamed scene' {
        (Named $harbour) -and (Named $coast) -and (Named $untitled) -and (Named $missing) -and (Named $search)
    }
}

function Wait-ForCollectionLayout([string[]]$names) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client origin' }
    $null = Wait-Until 'scene rows painted between the search field and footer' {
        $above = (Named $search).Current.BoundingRectangle.Bottom
        $below = (Named 'Cerrar').Current.BoundingRectangle.Top
        $image = Get-WindowBitmap
        try {
            $last = 0
            foreach ($name in $names) {
                $r = (Named $name).Current.BoundingRectangle
                if ($r.Height -lt 35 -or $r.Top -lt $above -or $r.Bottom -gt $below) { return $false }
                $last = [Math]::Max($last, $r.Bottom)
                $x = [int]($r.Left - $origin.X)
                $y = [int]($r.Top - $origin.Y)
                # UI Automation can already publish the next frame's bounds
                # while PrintWindow still shows the compact loading dialog.
                $background = $image.GetPixel($x + 3, $y + 6).GetBrightness()
                $ink = 0
                for ($dx = 8; $dx -lt 110; $dx += 2) {
                    for ($dy = 6; $dy -lt 19; $dy += 2) {
                        if ([Math]::Abs($image.GetPixel($x + $dx, $y + $dy).GetBrightness() - $background) -gt .19) { $ink++ }
                    }
                }
                if ($ink -lt 4) { return $false }
            }
            return $below - $last -lt 36
        } finally { $image.Dispose() }
    }
}

function Verify-Playback([int]$second, [string]$colour) {
    $null = Wait-Until "decoded $colour scene at $second seconds" {
        $time = Playback-Time
        $picture = Frame-Colour
        if ($picture -eq 'red' -and $time -ge 0 -and $time -lt $second) {
            throw "Playback displayed the opening frame at $time seconds before the requested scene at $second"
        }
        $time -ge $second -and $time -lt ($second + 3) -and $picture -eq $colour
    } 20
}

function Assert-SceneReview([bool]$checked) {
    $state = if ($checked) { [Windows.Automation.ToggleState]::On } else { [Windows.Automation.ToggleState]::Off }
    $count = if ($checked) { 2 } else { 1 }
    $null = Wait-Until "Faro viejo selected=$checked with the corresponding Save and continue action" {
        $file = Named "Seleccionar $target"
        $action = Named $continueScene -Actionable
        $file -and $file.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq $state -and
            (Named "$count de 3 archivos seleccionados") -and -not (Clock-Control) -and
            $action -and -not $action.Current.IsOffscreen -and $action.Current.IsEnabled -eq $checked -and
            (Named 'Guardar' -Actionable) -and (Named 'Cancelar' -Actionable) -and
            (Named $target) -and (Named 'Faro viejo · 0:08')
    }
    $description = (Get-UiDescription $windowHandle $continueScene).Replace('\','/')
    foreach ($detail in $target, 'Faro viejo', '0:08') {
        if (-not $description.Contains($detail)) { throw "Missing '$detail' in the playback action: $description" }
    }
    $path = (Named $target).Current.BoundingRectangle
    $scene = (Named 'Faro viejo · 0:08').Current.BoundingRectangle
    if ($path.IsEmpty -or $scene.IsEmpty -or $path.Right -gt $scene.Left + 1 -or [Math]::Abs($path.Top - $scene.Top) -gt 1) {
        throw "The filename and saved scene do not fit on the same line: $path / $scene"
    }
    # UIA can report the selection before the enabled button has been painted.
    $null = Wait-Until "the scene action fits the client area and is painted with enabled=$checked" {
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return $false }
        $button = (Named $continueScene -Actionable).Current.BoundingRectangle
        $button.Offset(-$origin.X, -$origin.Y)
        $frame = Get-WindowBitmap
        try {
            if ($button.IsEmpty -or $button.Left -lt 0 -or $button.Top -lt 0 -or
                $button.Right -gt $frame.Width -or $button.Bottom -gt $frame.Height) { return $false }
            $face = $frame.GetPixel([int]($button.Left + 8), [int](($button.Top + $button.Bottom) / 2))
            $accent = $face.R -gt $face.G + 45 -and $face.R -gt $face.B + 60
            return $accent -eq $checked
        } finally { $frame.Dispose() }
    }
}

function Open-SceneReview {
    Open-Collection
    Invoke-Button $missing
    Assert-SceneReview $false
    if (-not $Detached) { return }
    Invoke-Button 'Separar diálogo en una ventana'
    $script:windowHandle = Wait-Until 'the scene file picker in its own window' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $pickerTitle)
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 40, 40, 490, 445, $true)) {
        throw 'Could not position the detached file picker'
    }
    Assert-SceneReview $false
}

function Close-SceneReview([string]$decision) {
    Invoke-Button $decision
    $script:windowHandle = $manager
    if ($Detached) {
        $null = Wait-Until "the detached file picker closes after '$decision'" {
            [SmokeWindow]::FindTitle($app.Id, $pickerTitle) -eq [IntPtr]::Zero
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
    $windowHandle = Wait-Until 'native library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 24, 1072, 724, $true)) { throw 'Could not position the test window' }
    Invoke-Button 'Cuaderno de mareas' 35
    Invoke-Button 'Archivos'
    $null = Wait-Until 'manifest folders in the selected transfer' { (Named 'Puerto') -and (Named 'Costa') -and (Named 'Reserva') }
    if ((Named 'Continuar viendo') -or (Clock-Control)) { throw 'A resume position or open player was available before opening a scene' }
    if ($Baseline) {
        if (Named $open) { throw 'The baseline already has a library scene command' }
        Invoke-Button 'Puerto'
        Play-FileRow 'Puerto/Diario.avi'
        $null = Wait-Until 'the chart starts at its red opening' { (Playback-Time) -ge 1 -and (Frame-Colour) -eq 'red' }
        Invoke-Control 'open the player time picker' { Clock-Control }
        Invoke-Button 'Escenas guardadas'
        $null = Wait-Until '0.71 can read the saved scene inside the player' { Named 'Ir a 0:49 · Marea alta' }
        if ($Capture) { Save-Capture 'scenes.png' }
        Invoke-Button 'Cerrar'
        Invoke-Button 'Volver a transferencias (Esc)'
    } else {
        Open-Collection
        Wait-ForCollectionLayout @($coast, $untitled, $harbour, $missing)
        if ($Capture) { Save-Capture 'scenes.png' }
        Enter-SearchText $search 'marea puerto'
        $null = Wait-Until 'search matches the name and the correct folder together' {
            (Named $harbour) -and -not (Named $coast) -and -not (Named $untitled) -and -not (Named $missing)
        }
        Wait-ForCollectionLayout @($harbour)
        if ($Capture) { Save-Capture 'filtered.png' }
        Invoke-Button $harbour
        Verify-Playback 49 'blue'
        Invoke-Button 'Pausar (Espacio)'
        Invoke-Button 'Reproducir en una ventana separada'
        $manager = $windowHandle
        $player = Wait-Until 'detached Diario.avi' {
            $handle = [SmokeWindow]::FindTitle($app.Id, 'Diario.avi · RustTorrent')
            if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
        }
        Open-Collection
        Invoke-Button 'Separar diálogo en una ventana'
        $browserTitle = 'Escenas guardadas · Cuaderno de mareas · RustTorrent'
        $windowHandle = Wait-Until 'saved scenes in a separate native window' {
            $handle = [SmokeWindow]::FindTitle($app.Id, $browserTitle)
            if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager -and $handle -ne $player) { $handle }
        }
        $null = Wait-Until 'scene list in the independent browser' { (Named $untitled) -and (Named $harbour) }
        Invoke-Button $untitled
        $windowHandle = $player
        $at = Wait-Until 'existing detached player opens the red scene at 0:12' {
            $time = Playback-Time
            if ($time -ge 12 -and $time -lt 15 -and (Named 'Pausar (Espacio)') -and (Frame-Colour) -eq 'red') { $time }
        }
        $null = Wait-Until 'playback advances in the same detached window' {
            [SmokeWindow]::FindTitle($app.Id, 'Diario.avi · RustTorrent') -eq $player -and (Playback-Time) -gt $at
        }
        Invoke-Button 'Volver a transferencias (Esc)'
        $windowHandle = $manager
        $null = Wait-Until 'closed detached player' { [SmokeWindow]::FindTitle($app.Id, 'Diario.avi · RustTorrent') -eq [IntPtr]::Zero }
        Open-Collection
        Invoke-Button $coast
        $windowHandle = Wait-Until 'playback of the short excluded film' {
            $handle = [SmokeWindow]::FindTitle($app.Id, 'Diario.avi · RustTorrent')
            if ($handle -ne [IntPtr]::Zero) { $handle }
            elseif (Clock-Control) { $manager }
        }
        Verify-Playback 5 'green'
        Invoke-Button 'Volver a transferencias (Esc)'
        $windowHandle = $manager
        Open-SceneReview
        Close-SceneReview 'Cancelar'
        $null = Wait-Until 'cancel returns to the library without opening a player' {
            (Named $open -Actionable).Current.IsEnabled -and -not (Named $continueScene) -and -not (Clock-Control)
        }
        $session = Get-Content -LiteralPath (Join-Path $Work 'profile/session/session.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        $transfer = $session.torrents.'0'
        if (-not $transfer.is_paused -or ($transfer.only_files -join ',') -cne '0') {
            throw 'Opening scenes or cancelling the review changed the original paused selection'
        }

        Open-SceneReview
        if ($Capture) { Save-Capture 'review.png' -IncludeCaption:$Detached }
        Invoke-Button "Seleccionar $target"
        Assert-SceneReview $true
        if ($Capture) { Save-Capture 'checked.png' -IncludeCaption:$Detached }
        # Earlier, decoded scenes can have legitimate progress. A missing scene cannot.
        $history = Join-Path $Work 'profile/reproductor.json'
        if (Test-Path -LiteralPath $history) { Copy-Item -LiteralPath $history -Destination (Join-Path $Work 'before.json') }
        Close-SceneReview $continueScene
        $windowHandle = Wait-Until 'player opened directly from the saved scene review' {
            $handle = [SmokeWindow]::FindTitle($app.Id, 'Diario.avi · RustTorrent')
            if ($handle -ne [IntPtr]::Zero) { $handle }
            elseif (Clock-Control) { $manager }
        } 30
        $null = Wait-Until 'Faro viejo waiting at 0:08 without resuming the transfer' {
            (Playback-Time) -eq 8 -and (Named 'Salto a 0:08') -and (Named 'Descarga en pausa') -and
                (Named 'Reanudar descarga' -Actionable).Current.IsEnabled -and -not (Named 'Desde el principio')
        } 30
        if ($Capture) { Save-Capture 'waiting.png' }
        Invoke-Button 'Volver a transferencias (Esc)'
        $windowHandle = $manager
        $null = Wait-Until 'library visible after closing the waiting scene' {
            (Named $open -Actionable).Current.IsEnabled -and -not (Clock-Control) -and
                [SmokeWindow]::FindTitle($app.Id, 'Diario.avi · RustTorrent') -eq [IntPtr]::Zero
        }
    }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'The library did not close normally'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        if ($Capture) { try { Save-Capture 'error.png' } catch {} }
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
