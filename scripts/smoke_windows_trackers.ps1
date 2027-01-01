# Native tracker editing on the unshown desktop created by smoke_windows_trackers.py.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$Counts,
      [switch]$CorrectLines, [switch]$Reopen, [switch]$CapturePrimary, [switch]$Failures, [switch]$Retry, [switch]$Baseline, [switch]$ToolbarLayout,
      [switch]$Duplicates, [switch]$History, [switch]$DisposableClipboard)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
[string[]]$urls = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$origins = @($urls | ForEach-Object { ([Uri]$_).GetLeftPart([UriPartial]::Authority) })
$app = $null
$windowHandle = [IntPtr]::Zero
$editorTitle = 'Editar trackers · Atlas del norte · RustTorrent'

function Edit-Field($caption) {
    foreach ($node in (Controls)) {
        if ($node.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and
            $node.Current.Name -ceq $caption) { return $node }
    }
}

function Field-Value($caption) {
    $field = Edit-Field $caption
    if ($field) {
        return ($field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -replace "`r`n", "`n")
    }
}

function Check-Redaction([string]$AllowedField = '') {
    foreach ($node in (Controls)) {
        $value = $node.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
        foreach ($part in $node.Current.Name, $node.Current.HelpText, $node.Current.ItemStatus, $value) {
            if ($part -is [string] -and $part -match '/demo-|\?key=|demo-(alpha|beta|gamma)|/sample-|passkey=fixture|private-fixture-reason') {
                if ($AllowedField) {
                    $owner = $node
                    while ($owner -and $owner.Current.ControlType -ne [Windows.Automation.ControlType]::Window) {
                        if ($owner.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and
                                $owner.Current.Name -ceq $AllowedField) { break }
                        $owner = [Windows.Automation.TreeWalker]::RawViewWalker.GetParent($owner)
                    }
                    if ($owner -and $owner.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and
                            $owner.Current.Name -ceq $AllowedField) { continue }
                }
                throw 'An ordinary tracker view exposed a private path or key'
            }
        }
    }
}

function Tracker-Row($origin) {
    foreach ($node in (Controls)) {
        if ($node.Current.Name -ceq $origin -and $node.Current.IsEnabled -and
            $node.Current.IsKeyboardFocusable) { return $node }
    }
}

function Wait-Rows($ordered) {
    $null = Wait-Until 'redacted tracker rows in their expected vertical order' {
        if (-not (Named 'Añadir trackers') -or -not (Named 'Texto completo…')) { return $false }
        $lastTop = -1
        foreach ($origin in $ordered) {
            $row = Tracker-Row $origin
            if (-not $row -or $row.Current.BoundingRectangle.Top -le $lastTop) { return $false }
            $lastTop = $row.Current.BoundingRectangle.Top
        }
        foreach ($origin in $origins) {
            if ($origin -cnotin $ordered -and (Tracker-Row $origin)) { return $false }
        }
        return $true
    }
    Check-Redaction
}

function Phase($name) { [IO.File]::WriteAllText((Join-Path $Work 'phase'), $name) }

function Open-Editor {
    $script:windowHandle = $manager
    Invoke-Button 'Editar trackers…'
    $null = Wait-Until 'attached tracker editor' { Named 'Añadir trackers' }
    Check-Redaction
    Invoke-Button 'Separar diálogo en una ventana'
    $script:windowHandle = Wait-Until 'detached tracker editor' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $editorTitle)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
}

function Close-Editor($command) {
    Invoke-Button $command
    $null = Wait-Until "closed tracker editor after $command" {
        [SmokeWindow]::FindTitle($app.Id, $editorTitle) -eq [IntPtr]::Zero
    }
    $script:windowHandle = $manager
    $null = Wait-Until 'tracker inspector usable again' { (Named 'Editar trackers…').Current.IsEnabled }
    Check-Redaction
}

