# Included by the duplicate shell-handoff test on its isolated Windows desktop.
function Set-ReviewSearch($query) {
    if (Named 'Borrar búsqueda') { Invoke-Button 'Borrar búsqueda' }
    Enter-SearchText 'Buscar un tracker' $query
}

function Select-VisibleTrackers($command) {
    Invoke-Button 'Seleccionar'
    Invoke-Button $command
}

function Add-CandidateInEditor {
    $manager = $windowHandle
    Invoke-Button 'Editar trackers…'
    Invoke-Button 'Separar diálogo en una ventana'
    $editorTitle = 'Editar trackers · ' + $case.name + ' · RustTorrent'
    $windowHandle = Wait-Until 'separate tracker editor for the original transfer' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $editorTitle)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    Invoke-Button 'Añadir trackers'
    $caption = 'Direcciones de trackers'
    $addressInput = {
        (Controls) | Where-Object {
            $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and $_.Current.Name -ceq $caption
        } | Select-Object -First 1
    }
    (Wait-Until 'tracker address input available' $addressInput).SetFocus()
    $null = Wait-Until 'tracker input focused' { (& $addressInput).Current.HasKeyboardFocus }
    [TrackerText]::Type($windowHandle, $case.parallelAddition)
    $null = Wait-Until 'exact candidate address in the explicit tracker editor' {
        (& $addressInput).GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq $case.parallelAddition
    }
    Invoke-Button 'Aplicar a la lista'
    Invoke-Button 'Guardar'
    $windowHandle = $manager
    $null = Wait-Until 'saved the open tracker editor' {
        [SmokeWindow]::FindTitle($app.Id, $editorTitle) -eq [IntPtr]::Zero -and (Named 'Editar trackers…').Current.IsEnabled
    }
}

