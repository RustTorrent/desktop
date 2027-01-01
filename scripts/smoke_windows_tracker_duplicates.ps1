# Sourced by the native tracker smoke on its temporary desktop.
$trackerLabels = [Collections.Generic.Dictionary[string,string]]::new()
foreach ($pair in (Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'translations.json') | ConvertFrom-Json)) {
    $trackerLabels[$pair[0]] = $pair[1]
}
function Tr($source) {
    if ($trackerLabels.ContainsKey($source)) { return $trackerLabels[$source] }
    return $source
}

function Capture-TrackerFrame($name) {
    if (-not $Capture) { return }
    # UI Automation updates before the compositor on the unshown desktop.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]0x00050009)
    Start-Sleep -Milliseconds 300
    $bitmap = Get-WindowBitmap -IncludeCaption
    try {
        $bitmap.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        if ($name -in 'attached-review', 'detached-review') {
            $frame = [SmokeWindow+Rect]::new()
            if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Missing tracker window' }
            $address = (Edit-Field (Tr 'Direcciones de trackers')).Current.BoundingRectangle
            $notice = (Named (Tr 'Quitar repetidos') -Actionable).Current.BoundingRectangle
            $apply = (Named (Tr 'Aplicar a la lista') -Actionable).Current.BoundingRectangle
            $crop = [Drawing.Rectangle]::FromLTRB([int]$apply.Left - $frame.Left - 5,
                [int]$notice.Top - $frame.Top - 4, [int]$notice.Right - $frame.Left + 5,
                [int]$apply.Bottom - $frame.Top + 4)
            if (-not $address.IsEmpty -and $crop.Width -gt 20 -and $crop.Height -gt 20) {
                $detail = $bitmap.Clone($crop, $bitmap.PixelFormat)
                try { $detail.Save((Join-Path $Work "$name-detail.png"), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $detail.Dispose() }
            }
        }
    }
    finally { $bitmap.Dispose() }
}

function Enter-TrackerLines($caption, $lines) {
    $field = Wait-Until 'empty tracker address field' { Edit-Field $caption }
    $field.SetFocus()
    $null = Wait-Until 'tracker field ready for typing' { (Edit-Field $caption).Current.HasKeyboardFocus }
    if ($DisposableClipboard) {
        Add-Type -AssemblyName System.Windows.Forms
        [Windows.Forms.Clipboard]::SetText(($lines -join [Environment]::NewLine))
        Invoke-Modified 17 {
            [SelectionModifier]::ModifierEvent($windowHandle, 0x56, $true)
            [SelectionModifier]::ModifierEvent($windowHandle, 0x56, $false)
            $null = Wait-Until 'the complete CRLF draft was pasted' { (Field-Value $caption) -ceq ($lines -join "`n") }
        }
        return
    }
    # Exercise the same multiline field without touching the interactive station's clipboard.
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($i) { [TrackerText]::Press($windowHandle, 13) }
        $prefix = if ($i) { ($lines[0..($i-1)] -join "`n") + "`n" } else { '' }
        $null = Wait-Until "beginning of fixture line $($i+1)" { (Field-Value $caption) -ceq $prefix }
        # Winit collects consecutive WM_CHAR messages belonging to one key. Use
        # short runs rather than placing a complete URL under a single virtual key.
        for ($at = 0; $at -lt $lines[$i].Length; $at += 8) {
            $chunk = $lines[$i].Substring($at, [Math]::Min(8, $lines[$i].Length - $at))
            [TrackerText]::Type($windowHandle, $chunk)
            $prefix += $chunk
            $null = Wait-Until "multiline tracker input at line $($i+1), column $($at+1)" {
                (Field-Value $caption) -ceq $prefix
            }
        }
    }
}

function Start-TrackerReview($caption) {
    $null = Wait-Until 'review offered before any save or apply' { Named (Tr 'Revisar cambios') }
    $field = Edit-Field $caption
    $field.SetFocus()
    $range = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).DocumentRange
    $range.MoveEndpointByRange([Windows.Automation.Text.TextPatternRangeEndpoint]::End, $range,
                               [Windows.Automation.Text.TextPatternRangeEndpoint]::Start)
    $range.Select()
    [TrackerText]::Press($windowHandle, 0x77)
}