function Check-TrackerTextEdge([string]$address, [switch]$Last) {
    # Select the first or last address only. A UIA value can include entries
    # above or below the scroll clip, so also check the visible selection.
    $caption = 'Lista completa de trackers'
    $field = Edit-Field $caption
    $field.SetFocus()
    $null = Wait-Until 'focus in the complete tracker list' { (Edit-Field $caption).Current.HasKeyboardFocus }
    $range = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).DocumentRange
    $start = [Windows.Automation.Text.TextPatternRangeEndpoint]::Start
    $end = [Windows.Automation.Text.TextPatternRangeEndpoint]::End
    if ($Last) {
        $range.MoveEndpointByRange($start, $range, $end)
        [void]$range.MoveEndpointByUnit($start, [Windows.Automation.Text.TextUnit]::Character, -$address.Length)
    } else {
        $range.MoveEndpointByRange($end, $range, $start)
        [void]$range.MoveEndpointByUnit($end, [Windows.Automation.Text.TextUnit]::Character, $address.Length)
    }
    $range.Select()
    $null = Wait-Until 'complete tracker address between the heading and the fixed action buttons' {
        $edit = Edit-Field $caption
        if (-not $edit) { return $false }
        $selected = $edit.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()
        if ($selected.Count -ne 1 -or $selected[0].GetText(-1) -cne $address) { return $false }
        $heading = (Controls) | Where-Object {
            $_.Current.ControlType -eq [Windows.Automation.ControlType]::Text -and (Label $_) -ceq $caption
        } | Select-Object -First 1
        if (-not $heading) { return $false }
        $top = $heading.Current.BoundingRectangle.Bottom
        $apply = (Named 'Aplicar a la lista' -Actionable).Current.BoundingRectangle
        $save = (Named 'Guardar' -Actionable).Current.BoundingRectangle
        $rects = $selected[0].GetBoundingRectangles()
        $apply.Bottom -le $save.Top -and $rects.Count -gt 0 -and @($rects | Where-Object {
            $_.IsEmpty -or $_.Height -le 0 -or $_.Width -le 0 -or $_.Top -lt $top -or $_.Bottom -gt $apply.Top
        }).Count -eq 0
    }
}

function Check-FullText($expected, [switch]$Edges) {
    Invoke-Button 'Texto completo…'
    $null = Wait-Until 'exact private addresses in explicitly opened full text' {
        (Field-Value 'Lista completa de trackers') -ceq ($expected -join "`n")
    }
    if ($Edges) {
        Check-TrackerTextEdge $expected[0]
        Check-TrackerTextEdge $expected[-1] -Last
    }
    Invoke-Button 'Volver a la lista'
    $null = Wait-Until 'ordinary tracker list restored' { Named 'Añadir trackers' }
    Check-Redaction
}

function Add-Trackers {
    Invoke-Button 'Añadir trackers'
    $caption = 'Direcciones de trackers'
    $field = Wait-Until 'multiline address editor' { Edit-Field $caption }
    $field.SetFocus()
    $null = Wait-Until 'address entry focused' { (Edit-Field $caption).Current.HasKeyboardFocus }
    [TrackerText]::Type($windowHandle, $urls[1])
    $null = Wait-Until 'first complete fixture URL in the entry field' { (Field-Value $caption) -ceq $urls[1] }
    [TrackerText]::Press($windowHandle, 0x0d)
    [TrackerText]::Type($windowHandle, $urls[2])
    $expected = $urls[1..2] -join "`n"
    $null = Wait-Until 'two complete fixture URLs in the same entry field' { (Field-Value $caption) -ceq $expected }
    Invoke-Button 'Aplicar a la lista'
    # The dialog was initially sized for one tracker. Adding two scrolls the
    # first one out of this viewport; the count covers the entire draft.
    $null = Wait-Until 'three entries in the edited draft' {
        (Named '3 trackers') -and (Named 'Añadir trackers') -and (Named 'Guardar').Current.IsEnabled
    }
    Check-Redaction
}

