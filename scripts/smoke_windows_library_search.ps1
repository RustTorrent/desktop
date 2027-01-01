# Also dot-sourced by the file inspector worker. Keep its application, work and capture variables intact.
param([string]$SearchApplication, [string]$SearchDirectory, [switch]$SaveSearchFrames)

function Focus-SearchSource([string]$label, [switch]$Transfer) {
    $lookup = { if ($Transfer) { Transfer-Row $label } else { Named $label -Actionable } }
    $node = Wait-Until "source for Find: $label" $lookup
    $node.SetFocus()
    $null = Wait-Until "keyboard focus on $label" { (& $lookup).Current.HasKeyboardFocus }
}

function Confirm-Find([string]$field, [string]$query, [switch]$F3) {
    $findVirtualKey = if ($F3) { 0x72 } else { 0x46 }
    $modifier = if ($F3) { 0 } else { 17 }
    Invoke-Modified $modifier -Activate {
        [TrackerText]::Press($windowHandle, $findVirtualKey)
        $null = Wait-Until "one shortcut focuses '$field' and selects '$query'" {
            $node = Named $field
            if (-not $node -or -not $node.Current.HasKeyboardFocus) { return $false }
            if ($node.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -cne $query) { return $false }
            if (-not $query) { return $true }
            $selection = $node.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).GetSelection()
            $selection.Count -eq 1 -and $selection[0].GetText(-1) -ceq $query
        }
    }
}

function Write-FocusedQuery([string]$label, [string]$text) {
    [TrackerText]::Type($windowHandle, $text)
    $null = Wait-Until "input goes to '$label'" {
        $node = Named $label
        $node.Current.HasKeyboardFocus -and $node.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq $text
    }
}

