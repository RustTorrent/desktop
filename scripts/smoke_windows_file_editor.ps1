# UI worker for smoke_windows_file_editor.py on an isolated Windows desktop.
param([string]$Application, [string]$Work, [ValidateSet('Reveal', 'Edit', 'Reset', 'Verify')][string]$Phase, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$pilot = 'T01 - Invierno/Piloto.mkv'
$final = 'T01 - Invierno/Final.mkv'
$summerPilot = 'T02 - Verano/Piloto.mkv'
$summerFinal = 'T02 - Verano/Final.mkv'

function Open-Winter {
    Invoke-Button 'Elegir archivos…'
    $null = Wait-Until 'file editor search field' { Named 'Buscar en los archivos' }
    Enter-SearchText 'Buscar en los archivos' 't01'
    $null = Wait-Until 'both winter episodes and no summer results' {
        (Named "Seleccionar $pilot") -and (Named "Seleccionar $final") -and
        -not (Named 'Seleccionar T02 - Verano/Piloto.mkv') -and -not (Named 'Seleccionar T02 - Verano/Final.mkv')
    }
}

function Is-Checked($path, [bool]$expected) {
    $checkbox = Named "Seleccionar $path"
    if (-not $checkbox) { return $false }
    $state = $checkbox.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
    if ($expected) { return $state -eq [Windows.Automation.ToggleState]::On }
    return $state -eq [Windows.Automation.ToggleState]::Off
}

function Check-InspectorReveal {
    $manager = $windowHandle
    Enter-SearchText 'Buscar en el torrent' 'piloto'
    $null = Wait-Until 'two search results with identical leaf names' { (Named $pilot) -and (Named $summerPilot) }
    Invoke-Button $summerPilot
    Invoke-Button 'Elegir archivos…'
    $null = Wait-Until 'the checkbox for the summer pilot has focus on opening' {
        (Named "Seleccionar $summerPilot").Current.HasKeyboardFocus -and (Is-Checked $summerPilot $true)
    }
    Invoke-Button 'Separar diálogo en una ventana'
    $title = 'Elegir archivos · Cuaderno de campo · RustTorrent'
    $child = Wait-Until 'the file editor in a separate native window' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    $script:windowHandle = $child
    Invoke-Button "Seleccionar $summerFinal"
    Invoke-Button "Prioridad alta · $summerFinal"
    Invoke-Button 'Baja'
    Enter-SearchText 'Buscar en los archivos' 'verano'
    Set-FileView 'Todos los archivos' 'Incluidos' 'Archivos incluidos'
    $null = Wait-Until 'the summer edits are in a filtered unsaved draft' {
        (Is-Checked $summerFinal $true) -and (Named "Prioridad baja · $summerFinal") -and (Named '4 de 4 archivos seleccionados')
    }
    $script:windowHandle = $manager
    Invoke-Button $pilot
    Invoke-Button 'Elegir archivos…'
    $script:windowHandle = $child
    $null = Wait-Until 'the existing window focuses the winter pilot and retains both summer edits' {
        (Named "Seleccionar $pilot").Current.HasKeyboardFocus -and (Named 'Todos los archivos') -and
        (Is-Checked $summerFinal $true) -and (Named "Prioridad baja · $summerFinal") -and (Named '4 de 4 archivos seleccionados')
    }
    Invoke-Button 'Cancelar'
    $script:windowHandle = $manager
    $null = Wait-Until 'only the detached draft closed' {
        [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero -and (Named $pilot) -and -not (Named 'Guardar')
    }
}

function Check-Draft($firstPriority, $secondPriority, [bool]$includeFinal) {
    $count = if ($includeFinal) { 3 } else { 2 }
    $null = Wait-Until "$firstPriority/$secondPriority draft with $count selected overall" {
        (Named "$count de 4 archivos seleccionados") -and
        (Named "Prioridad $firstPriority · $pilot") -and (Named "Prioridad $secondPriority · $final") -and
        (Is-Checked $pilot $true) -and (Is-Checked $final $includeFinal)
    }
}

function Set-ResultPriority($level) {
    Invoke-Button 'Seleccionar'
    $null = Wait-Until 'priority action scoped to the search results' { Named 'Prioridad de los resultados' }
    Invoke-Button $level
}

function Close-Editor($button) {
    Invoke-Button $button
    $null = Wait-Until 'file editor closed' { -not (Named 'Buscar en los archivos') -and (Named 'Elegir archivos…') }
}

function Save-EditorCapture {
    $title = (Named 'Elegir archivos').Current.BoundingRectangle
    $save = (Named 'Guardar').Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'No client coordinates' }
    $image = Get-WindowBitmap
    try {
        $inset = [Math]::Round($save.Height * 0.46)
        $crop = [Drawing.Rectangle]::FromLTRB(
            [Math]::Max(0, [int]($title.Left - $inset - $origin.X)),
            [Math]::Max(0, [int]($title.Top - $inset - $origin.Y)),
            [Math]::Min($image.Width, [int]($save.Right + $inset - $origin.X)),
            [Math]::Min($image.Height, [int]($save.Bottom + $inset - $origin.Y)))
        $dialog = $image.Clone($crop, $image.PixelFormat)
        try { $dialog.Save((Join-Path $Work 'editor.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $dialog.Dispose() }
    } finally { $image.Dispose() }
}

function Check-FileViews {
    # Both seasons contain Final.mkv. The path label must distinguish their rows.
    Invoke-Button 'Borrar búsqueda'
    Enter-SearchText 'Buscar en los archivos' 'final'
    Set-FileView 'Todos los archivos' 'Omitidos' 'Archivos omitidos'
    $null = Wait-Until 'two omitted finales with individual paths and the global count' {
        (Is-Checked $final $false) -and (Is-Checked $summerFinal $false) -and
        -not (Named "Seleccionar $pilot") -and -not (Named "Seleccionar $summerPilot") -and
        (Named '2 de 4 archivos seleccionados')
    }
    # Compare controls on this window so Windows display scaling applies equally to both.
    $filter = (Named 'Archivos omitidos').Current.BoundingRectangle
    $actions = (Named 'Seleccionar').Current.BoundingRectangle
    if ($filter.IsEmpty -or $actions.IsEmpty -or $filter.Height -lt 0.8 * $actions.Height) {
        throw "File filter hit height $($filter.Height) is too small beside the $($actions.Height) px action menu"
    }
    if ($Capture) {
        Save-EditorCapture
        [IO.File]::WriteAllText((Join-Path $Work 'controls.txt'),
            "UI Automation hit heights: file filter $($filter.Height) px, selection menu $($actions.Height) px.")
    }
    Invoke-Button 'Borrar búsqueda'
    Enter-SearchText 'Buscar en los archivos' 't01'
    $null = Wait-Until 'only the winter finale is omitted in this season' {
        (Named 'Seleccionar archivos visibles') -and (Is-Checked $final $false) -and
        -not (Named "Seleccionar $summerFinal") -and -not (Named "Seleccionar $pilot")
    }
    Invoke-Button 'Seleccionar'
    $null = Wait-Until 'batch priority targets just the visible omitted file' { Named 'Prioridad de los archivos visibles' }
    Invoke-Button 'Baja'
    Invoke-Button "Seleccionar $final"
    $null = Wait-Until 'the marked file disappears and the full selection increments' {
        (Named 'Ver todos los archivos') -and -not (Named "Seleccionar $final") -and (Named '3 de 4 archivos seleccionados')
    }
    Set-FileView 'Archivos omitidos' 'Incluidos' 'Archivos incluidos'
    $null = Wait-Until 'both winter files are included and only the previously visible priority changed' {
        (Is-Checked $pilot $true) -and (Is-Checked $final $true) -and -not (Named "Seleccionar $summerPilot") -and
        (Named "Prioridad alta · $pilot") -and (Named "Prioridad baja · $final")
    }
    Invoke-Button "Prioridad baja · $final"
    Invoke-Button 'Alta'
    Invoke-Button 'Seleccionar'
    Invoke-Button 'Desmarcar todos'
    $null = Wait-Until 'bulk omission affects only included winter results' {
        (Named 'Ver todos los archivos') -and (Named '1 de 4 archivos seleccionados')
    }
    Set-FileView 'Archivos incluidos' 'Omitidos' 'Archivos omitidos'
    Invoke-Button 'Seleccionar'
    Invoke-Button 'Restaurar selección inicial'
    $null = Wait-Until 'restored winter files leave the omitted view' {
        (Named 'Ver todos los archivos') -and (Named '3 de 4 archivos seleccionados')
    }
    Invoke-Button 'Ver todos los archivos'
    $null = Wait-Until 'empty-state action restores the tree and clears both filters' {
        (Named 'Todos los archivos') -and (Named 'Expandir T02 - Verano') -and -not (Named 'Borrar búsqueda')
    }
    Enter-SearchText 'Buscar en los archivos' 't01'
    Check-Draft 'alta' 'alta' $true
    Invoke-Button "Seleccionar $final"
    Check-Draft 'alta' 'alta' $false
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
    [void][SmokeWindow]::MoveWindow($windowHandle, 50, 40, 1080, 720, $true)
    Invoke-Button 'Cuaderno de campo' 30
    Invoke-Button 'Archivos'
    if ($Phase -ne 'Reveal') { Open-Winter }
    switch ($Phase) {
        'Reveal' { Check-InspectorReveal }
        'Edit' {
            Check-Draft 'normal' 'baja' $true
            Invoke-Button "Seleccionar $final"
            Set-ResultPriority 'Alta'
            Check-Draft 'alta' 'alta' $false
            Check-FileViews
            Close-Editor 'Guardar'
        }
        'Reset' {
            Check-Draft 'alta' 'alta' $false
            Set-ResultPriority 'Normal'
            Invoke-Button "Seleccionar $final"
            Check-Draft 'normal' 'normal' $true
            Close-Editor 'Cancelar'
            Open-Winter
            Check-Draft 'alta' 'alta' $false
            Set-ResultPriority 'Normal'
            Check-Draft 'normal' 'normal' $false
            Close-Editor 'Guardar'
        }
        'Verify' {
            Check-Draft 'normal' 'normal' $false
            Invoke-Button 'Borrar búsqueda'
            Enter-SearchText 'Buscar en los archivos' 't02'
            $null = Wait-Until 'summer keeps separate priorities and inclusion after both restarts' {
                (Named "Prioridad baja · $summerPilot") -and (Named "Prioridad alta · $summerFinal") -and
                (Is-Checked $summerPilot $true) -and (Is-Checked $summerFinal $false) -and
                -not (Named "Seleccionar $pilot") -and -not (Named "Seleccionar $final")
            }
            Close-Editor 'Cancelar'
        }
    }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not close normally'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