function Report-Counts($column) {
    $rows = foreach ($node in (Controls)) {
        $name = Label $node
        if ($name -match '^Tracker http://127\.0\.0\.1:.*Seeders (\d+|—), Leechers (\d+|—)$') {
            $value = if ($column -eq 'Seeders') { $matches[1] } else { $matches[2] }
            [pscustomobject]@{ Top = $node.Current.BoundingRectangle.Top; Value = $value }
        }
    }
    ($rows | Sort-Object Top | ForEach-Object { $_.Value }) -join ' '
}

function Check-ReportOrder {
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 1250, 820, $true)
    Invoke-Button 'Reanudar'
    $null = Wait-Until 'all four loopback trackers returned an announce' {
        $announces = @((Controls) | Where-Object { (Label $_) -match '^Tracker http://127\.0\.0\.1:.*Anuncio recibido' })
        $announces.Count -eq 4
    } 35
    foreach ($column in 'Seeders','Leechers') {
        $orders = if ($column -eq 'Seeders') { '6 0 — —','0 6 — —' } else { '8 2 0 —','0 2 8 —' }
        foreach ($expected in $orders) {
            Invoke-Button "Ordenar por $column"
            $null = Wait-Until "$column sorted as $expected" { (Report-Counts $column) -ceq $expected }
        }
    }
}

function Check-SelectedLine($caption, $expected, [int]$line, $reason, $apply = 'Aplicar a la lista') {
    $null = Wait-Until "faulty line $line selected and fully visible in the address field" {
        $field = Edit-Field $caption
        if (-not $field -or -not $field.Current.HasKeyboardFocus) { return $false }
        $pattern = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern)
        $selected = $pattern.GetSelection()
        if ($selected.Count -ne 1 -or $selected[0].GetText(-1) -cne $expected) { return $false }
        $notice = Named $reason
        if (-not $notice) { return $false }
        $upper = $notice.Current.BoundingRectangle.Bottom
        $lower = (Named $apply).Current.BoundingRectangle.Top
        $rects = $selected[0].GetBoundingRectangles()
        $rects.Count -gt 0 -and @($rects | Where-Object {
            $_.IsEmpty -or $_.Height -le 0 -or $_.Top -lt $upper -or $_.Bottom -gt $lower
        }).Count -eq 0
    } 8
}