function Save-SearchWindow([string]$file) {
    $frame = Get-WindowBitmap
    try { $frame.Save((Join-Path $Work $file), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Test-LibrarySearch {
    $library = 'Buscar transferencia'
    $files = 'Buscar en el torrent'
    $first = 'Cartas de costa'
    $second = 'Cartas del rio'
    $null = Wait-Until 'two distinct transfers in the library' { (Transfer-Row $first) -and (Transfer-Row $second) }
    # This desktop stays off screen. Deliver the native activation notifications
    # before moving UIA focus or testing a key, just as in the file-row smoke.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    Invoke-Control $first { Transfer-Row $first }
    $null = Wait-Until 'first manifest is loaded' { Named 'Hojas' -Actionable }
    Focus-SearchSource $first -Transfer
    Confirm-Find $library ''
    Write-FocusedQuery $library 'Cartas'
    Focus-SearchSource 'Notas.txt'
    Confirm-Find $files ''
    Write-FocusedQuery $files 'plano'
    $null = Wait-Until 'four file matches and both transfers still visible' {
        (Named 'Torrent completo · 4 coincidencias') -and (Transfer-Row $first) -and (Transfer-Row $second)
    }
    Focus-SearchSource $partial
    Confirm-Find $files 'plano'
    if ($Capture) { Save-SearchWindow 'file-sort.png' }
    Confirm-Find $library 'Cartas' -F3
    Write-FocusedQuery $library 'rio'
    $null = Wait-Until 'only the river transfer in the library' { (Transfer-Row $second) -and -not (Transfer-Row $first) }
    [void][SmokeWindow]::MoveWindow($windowHandle, 34, 30, 681, 710, $true)
    Invoke-Control $second { Transfer-Row $second }
    Focus-SearchSource $second -Transfer
    Confirm-Find $library 'rio'
    $null = Wait-Until 'second manifest contains the other Notas.txt' {
        (Named 'Notas.txt' -Actionable) -and -not (Named $partial -Actionable)
    }
    Focus-SearchSource 'Notas.txt'
    Confirm-Find $files ''
    Write-FocusedQuery $files 'Notas'
    Invoke-Button 'Trackers'
    $null = Wait-Until 'two tracker addresses are visible for the river transfer' {
        @((Controls) | Where-Object { $_.Current.Name -match '^Tracker http://127\.0\.0\.1:2740[12]' }).Count -eq 2
    }
    Focus-SearchSource 'Editar trackers…'
    Confirm-Find 'Buscar un tracker' ''
    Write-FocusedQuery 'Buscar un tracker' '27402'
    $null = Wait-Until 'only the tracker on the searched port remains' {
        $endpoints = @((Controls) | Where-Object { $_.Current.Name -match '^Tracker http://127\.0\.0\.1:2740[12]' })
        $endpoints.Count -eq 1 -and $endpoints[0].Current.Name -like '*:27402*'
    }
    Confirm-Find 'Buscar un tracker' '27402'
    if ($CaptureCompact) { Save-SearchWindow 'file-sort-compact.png' }
    Confirm-Find $library 'rio' -F3
    Invoke-Button 'Cerrar detalle'
    Confirm-Find $library 'rio'
    Invoke-Button 'Ajustes'
    Focus-SearchSource 'Cancelar'
    Confirm-Find 'Buscar un ajuste' ''
    Write-FocusedQuery 'Buscar un ajuste' 'inicio'
    Confirm-Find 'Buscar un ajuste' 'inicio'
    Invoke-Button 'Cancelar'
}

# The file inspector uses only the functions above.
if ($MyInvocation.InvocationName -eq '.') { return }

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$Work = $SearchDirectory
$fixture = Get-Content -Raw -LiteralPath (Join-Path $Work 'search.json') -Encoding UTF8 | ConvertFrom-Json
$labels = $fixture.labels
$queries = $fixture.queries
$names = @($fixture.rows | ForEach-Object { $_.name })
$windowHandle = [IntPtr]::Zero
$app = $null

function Save-SearchFrame([string]$name) {
    if (-not $SaveSearchFrames) { return }
    Start-Sleep -Milliseconds 270
    $bitmap = Get-WindowBitmap -IncludeCaption
    try { $bitmap.Save((Join-Path $Work "search-$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $bitmap.Dispose() }
}

function Confirm-Results([string]$query, [int[]]$expected, [int[]]$selected) {
    $status = if ($selected.Count -gt 1) {
        $labels.selected -f $selected.Count
    } elseif ($query -or $expected.Count -ne $names.Count) {
        $labels.showing -f $expected.Count, $names.Count
    } else {
        $labels.total -f $names.Count
    }
    $null = Wait-Until "rows [$expected] selected [$selected] and footer '$status' for '$query'" {
        $field = Named $labels.search -Actionable
        if (-not $field -or $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -cne $query) {
            return $false
        }
        $visible = @()
        $footer = $false
        foreach ($node in (Controls)) {
            $name = Label $node
            if ($name -ceq $status) {
                $bounds = $node.Current.BoundingRectangle
                $origin = [SmokeWindow+Point]::new()
                $size = [SmokeWindow+Rect]::new()
                if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$size) -or
                    -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing footer bounds' }
                $bottom = $origin.Y + $size.Bottom
                $footer = -not $bounds.IsEmpty -and $bounds.Left -ge $origin.X -and
                    $bounds.Right -le $origin.X + $size.Right -and $bounds.Bottom -le $bottom -and
                    $bounds.Top -ge $bottom - 2 * $bounds.Height
                continue
            }
            $index = [Array]::IndexOf($names, $name)
            if ($index -lt 0 -or -not $node.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsTogglePatternAvailableProperty)) {
                continue
            }
            $visible += $index
            if ($null -ne $selected) {
                $mark = $node.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty)
                if (($mark -eq [Windows.Automation.ToggleState]::On) -ne ($index -in $selected)) { return $false }
            }
        }
        $footer -and $visible.Count -eq $expected.Count -and @($expected | Where-Object { $_ -notin $visible }).Count -eq 0
    }
}

function Activate-SearchWindow {
    # The hidden desktop can report UIA focus on an inactive window.
    # Deliver the same activation sequence as the transfer menu worker.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr](-1))
    [void][SmokeWindow]::PostMessage($windowHandle, 6, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
}

function Test-ResultFocus($row, [int]$width, [string]$stage) {
    # AccessKit can keep its focused node while the desktop deactivates the
    # window. The selected stripe and both focus edges use the same accent.
    $origin = [SmokeWindow+Rect]::new()
    $rect = $row.Current.BoundingRectangle
    if ($rect.IsEmpty -or -not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$origin)) { return $false }
    $image = Get-WindowBitmap -IncludeCaption
    try {
        $x = [int]($rect.Left - $origin.Left)
        $y = [int]($rect.Top - $origin.Top)
        $stripe = $image.GetPixel($x + 1, $y + [int]($rect.Height / 2))
        if ($stripe.R - $stripe.G -lt 55) { return $false }
        $ink = $stripe.ToArgb()
        foreach ($edge in $y, ($y + [int]$rect.Height - 1)) {
            $line = $false
            foreach ($dy in -1, 0, 1) {
                $a = $image.GetPixel($x + [int]($rect.Width / 3), $edge + $dy)
                $b = $image.GetPixel($x + [int](2 * $rect.Width / 3), $edge + $dy)
                if ($a.ToArgb() -eq $ink -and $b.ToArgb() -eq $ink) { $line = $true; break }
            }
            if (-not $line) { return $false }
        }
        if ($SaveSearchFrames) {
            $image.Save((Join-Path $Work "search-$width-${stage}down.png"), [Drawing.Imaging.ImageFormat]::Png)
        }
        return $true
    } finally { $image.Dispose() }
}

function Enter-SearchResults([int]$width, [string]$query, [int[]]$group, [string]$stage = '') {
    $keyboard = [SelectionModifier]::new($windowHandle, $app.Id, 0, $false)
    try {
        [void]$keyboard.Activate()
        Activate-SearchWindow
        $null = Wait-Until 'search editor focused before Down' { (Named $labels.search -Actionable).Current.HasKeyboardFocus }
        # Send the extended arrow key once. The app must move focus itself.
        $bits = 0x01000001 -bor ([SmokeWindow]::MapVirtualKey(0x28, 0) -shl 16)
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]0x28, [IntPtr]$bits) -or
            -not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]0x28, [IntPtr]($bits -bor 0xc0000000))) {
            throw 'Unable to send Down to search'
        }
        Confirm-Results $query $group @($group[0])
        # Opening the inspector can move keyboard focus after UIA reports
        # the new row. Wait for its painted focus edges to settle.
        $sampled = @{ Bounds = $null }
        $null = Wait-Until 'Down focuses the first match and opens its inspector' {
            $previous = $sampled.Bounds
            $sampled.Bounds = $null
            $row = Transfer-Row $names[$group[0]]
            if (-not ($row -and $row.Current.HasKeyboardFocus -and (Named $labels.files -Actionable))) { return $false }
            if (Test-ResultFocus $row $width $stage) {
                $sampled.Bounds = $row.Current.BoundingRectangle
                return $sampled.Bounds.Equals($previous)
            }
            # Re-activate the private *window* only. Never move row focus or
            # send a second Down key to satisfy the assertion.
            Activate-SearchWindow
            return $false
        }
        # Keep Ctrl down until the application handles the queued key.
        # The off-screen desktop may deactivate between the two gestures.
        $keyboard.HoldControl()
        Activate-SearchWindow
        $bits = 1 -bor ([SmokeWindow]::MapVirtualKey(0x41, 0) -shl 16)
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]0x41, [IntPtr]$bits) -or
            -not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]0x41, [IntPtr]($bits -bor 0xc0000000))) {
            throw 'Unable to send Ctrl+A to the library'
        }
        Confirm-Results $query $group $group
        Save-SearchFrame "$width-${stage}group"
    } catch {
        Save-SearchFrame "$width-${stage}keyboard-failure"
        throw
    } finally {
        $keyboard.Dispose()
    }
}