function Test-LiveReview {
    $manager = $windowHandle
    Invoke-Control 'select the paused transfer' { Transfer-Row $case.name }
    Invoke-Button 'Trackers'
    $magnet = '--magnet "' + $case.magnet + '"'
    Review $magnet $case.name 12
    $null = Wait-Until 'search available for twelve trackers and two available slots' {
        (Named 'Buscar un tracker') -and (Named 'Añadirás 2 de 12')
    }
    Set-ReviewSearch 'localhost'
    $null = Wait-Until 'six matching candidates before detaching the review' { Named '6 coincidencias' }
    Invoke-Button 'Separar diálogo en una ventana'
    $childTitle = $title + ' · ' + $case.name + ' · RustTorrent'
    $child = Wait-Until 'separate duplicate review' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $childTitle)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    $windowHandle = $child
    [IO.File]::WriteAllText((Join-Path $Work 'phase'), 'filtering and selecting trackers')
    $null = Wait-Until 'detached review preserves its active filter and draft' {
        (Named '6 coincidencias') -and (Named 'Añadirás 2 de 12')
    }
    Set-ReviewSearch 'station'
    $null = Wait-Until 'a word in the hidden tracker paths never matches' {
        (Named 'Ningún tracker coincide') -and -not (Endpoint 'localhost') -and -not (Endpoint '127.0.0.1')
    }
    Set-ReviewSearch '127'
    $null = Wait-Until 'the safe numeric origin matches exactly six candidates' { Named '6 coincidencias' }
    Select-VisibleTrackers 'Desmarcar los trackers visibles'
    $null = Wait-Until 'clearing filtered trackers preserved the other selected host' { Named 'Añadirás 1 de 12' }
    Set-ReviewSearch 'localhost'
    Select-VisibleTrackers 'Marcar los trackers visibles'
    $null = Wait-Until 'two checked trackers at capacity' { Named 'Añadirás 2 de 12' }
    Invoke-Control 'uncheck the first same-origin candidate, keeping the second' { Endpoint '(1/6)' }
    $null = Wait-Until 'one deliberate choice remains' { Named 'Añadirás 1 de 12' }

    [IO.File]::WriteAllText((Join-Path $Work 'phase'), 'reopening the same detached review')
    Send-Import $magnet
    $windowHandle = $manager
    $null = Wait-Until 'reopened duplicate leaves the manager available' {
        -not (Named $show) -and (Named 'Editar trackers…').Current.IsEnabled
    }
    $windowHandle = $child
    $null = Wait-Until 'the same native review kept its filter and choices after shell handoff' {
        [SmokeWindow]::FindTitle($app.Id, $childTitle) -eq $child -and
            (Named '6 coincidencias') -and (Named 'Añadirás 1 de 12') -and
            (Named 'Buscar un tracker').GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq 'localhost'
    }
    Check-Privacy
    [IO.File]::WriteAllText((Join-Path $Work 'phase'), 'freeing a slot in the original tracker list')
    $windowHandle = $manager
    Invoke-Button 'Editar trackers…'
    Invoke-Button $case.origin
    Invoke-Button 'Quitar'
    $null = Wait-Until '253 original trackers in edited draft' { Named '253 trackers' }
    Invoke-Button 'Guardar'
    $null = Wait-Until 'removed one saved tracker from the transfer' { (Named 'Editar trackers…').Current.IsEnabled }
    Checkpoint 'freed'
    $windowHandle = $child
    $null = Wait-Until 'freed slot did not silently change the draft' {
        (Named 'Hasta 3 más antes del límite de 256.') -and (Named 'Añadirás 1 de 12')
    }
    Select-VisibleTrackers 'Marcar los trackers visibles'
    $null = Wait-Until 'the same filtered draft can use the freed slot' { Named 'Añadirás 3 de 12' }
    $windowHandle = $manager
    [IO.File]::WriteAllText((Join-Path $Work 'phase'), 'adding a checked tracker from another editor')
    Add-CandidateInEditor
    Checkpoint 'added'
    $windowHandle = $child
    $null = Wait-Until 'separately added tracker leaves the same-origin draft without shifting its two choices' {
        (Named 'Añadirás 2 de 11') -and (Named '5 coincidencias') -and -not (Endpoint '(2/6)')
    }
    Check-Privacy
    $null = Wait-Until 'the list and actions fit the default detached window' {
        $rect = [SmokeWindow+Rect]::new()
        [SmokeWindow]::GetWindowRect($child, [ref]$rect) -and
            (Named $merge).Current.BoundingRectangle.Bottom -le $rect.Bottom -and
            (Named 'Añadirás 2 de 11').Current.BoundingRectangle.Bottom -lt (Named $merge).Current.BoundingRectangle.Top
    }
    Check-DetachedFooter
    if ($Capture) { Save-Review }
    [IO.File]::WriteAllText((Join-Path $Work 'phase'), 'merging remaining trackers')
    Invoke-Button $merge
    $windowHandle = $manager
    $null = Wait-Until 'detached review closes after the two outstanding addresses are merged' {
        [SmokeWindow]::FindTitle($app.Id, $childTitle) -eq [IntPtr]::Zero -and (Named 'Editar trackers…')
    }
    Checkpoint 'merged'
    [IO.File]::WriteAllText((Join-Path $Work 'phase'), 'restoring the manager from a second review')
    Review ('"' + $case.privateFile + '"') $case.private 0
    Invoke-Button 'Separar diálogo en una ventana'
    $privateTitle = $title + ' · ' + $case.private + ' · RustTorrent'
    $privateWindow = Wait-Until 'private review without any proposed trackers' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $privateTitle)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    [void][SmokeWindow]::PostMessage($manager, 0x112, [IntPtr]0xf020, [IntPtr]::Zero)
    $null = Wait-Until 'library minimized while the duplicate is detached' { [SmokeWindow]::IsIconic($manager) }
    $windowHandle = $privateWindow
    Invoke-Button $show
    $windowHandle = $manager
    $null = Wait-Until 'Show transfer restores the manager and opens the private transfer files' {
        -not [SmokeWindow]::IsIconic($manager) -and
            [SmokeWindow]::FindTitle($app.Id, $privateTitle) -eq [IntPtr]::Zero -and
            (Transfer-Row $case.private).GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq
                [Windows.Automation.ToggleState]::On -and (Named 'Lecturas.csv')
    }
}