function Check-Corrections {
    $case = Get-Content -LiteralPath (Join-Path $Work 'corrections.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    Open-Editor
    [void][SmokeWindow]::MoveWindow($windowHandle, 35, 35, 690, 475, $true)
    if ($Reopen) {
        Check-FullText $case.saved -Edges
        Close-Editor 'Cancelar'
        return
    }
    Invoke-Button 'Añadir trackers'
    $caption = 'Direcciones de trackers'
    $field = Wait-Until 'multiline address editor' { Edit-Field $caption }
    $field.SetFocus()
    $null = Wait-Until 'focus in bulk address entry' { (Edit-Field $caption).Current.HasKeyboardFocus }
    $expected = ''
    for ($i=0; $i -lt $case.lines.Count; $i++) {
        if ($i -gt 0) {
            [TrackerText]::Press($windowHandle, 0x0d)
            $expected += "`n"
            $null = Wait-Until "line break before fixture line $($i+1)" {
                (Field-Value $caption) -ceq $expected
            }
        }
        if ($case.lines[$i]) {
            [TrackerText]::Type($windowHandle, $case.lines[$i])
            $expected += $case.lines[$i]
            $null = Wait-Until "address field received fixture line $($i+1)" {
                (Field-Value $caption) -ceq $expected
            }
        }
    }
    Invoke-Button 'Guardar'
    $bad = [int]$case.invalid
    $duplicate = [int]$case.duplicate
    $badReason = "Revisa la dirección del tracker en la línea $($bad + 1)."
    $duplicateReason = "El tracker de la línea $($duplicate + 1) ya está en la lista."
    Check-SelectedLine $caption $case.lines[$bad] ($bad + 1) $badReason
    $null = Wait-Until 'specific validation reason on the first line' {
        (Named 'Error 1 de 2') -and -not (Named 'Error anterior').Current.IsEnabled -and
            (Named 'Error siguiente').Current.IsEnabled
    }
    [IO.File]::WriteAllText((Join-Path $Work 'rejected'), '')
    $null = Wait-Until 'rejected save left the persisted transfer untouched' {
        Test-Path -LiteralPath (Join-Path $Work 'checked')
    }
    if ($Capture) {
        $bitmap = Get-WindowBitmap
        try { $bitmap.Save((Join-Path $Work 'trackers.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $bitmap.Dispose() }
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 35, 35, 470, 345, $true)
    $null = Wait-Until 'compact detached editor with its footer still inside the window' {
        $client = [SmokeWindow+Rect]::new()
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
            -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return $false }
        $save = (Named 'Guardar').Current.BoundingRectangle
        $client.Right -le 520 -and $client.Bottom -le 350 -and $save.Width -gt 0 -and
            $save.Right -le $origin.X + $client.Right -and $save.Bottom -le $origin.Y + $client.Bottom
    }
    Invoke-Button 'Error siguiente'
    Check-SelectedLine $caption $case.lines[$duplicate] ($duplicate + 1) $duplicateReason
    $null = Wait-Until 'duplicate identified by line' {
        (Named 'Error 2 de 2') -and (Named 'Error anterior').Current.IsEnabled -and
            -not (Named 'Error siguiente').Current.IsEnabled
    }
    Invoke-Button 'Error anterior'
    Check-SelectedLine $caption $case.lines[$bad] ($bad + 1) $badReason
    [TrackerText]::Type($windowHandle, $case.correct[$bad])
    $case.lines[$bad] = $case.correct[$bad]
    $null = Wait-Until 'typing replaced only the selected invalid line' {
        (Field-Value $caption) -ceq ($case.lines -join "`n")
    }
    [TrackerText]::Press($windowHandle, 0x77) # F8 revalidates the edited line and finds the next issue.
    Check-SelectedLine $caption $case.lines[$duplicate] ($duplicate + 1) $duplicateReason
    [TrackerText]::Type($windowHandle, $case.correct[$duplicate])
    $null = Wait-Until 'both corrections and every valid line preserved' {
        (Field-Value $caption) -ceq ($case.correct -join "`n")
    }
    [TrackerText]::Press($windowHandle, 0x77)
    $null = Wait-Until 'valid text is still available to apply' {
        (Named 'Lista válida') -and (Field-Value $caption) -ceq ($case.correct -join "`n") -and
            (Named 'Aplicar a la lista').Current.IsEnabled
    }
    Invoke-Button 'Aplicar a la lista'
    $null = Wait-Until 'private draft contains all corrected addresses' {
        (Named '37 trackers') -and (Named 'Guardar').Current.IsEnabled
    }
    $primary = [Uri]$case.primary
    $origin = $primary.GetLeftPart([UriPartial]::Authority)
    $search = Edit-Field 'Buscar un tracker'
    $search.SetFocus()
    $null = Wait-Until 'focus in tracker search' { (Edit-Field 'Buscar un tracker').Current.HasKeyboardFocus }
    [TrackerText]::Type($windowHandle, $primary.Host)
    Invoke-Control 'one matching tracker among the 37 in the draft' { Tracker-Row $origin }
    Invoke-Button 'Usar como principal'
    if ($CapturePrimary) { [void][SmokeWindow]::MoveWindow($windowHandle, 35, 35, 685, 305, $true) }
    $null = Wait-Until 'filtered tracker now marked as primary' {
        (Get-UiDescription $windowHandle $origin) -ceq 'Puesto 1 de 37 · Principal' -and
            (Field-Value 'Buscar un tracker') -ceq $primary.Host
    }
    Check-Redaction
    if ($CapturePrimary) {
        $bitmap = Get-WindowBitmap
        try { $bitmap.Save((Join-Path $Work 'primary.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $bitmap.Dispose() }
    }
    Close-Editor 'Guardar'
}

function Check-Editor {
    Phase 'Add a batch, then cancel'
    Open-Editor
    Wait-Rows $origins[0..0]
    Add-Trackers
    Close-Editor 'Cancelar'
    [IO.File]::WriteAllText((Join-Path $Work 'cancelled'), '')
    $null = Wait-Until 'original persisted session checked after cancelling' {
        Test-Path -LiteralPath (Join-Path $Work 'checked')
    }

    Phase 'Add a batch, reorder and save'
    Open-Editor
    Wait-Rows $origins[0..0]
    Add-Trackers
    Invoke-Control 'final UDP tracker' { Tracker-Row $origins[2] }
    Invoke-Button 'Subir un puesto'
    $ordered = $origins[0,2,1]
    Check-FullText $urls[0,2,1]
    Close-Editor 'Guardar'

    Phase 'Reopen, filter and inspect the saved order'
    Open-Editor
    Wait-Rows $ordered
    $search = Edit-Field 'Buscar un tracker'
    $search.SetFocus()
    $null = Wait-Until 'tracker search focused' { (Edit-Field 'Buscar un tracker').Current.HasKeyboardFocus }
    [TrackerText]::Type($windowHandle, 'costa')
    Wait-Rows $origins[2..2]
    $search = Edit-Field 'Buscar un tracker'
    $search.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).DocumentRange.Select()
    $null = Wait-Until 'whole search term selected' {
        $text = (Edit-Field 'Buscar un tracker').GetCurrentPattern([Windows.Automation.TextPattern]::Pattern)
        $text.GetSelection()[0].GetText(-1) -ceq 'costa'
    }
    [TrackerText]::Press($windowHandle, 0x2e)
    Wait-Rows $ordered
    Invoke-Control 'saved UDP tracker' { Tracker-Row $origins[2] }
    $null = Wait-Until 'middle tracker can move in either direction' {
        (Named 'Subir un puesto').Current.IsEnabled -and (Named 'Bajar un puesto').Current.IsEnabled
    }
    if ($Capture) {
        $bitmap = Get-WindowBitmap
        try { $bitmap.Save((Join-Path $Work 'trackers.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $bitmap.Dispose() }
    }
    Check-FullText $urls[0,2,1]
    Wait-Rows $ordered
    Close-Editor 'Cancelar'
}

$code = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'private library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    Invoke-Button 'Atlas del norte'
    Invoke-Button 'Trackers'
    if ($Duplicates -or $History) {
        . (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
        . (Join-Path $PSScriptRoot 'smoke_windows_tracker_duplicates.ps1')
        if ($History) { Check-TrackerHistory } else { Check-Duplicates }
    } elseif ($Retry -or $ToolbarLayout) {
        . (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
        . (Join-Path $PSScriptRoot 'smoke_windows_tracker_failures.ps1')
        . (Join-Path $PSScriptRoot 'smoke_windows_tracker_retry.ps1')
        Check-TrackerRetry
    } elseif ($Failures) {
        . (Join-Path $PSScriptRoot 'smoke_windows_tracker_failures.ps1')
        Check-Failures
    } elseif ($Counts) { Check-ReportOrder } elseif ($CorrectLines) { Check-Corrections } else { Check-Editor }
    if (-not [SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'The private library did not exit normally'
    }
    $code = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        if (($Duplicates -or $History) -and $Capture) {
            try { Capture-TrackerFrame 'failed-state' } catch {}
        }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $code