function Set-TransferQuery([string]$previous, [string]$next, [int[]]$expected) {
    Confirm-Find $labels.search $previous -F3
    Write-FocusedQuery $labels.search $next
    Confirm-Results $next $expected
}

function Set-AccessibleQuery([string]$previous, [string]$inputText) {
    # Desktops in the same window station share a clipboard. Exercise the
    # real UIA bridge with a single replacement, leaving that clipboard alone.
    Confirm-Find $labels.search $previous -F3
    $field = Named $labels.search -Actionable
    $writer = $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
    if ($writer.Current.IsReadOnly) { throw 'Library search must accept a UIA replacement' }
    $writer.SetValue($inputText)
}

function Test-IdentityQuery([int]$width) {
    Set-TransferQuery $queries.digest $queries.pair @(2, 4)
    Save-SearchFrame "$width-hashes"
    Set-AccessibleQuery $queries.pair $queries.magnet
    Confirm-Results $queries.canonical @(1)
    Save-SearchFrame "$width-magnet"
    Set-AccessibleQuery $queries.canonical $queries.batch
    Confirm-Results $queries.batchHashes @(1, 3)
    Set-AccessibleQuery $queries.batchHashes $queries.conflict
    # The selection was complete on entry. Require another input update
    # before trusting an unchanged value after the invalid replacement.
    $field = Named $labels.search -Actionable
    $caret = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern).DocumentRange
    $caret.MoveEndpointByRange([Windows.Automation.Text.TextPatternRangeEndpoint]::Start, $caret,
                               [Windows.Automation.Text.TextPatternRangeEndpoint]::End)
    $caret.Select()
    $null = Wait-Until 'selection collapses at the end of the previous query' {
        $field = Named $labels.search -Actionable
        $text = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern)
        $selection = $text.GetSelection()
        $selection.Count -eq 1 -and $selection[0].GetText(-1) -ceq '' -and
            $selection[0].CompareEndpoints([Windows.Automation.Text.TextPatternRangeEndpoint]::End,
                $text.DocumentRange, [Windows.Automation.Text.TextPatternRangeEndpoint]::End) -eq 0
    }
    Confirm-Results $queries.batchHashes @(1, 3)
    Enter-SearchResults $width $queries.batchHashes @(1, 3) 'batch-'
}

