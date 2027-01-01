# Runs inside the native Files inspector opened by smoke_windows_file_sort.ps1.
function Search-Value {
    $field = Named 'Buscar en el torrent'
    if ($field) { $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Test-PlanSelection([string[]]$selected, [string[]]$others) {
    foreach ($name in $selected) {
        if ((Get-UiDescription $windowHandle $name -Focusable) -notlike 'Fila seleccionada,*') { return $false }
    }
    foreach ($name in $others) {
        if ((Get-UiDescription $windowHandle $name -Focusable) -notlike 'Fila no seleccionada,*') { return $false }
    }
    return $true
}

function Wait-ReturnedPlans {
    Wait-Order @($partial, $omitted, $empty, $full)
    $null = Wait-Until 'four size-sorted matches, the three selected paths and focus on the visited namesake' {
        (Search-Value) -ceq 'plano' -and (Named 'Torrent completo · 4 coincidencias') -and
        (Named $partial -Actionable).Current.HasKeyboardFocus -and
        (Test-PlanSelection @($partial, $full, $omitted) @($empty))
    }
}

function Wait-PlanFolder {
    $null = Wait-Until 'Costa 10 contains its own two files and focuses its Plano 2.csv' {
        (Search-Value) -ceq '' -and (Named 'Costa 10') -and (Named $omitted) -and
        -not (Named $empty) -and -not (Named $full) -and (Named $partial -Actionable).Current.HasKeyboardFocus -and
        (Test-PlanSelection @($partial) @($omitted))
    }
}

function Wait-CompactSearch {
    $last = $null
    $stable = [Diagnostics.Stopwatch]::StartNew()
    $client = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing compact client bounds' }
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    do {
        $row = Named $partial -Actionable
        if ($row -and $row.Current.HasKeyboardFocus) {
            $box = $row.Current.BoundingRectangle
            if (-not $box.IsEmpty -and $box.Width -ge $client.Right * 0.7 -and
                $box.Left -ge $origin.X -and $box.Right -le $origin.X + $client.Right -and
                $box.Top -ge $origin.Y -and $box.Bottom -le $origin.Y + $client.Bottom) {
                if ($box -eq $last -and $stable.ElapsedMilliseconds -ge 220) { return }
            }
            if ($box -ne $last) { $stable.Restart(); $last = $box }
        }
        Start-Sleep -Milliseconds 80
    } while ($deadline.Elapsed.TotalSeconds -lt 14)
    throw "The focused result never settled in the compact client (last bounds $last)"
}

function Press-InspectorKey([int]$key, [scriptblock]$arrived) {
    $bits = 1 -bor ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16)
    if ($key -ge 0x25 -and $key -le 0x28) { $bits = $bits -bor 0x01000000 }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)) { throw 'Key down failed' }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000))) { throw 'Key up failed' }
    & $arrived
}

function Test-FileSearchReturn {
    Invoke-Button 'Costa 2'
    $null = Wait-Until 'start inside Costa 2 with both local files' {
        (Named $full) -and (Named $empty) -and -not (Named $partial)
    }
    Enter-SearchText 'Buscar en el torrent' 'plano'
    Sort-Files 'Tamaño' @($partial, $omitted, $empty, $full)
    Invoke-Button $empty
    $null = Wait-Until 'one selected result before inversion' {
        Test-PlanSelection @($empty) @($partial, $full, $omitted)
    }
    File-Action 'Invertir selección'
    $null = Wait-Until 'a disjoint selection of three files, including both namesakes and an omitted file' {
        Test-PlanSelection @($full, $partial, $omitted) @($empty)
    }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    (Named $partial -Actionable).SetFocus()
    $null = Wait-Until 'the Costa 10 namesake has focus while three paths remain selected' {
        (Named $partial -Actionable).Current.HasKeyboardFocus -and (Test-PlanSelection @($full, $partial, $omitted) @($empty))
    }
    Invoke-Modified 16 -Activate {
        $null = Wait-Until 'the previous selection popup is closed before opening the focused result menu' {
            -not (Named 'Invertir selección' -Actionable) -and (Named $partial -Actionable).Current.HasKeyboardFocus
        }
        [TrackerText]::Press($windowHandle, 0x79)
        $null = Wait-Until 'Shift+F10 opens the focused result menu' {
            Named 'Ir a la carpeta' -Actionable
        }
    }
    Invoke-Button 'Ir a la carpeta'
    Wait-PlanFolder
    $null = Wait-Until 'a direct return to the source search from Costa 10' { Named 'Volver a los resultados' -Actionable }
    Invoke-Button 'Prioridad de descarga'
    Invoke-Button 'Alta'
    $null = Wait-Until 'only the revealed file now has high priority' {
        (Get-UiDescription $windowHandle $partial -Focusable) -match 'Prioridad alta' -and
        (Get-UiDescription $windowHandle $omitted -Focusable) -notmatch 'Prioridad alta'
    }
    # A fresh folder sort must not replace the search's original sort.
    Sort-Files 'Nombre' @($partial, $omitted)
    Invoke-Button 'Volver a los resultados'
    Wait-ReturnedPlans
    if ($Capture) { Save-Inspector 'file-sort.png' }
    [void][SmokeWindow]::MoveWindow($windowHandle, 34, 30, 681, 710, $true)
    Wait-ReturnedPlans
    Wait-CompactSearch
    # The private desktop has no interactive foreground. Activate the resized HWND
    # without moving logical focus or invoking the result, then deliver Right once.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    Wait-ReturnedPlans
    Invoke-Modified 0 -Activate {
        Wait-ReturnedPlans
        Press-InspectorKey 0x27 { Wait-PlanFolder }
    }
    $null = Wait-Until 'compact folder keeps a visible return target' {
        $back = Named 'Volver a los resultados' -Actionable
        $back -and -not $back.Current.BoundingRectangle.IsEmpty
    }
    if ($CaptureCompact) { Save-Inspector 'file-sort-compact.png' }
    Invoke-Modified 18 -Activate { Press-InspectorKey 0x25 { Wait-ReturnedPlans } }
    $null = Wait-Until 'the changed priority follows its file back into the results' {
        (Get-UiDescription $windowHandle $partial -Focusable) -match 'Prioridad alta' -and
        (Get-UiDescription $windowHandle $full -Focusable) -match 'Prioridad normal'
    }
    Invoke-Modified 17 -Activate {
        Press-InspectorKey 0x46 {
            $null = Wait-Until 'Ctrl+F selects the existing query in the Files search' {
                $field = Named 'Buscar en el torrent'
                $field.Current.HasKeyboardFocus -and
                $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()[0].GetText(-1) -ceq 'plano'
            }
        }
    }
    Invoke-Modified 0 -Activate {
        Press-InspectorKey 0x28 {
            $null = Wait-Until 'Down from the query selects exactly the first result in size order' {
                (Search-Value) -ceq 'plano' -and (Named $partial -Actionable).Current.HasKeyboardFocus -and
                (Test-PlanSelection @($partial) @($omitted, $empty, $full))
            }
        }
    }
    Invoke-Button 'Borrar búsqueda'
    $null = Wait-Until 'clearing the restored search returns to the original Costa 2, not the visited Costa 10' {
        (Search-Value) -ceq '' -and (Named 'Costa 2') -and (Named $full) -and (Named $empty) -and
        -not (Named $partial) -and -not (Named $omitted) -and -not (Named 'Volver a los resultados' -Actionable)
    }
}