function Get-TrackerFooterLayout {
    $frame = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing native tracker window bounds' }
    $layout = [ordered]@{clientBottom=$origin.Y-$frame.Top+$client.Bottom; fits=$true}
    foreach ($caption in 'Aplicar a la lista', 'Volver a la lista', 'Acoplar diálogo a la biblioteca', 'Cancelar', 'Guardar') {
        $button = Named (Tr $caption) -Actionable
        if (-not $button) { $layout.fits = $false; continue }
        $r = $button.Current.BoundingRectangle
        $layout[$caption] = @{x=$r.Left-$frame.Left; right=$r.Right-$frame.Left; y=$r.Top-$frame.Top; bottom=$r.Bottom-$frame.Top; height=$r.Height}
        if ($r.IsEmpty -or $r.Height -lt 20 -or $r.Width -lt 25 -or $r.Left -lt $origin.X -or
            $r.Right -gt $origin.X+$client.Right -or $r.Top -lt $origin.Y -or $r.Bottom -gt $origin.Y+$client.Bottom-4) {
            $layout.fits = $false
        }
    }
    if ($layout.fits) {
        $dock = $layout['Acoplar diálogo a la biblioteca']
        $cancel = $layout['Cancelar']
        $save = $layout['Guardar']
        $layout.fits = $layout['Aplicar a la lista'].bottom -le $save.y -and $dock.right -lt $cancel.x -and
                       $cancel.right -lt $save.x -and [Math]::Abs($dock.y - $save.y) -le 2
    }
    return $layout
}

function Check-TrackerFooter($stage) {
    try {
        $layout = Wait-Until 'review actions and fixed footer fit the detached window' {
            $reading = Get-TrackerFooterLayout
            if ($reading.fits) { return $reading }
        }
    } finally {
        if ($Capture) {
            if (-not $layout) { $layout = Get-TrackerFooterLayout }
            $field = Edit-Field (Tr 'Direcciones de trackers')
            $frame = [SmokeWindow+Rect]::new()
            if ($field -and [SmokeWindow]::GetWindowRect($windowHandle,[ref]$frame)) {
                $selection = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()
                if ($selection.Count) {
                    $layout.selection = @($selection[0].GetBoundingRectangles() | ForEach-Object {
                        @{y=$_.Top-$frame.Top; bottom=$_.Bottom-$frame.Top}
                    })
                }
            }
            $layout | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $Work "bounds-$stage.json")
        }
    }
}

# A private desktop has no real pointer. As in the file navigation smoke,
# post a fresh move, press and release without handing control back to
# PowerShell between them, where Windows can deliver WM_MOUSELEAVE.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class TrackerPointer {
    [DllImport("user32.dll", SetLastError = true)]
    static extern bool PostMessage(IntPtr window, int message, IntPtr parameter, IntPtr point);
    public static void Click(IntPtr window, IntPtr point) {
        if (!PostMessage(window, 0x200, IntPtr.Zero, IntPtr.Add(point, 1)) ||
            !PostMessage(window, 0x200, IntPtr.Zero, point) ||
            !PostMessage(window, 0x201, (IntPtr)1, point) ||
            !PostMessage(window, 0x202, IntPtr.Zero, point)) throw new Win32Exception();
    }
}
'@