function Set-LibrarySize([int]$width, [int]$height) {
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Missing manager bounds' }
    $w = $width + $outer.Right - $outer.Left - $client.Right
    $h = $height + $outer.Bottom - $outer.Top - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 32, 30, $w, $h, $true)) { throw 'Cannot resize the library' }
    $null = Wait-Until "$width x $height library" {
        [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -and
            $client.Right -eq $width -and $client.Bottom -eq $height
    }
}

function Test-TransferQuery([int]$width, [int]$height) {
    Set-LibrarySize $width $height
    $allRows = 0..($names.Count - 1)
    Confirm-Results '' $allRows
    Focus-SearchSource $names[0] -Transfer
    Set-TransferQuery '' $queries.local @(1)
    Save-SearchFrame "$width-name"
    Set-TransferQuery $queries.local $queries.mixed @(1)
    Set-TransferQuery $queries.mixed $queries.category @(1, 2)
    Set-TransferQuery $queries.category $queries.combined @(1)
    Save-SearchFrame "$width-category"
    Set-TransferQuery $queries.combined $queries.prefix @(3)
    Set-TransferQuery $queries.prefix $queries.digest @(3)
    Save-SearchFrame "$width-hash"
    [TrackerText]::Press($windowHandle, 0x1b)
    $null = Wait-Until 'Escape leaves the search editor' { -not (Named $labels.search -Actionable).Current.HasKeyboardFocus }
    Confirm-Results $queries.digest @(3)
    Set-TransferQuery $queries.digest $queries.original @(0, 1)
    Enter-SearchResults $width $queries.original @(0, 1)
    Invoke-Button $labels.clear
    # The compact inspector may leave only two rows in view. Reveal every row
    # before checking that hidden transfers stayed out of the group.
    if ($width -lt 1120) { Set-LibrarySize 1120 720 }
    Confirm-Results '' $allRows @(0, 1)
    if ($width -eq 1120) { Save-SearchFrame "$width-cleared" }
    Set-TransferQuery '' $queries.digest @(3)
    Set-LibrarySize $width $height
    Test-IdentityQuery $width
    Invoke-Button $labels.clear
    if ($width -lt 1120) { Set-LibrarySize 1120 720 }
    Confirm-Results '' $allRows @(1, 3)
    Set-TransferQuery '' $queries.pair @(2, 4)
    Invoke-Button $labels.clear
    Confirm-Results '' $allRows @()
    Set-LibrarySize $width $height
    Set-TransferQuery '' $queries.noMatch @()
    $null = Wait-Until 'show all transfers action' { Named $labels.showAll -Actionable }
    Save-SearchFrame "$width-empty"
    Invoke-Button $labels.showAll
    Confirm-Results '' $allRows @()
    if ($width -eq 1120) {
        # Search outside the sidebar category. Widening the scope must keep the query.
        Invoke-Button $queries.scope
        Confirm-Results '' @(1, 2) @()
        Set-TransferQuery '' $queries.prefix @()
        $expand = $labels.everywhere -f 1
        $null = Wait-Until 'match outside this category' { Named $expand -Actionable }
        Save-SearchFrame "$width-outside"
        Invoke-Button $expand
        Confirm-Results $queries.prefix @(3) @()
        Save-SearchFrame "$width-expanded"
        Invoke-Button $labels.clear
        Confirm-Results '' $allRows @()
    }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new($SearchApplication)
    $start.WorkingDirectory = Split-Path -LiteralPath $SearchApplication
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'private library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    Test-TransferQuery 1120 720
    Test-TransferQuery 680 470
    if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'Library failed to close' }
} catch {
    $message = ($_ | Out-String) + $_.ScriptStackTrace
    try { if ($app -and -not $app.HasExited) { Save-SearchFrame 'failure' } } catch {}
    $message | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