function Click-TrackerControl([string]$caption) {
    $button = Wait-Until "$caption ready for a pointer click" {
        $node = Named $caption -Actionable
        if ($node -and $node.Current.IsEnabled) { $node }
    }
    $rect = $button.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    $frame = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Missing tracker window origin' }
    $x = [int]($rect.Left + $rect.Width / 2 - $origin.X)
    $y = [int]($rect.Top + $rect.Height / 2 - $origin.Y)
    $px = [int]($rect.Left - $frame.Left + $rect.Width / 2)
    $py = [int]($rect.Top - $frame.Top + 4)
    $picture = Get-WindowBitmap -IncludeCaption
    try { $resting = $picture.GetPixel($px,$py).ToArgb() } finally { $picture.Dispose() }
    # A hidden desktop can receive WM_MOUSELEAVE from Windows while its input
    # queue is idle. Deliver the click while the native frame shows the hover.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt 9) {
        $x = $x -bxor 1
        $point = [IntPtr](($y -shl 16) -bor ($x -band 65535))
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, $point)
        Start-Sleep -Milliseconds 12
        $picture = Get-WindowBitmap -IncludeCaption
        try { $hovered = $picture.GetPixel($px,$py).ToArgb() -ne $resting } finally { $picture.Dispose() }
        if (-not $hovered) { continue }
        [TrackerPointer]::Click($windowHandle, $point)
        # A second click could undo another change or clear a selection.
        return
    }
    throw "$caption did not respond to a pointer over its painted hit target"
}

function Detach-TrackerEditor($title) {
    Invoke-Button (Tr 'Separar diálogo en una ventana')
    $script:windowHandle = Wait-Until 'detached tracker editor' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
}

function Check-UnsavedTrackers($stage) {
    [IO.File]::WriteAllText((Join-Path $Work $stage), '')
    $null = Wait-Until "the persisted session is unchanged after $stage" {
        Test-Path -LiteralPath (Join-Path $Work "$stage-checked")
    }
}

function Check-HistoryBounds([switch]$Measure, $Compare) {
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing tracker editor bounds' }
    $field = (Edit-Field $searchLabel).Current.BoundingRectangle
    $layout = [ordered]@{}
    $layout[$searchLabel] = $field
    $previous = $field.Right
    foreach ($caption in $undoLabel, $redoLabel, (Tr 'Texto completo…')) {
        $rect = (Named $caption -Actionable).Current.BoundingRectangle
        if ($rect.IsEmpty -or $rect.Left -lt $previous -or $rect.Right -gt $origin.X+$client.Right -or
            [Math]::Abs($rect.Height - 32) -gt 1 -or [Math]::Abs($rect.Top - $field.Top) -gt 1 -or
            ($caption -ne (Tr 'Texto completo…') -and [Math]::Abs($rect.Width - 32) -gt 1)) {
            throw "Tracker history toolbar misaligned at $caption"
        }
        $layout[$caption] = $rect
        $previous = $rect.Right
    }
    $cancel = (Named (Tr 'Cancelar') -Actionable).Current.BoundingRectangle
    $save = (Named (Tr 'Guardar') -Actionable).Current.BoundingRectangle
    if ($cancel.IsEmpty -or $save.IsEmpty -or $cancel.Left -lt $origin.X -or $cancel.Right -ge $save.Left -or
        $save.Right -gt $origin.X+$client.Right -or $save.Bottom -gt $origin.Y+$client.Bottom -or
        [Math]::Abs($cancel.Top - $save.Top) -gt 1 -or [Math]::Abs($cancel.Bottom - $save.Bottom) -gt 1) {
        throw 'Tracker history footer is clipped or misaligned'
    }
    if ($Measure -or $Compare) {
        foreach ($caption in (Tr 'Añadir trackers'), (Tr 'Usar como principal')) {
            $layout[$caption] = (Named $caption -Actionable).Current.BoundingRectangle
        }
        $layout[(Tr 'Cancelar')] = $cancel
        $layout[(Tr 'Guardar')] = $save
    }
    if ($Measure) { return $layout }
    if ($Compare) {
        foreach ($caption in $Compare.Keys) {
            $before = $Compare[$caption]
            $after = $layout[$caption]
            foreach ($edge in 'Left', 'Top', 'Right', 'Bottom') {
                if ($after.IsEmpty -or $before.IsEmpty -or [Math]::Abs($before.$edge - $after.$edge) -gt 1) {
                    throw "Tracker command '$caption' moved at $edge from $before to $after"
                }
            }
        }
    }
}

function Wait-TrackerHistory([int[]]$order, [bool]$canUndo, [bool]$canRedo, [bool]$dirty, [string]$query = '') {
    $null = Wait-Until "tracker order $order with filter '$query', undo=$canUndo redo=$canRedo save=$dirty" {
        $undo = Named $undoLabel -Actionable
        $redo = Named $redoLabel -Actionable
        $save = Named (Tr 'Guardar') -Actionable
        if (-not $undo -or -not $redo -or -not $save -or $undo.Current.IsEnabled -ne $canUndo -or
            $redo.Current.IsEnabled -ne $canRedo -or $save.Current.IsEnabled -ne $dirty -or
            (Field-Value $searchLabel) -cne $query) { return $false }
        $last = $undo.Current.BoundingRectangle.Bottom
        foreach ($i in 0..($order.Count-1)) {
            $endpoint = $origins[$order[$i]]
            if ($query -and -not $endpoint.Contains($query)) { continue }
            $row = Tracker-Row $endpoint
            if (-not $row) { return $false }
            $rect = $row.Current.BoundingRectangle
            if ($rect.IsEmpty -or $rect.Top -lt $last -or $rect.Bottom -gt $save.Current.BoundingRectangle.Top) {
                return $false
            }
            $last = $rect.Bottom
            $position = (Tr 'Puesto {0} de {1}') -f ($i+1), $order.Count
            if ($i -eq 0) { $position += ' · ' + (Tr 'Principal') }
            if ((Get-UiDescription $windowHandle $endpoint -Focusable) -cne $position) { return $false }
        }
        foreach ($i in 0..($origins.Count-1)) {
            if (($i -notin $order -or ($query -and -not $origins[$i].Contains($query))) -and
                (Tracker-Row $origins[$i])) { return $false }
        }
        return $true
    }
    Check-Redaction
    Check-HistoryBounds
}

function Focus-TrackerRow([int]$index) {
    # Setting accessibility focus can precede the row's selection by a frame.
    # Activate the actual row and wait for its commands before sending keys.
    Invoke-Control "select tracker row $index" { Tracker-Row $origins[$index] }
    $null = Wait-Until "focused tracker row $index with the expected commands" {
        if (-not (Tracker-Row $origins[$index]).Current.HasKeyboardFocus -or
            -not (Named (Tr 'Usar como principal') -Actionable).Current.IsEnabled) { return $false }
        $index -ne 1 -or ((Named (Tr 'Subir un puesto') -Actionable).Current.IsEnabled -and
                          (Named (Tr 'Bajar un puesto') -Actionable).Current.IsEnabled)
    }
}

function Invoke-HistoryShortcut([int]$letter, [scriptblock]$verify) {
    Invoke-Modified 17 {
        [SelectionModifier]::ModifierEvent($windowHandle, $letter, $true)
        [SelectionModifier]::ModifierEvent($windowHandle, $letter, $false)
        & $verify
    }
}

function Enter-TrackerFilter($text) {
    (Edit-Field $searchLabel).SetFocus()
    $null = Wait-Until 'tracker search has keyboard focus' { (Edit-Field $searchLabel).Current.HasKeyboardFocus }
    [TrackerText]::Type($windowHandle, $text)
}

function Check-TrackerHistory {
    $undoLabel = Tr 'Deshacer cambio de trackers'
    $redoLabel = Tr 'Rehacer cambio de trackers'
    $searchLabel = Tr 'Buscar un tracker'
    $title = (Tr 'Editar trackers') + ' · Atlas del norte · RustTorrent'
    $original = @(0,1,2)
    $removed = @(0,2)
    $promoted = @(2,0,1)
    $query = 'costa'
    [void][SmokeWindow]::MoveWindow($manager, 15, 15, 1120, 720, $true)
    Invoke-Button (Tr 'Editar trackers…')
    if ($Reopen) {
        Wait-TrackerHistory $promoted $false $false $false
        Capture-TrackerFrame 'history-reopened'
        Invoke-Button (Tr 'Cancelar')
        return
    }
    Wait-TrackerHistory $original $false $false $false
    Capture-TrackerFrame 'history-attached-initial'
    $attached = Check-HistoryBounds -Measure
    # UIA can report focus on the row before its window owns the private
    # desktop's keyboard queue. Keep that queue active through a single
    # extended Delete and the resulting change to the draft.
    Invoke-Modified 0 -Activate {
        Focus-TrackerRow 1
        [TrackerText]::Press($windowHandle, 0x2e)
        Wait-TrackerHistory $removed $true $false $true
    }
    Capture-TrackerFrame 'history-attached-removed'
    Check-HistoryBounds -Compare $attached
    Click-TrackerControl $undoLabel
    Wait-TrackerHistory $original $false $true $false
    Capture-TrackerFrame 'history-attached-restored'
    Check-HistoryBounds -Compare $attached
    Focus-TrackerRow 1
    Invoke-HistoryShortcut 0x59 { Wait-TrackerHistory $removed $true $false $true }
    Check-HistoryBounds -Compare $attached
    Check-UnsavedTrackers 'removed'
    Detach-TrackerEditor $title
    [void][SmokeWindow]::MoveWindow($windowHandle, 35, 35, 690, 440, $true)
    Wait-TrackerHistory $removed $true $false $true
    Capture-TrackerFrame 'history-detached-removed'
    $detached = Check-HistoryBounds -Measure

    # Search owns Ctrl+Z while focused. The next Ctrl+Z on a row must undo
    # the previous removal, including after the draft changed windows.
    Enter-TrackerFilter $query
    Wait-TrackerHistory $removed $true $false $true $query
    Invoke-HistoryShortcut 0x5a { Wait-TrackerHistory $removed $true $false $true }
    Focus-TrackerRow 2
    Invoke-HistoryShortcut 0x5a { Wait-TrackerHistory $original $false $true $false }
    Capture-TrackerFrame 'history-detached-restored'
    Check-HistoryBounds -Compare $detached

    # A new promotion drops the abandoned redo. The private primary marker
    # must use the position in the complete draft even under a filter.
    Enter-TrackerFilter $query
    Wait-TrackerHistory $original $false $true $false $query
    [void][SmokeWindow]::MoveWindow($windowHandle, 35, 35, 470, 345, $true)
    Focus-TrackerRow 2
    Invoke-Button (Tr 'Usar como principal')
    Wait-TrackerHistory $promoted $true $false $true $query
    Capture-TrackerFrame 'history-compact-primary'
    $compact = Check-HistoryBounds -Measure
    Click-TrackerControl $undoLabel
    Wait-TrackerHistory $original $false $true $false $query
    Capture-TrackerFrame 'history-compact-restored'
    Check-HistoryBounds -Compare $compact
    Click-TrackerControl $redoLabel
    Wait-TrackerHistory $promoted $true $false $true $query
    Check-HistoryBounds -Compare $compact
    Check-UnsavedTrackers 'promoted'
    Invoke-Button (Tr 'Guardar')
    $null = Wait-Until 'detached editor closes after explicit save' {
        [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero
    }
    $script:windowHandle = $manager
    $null = Wait-Until 'tracker inspector available again' { (Named (Tr 'Editar trackers…')).Current.IsEnabled }
    Check-Redaction
}

function Check-Duplicates {
    $case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'duplicates.json') | ConvertFrom-Json
    $caption = Tr 'Direcciones de trackers'
    $apply = Tr 'Aplicar a la lista'
    $clean = Tr 'Quitar repetidos'
    $full = Tr 'Lista completa de trackers'
    $source = $case.source -join "`n"
    $expected = $case.cleaned -join "`n"
    $duplicateReason = (Tr 'El tracker de la línea {0} ya está en la lista.') -f 1
    $badReason = (Tr 'Revisa la dirección del tracker en la línea {0}.') -f 3
    $title = (Tr 'Editar trackers') + ' · Atlas del norte · RustTorrent'
    Invoke-Button (Tr 'Editar trackers…')
    $null = Wait-Until 'attached tracker editor' { Named (Tr 'Añadir trackers') }
    Check-Redaction
    if ($Reopen) {
        Invoke-Button (Tr 'Texto completo…')
        $null = Wait-Until 'exact tracker order after restarting the app' { (Field-Value $full) -ceq ($case.saved -join "`n") }
        Invoke-Button (Tr 'Volver a la lista')
        Invoke-Button (Tr 'Añadir trackers')
        Enter-TrackerLines $caption @($case.existing)
        Start-TrackerReview $caption
        Invoke-Button $clean
        $null = Wait-Until 'all trackers already present and no empty submission' {
            (Named (Tr 'Todos estos trackers ya están en la transferencia.')) -and
            (Field-Value $caption) -ceq '' -and -not (Named $apply).Current.IsEnabled
        }
        Capture-TrackerFrame 'all-already-present'
        Detach-TrackerEditor $title
        (Wait-Until 'detached address field' { Edit-Field $caption }).SetFocus()
        $null = Wait-Until 'focus in the detached form' { (Edit-Field $caption).Current.HasKeyboardFocus }
        Invoke-Modified 17 {
            [SelectionModifier]::ModifierEvent($windowHandle, 0x5a, $true)
            [SelectionModifier]::ModifierEvent($windowHandle, 0x5a, $false)
            $null = Wait-Until 'undo after detaching restores the reviewed text' { (Field-Value $caption) -ceq $case.existing }
        }
        [void][SmokeWindow]::PostMessage($windowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
        $null = Wait-Until 'native X closes the detached editor with its uncommitted form' {
            [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero
        }
        $script:windowHandle = $manager
        Invoke-Button (Tr 'Editar trackers…')
        $null = Wait-Until 'no dirty draft after closing with the native X' {
            (Named (Tr 'Texto completo…')) -and -not (Named (Tr 'Guardar')).Current.IsEnabled
        }
        Invoke-Button (Tr 'Cerrar diálogo')
        $null = Wait-Until 'attached editor closed using its close button' { -not (Named (Tr 'Texto completo…')) }
        return
    }
    Invoke-Button (Tr 'Añadir trackers')
    Enter-TrackerLines $caption $case.source
    Capture-TrackerFrame 'unreviewed'
    Start-TrackerReview $caption
    Check-SelectedLine $caption $case.source[0] 1 $duplicateReason $apply
    if ((Field-Value $caption) -cne $source) { throw 'Review changed the original tracker draft' }
    Check-Redaction $caption
    Capture-TrackerFrame 'attached-review'
    Detach-TrackerEditor $title
    if ($Capture) {
        [void][SmokeWindow]::MoveWindow($windowHandle, 54, 36, 610, 396, $true)
        $null = Wait-Until 'review is still offered in the separate window' { Named $clean -Actionable }
        Capture-TrackerFrame 'detached-review'
    }
    [void][SmokeWindow]::MoveWindow($windowHandle, 90, 60, 390, 280, $true)
    $null = Wait-Until 'tracker window moved to compact bounds without losing its draft' {
        $rect = [SmokeWindow+Rect]::new()
        [SmokeWindow]::GetWindowRect($windowHandle, [ref]$rect) -and $rect.Left -eq 90 -and $rect.Top -eq 60 -and
            $rect.Right - $rect.Left -eq 390 -and $rect.Bottom - $rect.Top -eq 280 -and (Field-Value $caption) -ceq $source
    }
    Check-TrackerFooter 'review'
    Capture-TrackerFrame 'compact-review'
    $before = Get-TrackerFooterLayout
    $last = $case.source.Count
    $counter = Tr 'Error {0} de {1}'
    foreach ($step in 2..4) {
        Invoke-Button (Tr 'Error siguiente')
        $null = Wait-Until "review advanced to error $step" { Named ($counter -f $step,4) }
    }
    Check-SelectedLine $caption $case.source[-1] $last ((Tr 'El tracker de la línea {0} ya está en la lista.') -f $last) $apply
    $after = Get-TrackerFooterLayout
    if ($before['Guardar'].y -ne $after['Guardar'].y -or $before['Cancelar'].y -ne $after['Cancelar'].y) {
        throw 'Navigating to the final tracker line shifted the fixed footer'
    }
    Check-TrackerFooter 'last-error'
    Capture-TrackerFrame 'compact-last-error'
    foreach ($step in 3..1) {
        Invoke-Button (Tr 'Error anterior')
        $null = Wait-Until "review returned to error $step" { Named ($counter -f $step,4) }
    }
    Check-SelectedLine $caption $case.source[0] 1 $duplicateReason $apply
    Invoke-Button $clean
    try {
        $null = Wait-Until 'remove only canonical duplicates and preserve distinct queries, blank line and error' {
            (Field-Value $caption) -ceq $expected -and -not (Named $clean)
        }
    } catch {
        $actual = Field-Value $caption
        $same = 0
        while ($same -lt [Math]::Min($actual.Length,$expected.Length) -and $actual[$same] -ceq $expected[$same]) { $same++ }
        throw "After cleanup the field contained $($actual.Length) chars (expected $($expected.Length), first difference $same); cleanup visible: $([bool](Named $clean))"
    }
    Check-SelectedLine $caption $case.bad 3 $badReason $apply
    Check-TrackerFooter 'cleaned'
    Check-Redaction $caption
    Capture-TrackerFrame 'compact-cleaned'
    Check-UnsavedTrackers 'cleaned'
    Invoke-Modified 17 {
        [SelectionModifier]::ModifierEvent($windowHandle, 0x5a, $true)
        [SelectionModifier]::ModifierEvent($windowHandle, 0x5a, $false)
        $null = Wait-Until 'one Ctrl+Z restored the entire original multiline draft' { (Field-Value $caption) -ceq $source }
    }
    Start-TrackerReview $caption
    Check-SelectedLine $caption $case.source[0] 1 $duplicateReason $apply
    $button = Named $clean -Actionable
    $button.SetFocus()
    $null = Wait-Until 'keyboard focus on remove duplicates' { (Named $clean -Actionable).Current.HasKeyboardFocus }
    [TrackerText]::Press($windowHandle, 32)
    Check-SelectedLine $caption $case.bad 3 $badReason $apply
    [TrackerText]::Type($windowHandle, $case.fixed)
    $corrected = $expected.Replace($case.bad, $case.fixed)
    $null = Wait-Until 'typing changes only the identified invalid line' { (Field-Value $caption) -ceq $corrected }
    [TrackerText]::Press($windowHandle, 0x77)
    $null = Wait-Until 'corrected draft remains available to apply' { (Named (Tr 'Lista válida')) -and (Named $apply).Current.IsEnabled }
    Invoke-Button $apply
    $null = Wait-Until 'ordinary list contains the draft' { Named (Tr 'Texto completo…') }
    Check-Redaction
    Check-UnsavedTrackers 'applied'
    Capture-TrackerFrame 'compact-list'
    Invoke-Button (Tr 'Texto completo…')
    $complete = $case.saved -join "`n"
    $null = Wait-Until 'correct order before saving' { (Field-Value $full) -ceq $complete }
    $edit = Edit-Field $full
    $edit.SetFocus()
    $null = Wait-Until 'full list has keyboard focus' { (Edit-Field $full).Current.HasKeyboardFocus }
    $range = $edit.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).DocumentRange
    $range.MoveEndpointByRange([Windows.Automation.Text.TextPatternRangeEndpoint]::Start, $range,
                               [Windows.Automation.Text.TextPatternRangeEndpoint]::End)
    $range.Select()
    [TrackerText]::Press($windowHandle, 13)
    [TrackerText]::Type($windowHandle, $case.existing)
    $null = Wait-Until 'a duplicate was appended to the complete draft' { (Field-Value $full) -ceq ($complete + "`n" + $case.existing) }
    [TrackerText]::Press($windowHandle, 0x77)
    Click-TrackerControl $clean
    $null = Wait-Until 'cleaning full text keeps the first saved occurrence and both private query variants' {
        (Named (Tr 'Lista válida')) -and (Field-Value $full) -ceq ($complete + "`n")
    }
    Invoke-Button $apply
    $null = Wait-Until 'full draft reapplied to the list' { Named (Tr 'Texto completo…') }
    Check-Redaction
    Invoke-Button (Tr 'Guardar')
    $null = Wait-Until 'detached editor closes after save' { [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero }
    $script:windowHandle = $manager
    $null = Wait-Until 'manager available after saving' { (Named (Tr 'Editar trackers…')).Current.IsEnabled }
    Check-Redaction
}
