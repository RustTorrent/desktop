# UI worker for smoke_windows_transfer_selection.py, on its unshown desktop.
param([string]$Application, [string]$Work, [switch]$Capture, [ValidateSet('keep', 'delete')][string]$RemoveMode,
      [switch]$QueueOrder, [switch]$Preview, [switch]$RemovalScroll, [switch]$HoldSessionReader,
      [ValidateSet('es','en','fr')][string]$RemovalLayout, [ValidateSet('light','dark')][string]$Limits,
      [switch]$RetrySave)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$names = @('Atlas norte', 'Bruma sur', 'Costa este', 'Delta oeste')
$removalScenario = $RemoveMode -or $RemovalScroll -or $RemovalLayout
if ($removalScenario) {
    $removal = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'removal.json') | ConvertFrom-Json
    $names = $removal.names
}
if ($QueueOrder) {
    $names = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'queue-names.json') | ConvertFrom-Json
}

. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
if ($QueueOrder) { . (Join-Path $PSScriptRoot 'smoke_windows_transfer_queue_order.ps1') }
if ($Limits) { . (Join-Path $PSScriptRoot 'smoke_windows_group_limits.ps1') }
if ($removalScenario) { . (Join-Path $PSScriptRoot 'smoke_windows_group_removal.ps1') }
if ($RemovalLayout) { . (Join-Path $PSScriptRoot 'smoke_windows_removal_layout.ps1') }
if ($Preview -or $RemovalLayout) { $translated = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'labels.json') | ConvertFrom-Json }

function SelectionLabel([string]$label) {
    if (-not ($Preview -or $RemovalLayout)) { return $label }
    $entry = $translated.PSObject.Properties[$label]
    if (-not $entry) { throw "Missing selection label: $label" }
    return $entry.Value
}

function Select-Group([string]$anchor, [string]$target, [int]$key, [int]$count = 2) {
    # UIA can move focus before activating a row on an unshown desktop.
    # Establish membership before issuing any command that changes a torrent.
    for ($attempt = 0; $attempt -lt 6; $attempt++) {
        Start-Range $anchor
        $row = Transfer-Row $target
        $click = $null
        if ($row.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$click)) {
            $activateRow = { $click.Invoke() }
        } else {
            $click = $row.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
            $activateRow = { $click.Toggle() }
        }
        $group = Invoke-Modified $key {
            & $activateRow
            $elapsed = [Diagnostics.Stopwatch]::StartNew()
            do {
                $first = Transfer-Row $anchor
                $second = Transfer-Row $target
                $property = [Windows.Automation.TogglePattern]::ToggleStateProperty
                $on = [Windows.Automation.ToggleState]::On
                if ($first -and $second -and $first.GetCurrentPropertyValue($property) -eq $on -and
                    $second.GetCurrentPropertyValue($property) -eq $on) { return $true }
                Start-Sleep -Milliseconds 120
            } while ($elapsed.Elapsed.TotalSeconds -lt 2)
            return $false
        }
        if ($group) {
            if ($removalScenario) {
                [void](Wait-Until "$count rows selected for removal" {
                    (Named ((SelectionLabel '{0} transferencias seleccionadas') -f $count)) -and
                        (Named (SelectionLabel 'Quitar transferencias…')).Current.IsEnabled
                })
            } else { Wait-Group 2 $true $true }
            return
        }
    }
    throw "The window did not select both '$anchor' and '$target' with modifier $key"
}

function Wait-Group([int]$count, [bool]$canPause, [bool]$canResume) {
    $selectedCount = (SelectionLabel '{0} transferencias seleccionadas') -f $count
    $pauseLabel = SelectionLabel 'Pausar selección'
    $resumeLabel = SelectionLabel 'Reanudar selección'
    [void](Wait-Until "$count selected transfers; pause=$canPause, resume=$canResume" {
        $nodes = @(Controls)
        $labels = @($nodes | ForEach-Object { Label $_ })
        $pause = $nodes | Where-Object { $_.Current.Name -ceq $pauseLabel } | Select-Object -First 1
        $resume = $nodes | Where-Object { $_.Current.Name -ceq $resumeLabel } | Select-Object -First 1
        $labels -ccontains $selectedCount -and $pause -and $resume -and
            $pause.Current.IsEnabled -eq $canPause -and $resume.Current.IsEnabled -eq $canResume
    })
}

function Mark-Phase([string]$phase) {
    [IO.File]::WriteAllText((Join-Path $Work 'phase.txt'), $phase)
}

function Wait-Paused([string]$expected) {
    [void](Wait-Until "persisted pause states $expected in name order" {
        $session = Join-Path $Work 'profile/session/session.json'
        $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
        $stream = [IO.File]::Open($session, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
        $reader = [IO.StreamReader]::new($stream)
        try { $state = $reader.ReadToEnd() | ConvertFrom-Json } finally { $reader.Dispose() }
        $actual = foreach ($index in 0..($names.Count - 1)) {
            $row = $state.torrents.PSObject.Properties[[string]$index].Value
            if ($null -eq $row -or $row.is_paused -isnot [bool]) { throw "Missing transfer $index" }
            [int]$row.is_paused
        }
        ($actual -join '') -ceq $expected
    })
}

function Start-Range([string]$name) {
    Invoke-Control $name { Transfer-Row $name }
    [void](Wait-Until "single selected row '$name'" {
        $row = Transfer-Row $name
        # Opening the inspector can replace the accessible table between
        # frames. Wait for this exact row to return before reading its state.
        if ($null -eq $row) { return $false }
        $on = $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty)
        $on -eq [Windows.Automation.ToggleState]::On -and -not (Named (SelectionLabel 'Pausar selección'))
    })
}

function Test-RadioMark($image, $bounds, $origin) {
    # Sample the selected indicator, away from its border and label.
    $y = [int][Math]::Floor($bounds.Top - $origin.Y + $bounds.Height / 2)
    foreach ($fraction in 0.25, 0.35, 0.45, 0.55) {
        $x = [int][Math]::Floor($bounds.Left - $origin.X + $bounds.Height * $fraction)
        $brightness = $image.GetPixel($x, $y).GetBrightness()
        if ($removal.theme -eq 'dark') {
            if ($brightness -gt 0.6) { return $true }
        } elseif ($brightness -lt 0.4) { return $true }
    }
    return $false
}

function Save-Capture {
    if (-not $Capture) { return }
    if ($RemoveMode) {
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Window closed' }
        # PrintWindow may still return the previous GPU frame after UI Automation
        # exposes the new action. Save the frame that actually shows the choice.
        $image = Wait-Until 'removal choice painted in the window' {
            $keep = (Named 'Quitar de la biblioteca y conservar archivos').Current.BoundingRectangle
            $delete = (Named 'Eliminar también los archivos del disco').Current.BoundingRectangle
            $frame = Get-WindowBitmap
            $matched = $false
            try {
                $matched = (Test-RadioMark $frame $keep $origin) -eq ($RemoveMode -eq 'keep') -and
                    (Test-RadioMark $frame $delete $origin) -eq ($RemoveMode -eq 'delete')
                if ($matched) { return $frame }
            } finally {
                if (-not $matched) { $frame.Dispose() }
            }
        }
    } else {
        $image = Get-WindowBitmap
    }
    try { $image.Save((Join-Path $Work 'group.png'), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Check-GroupPause {
    Mark-Phase 'Ctrl+activation and pause/resume a discontiguous mixed group'
    Select-Group $names[0] $names[3] 17
    Save-Capture
    Invoke-Button 'Pausar selección'
    Wait-Paused '1101'
    Wait-Group 2 $false $true
    Invoke-Button 'Reanudar selección'
    Wait-Paused '0100'
    Mark-Phase 'Shift+activation and pause a mixed range'
    Select-Group $names[1] $names[2] 16
    Invoke-Button 'Pausar selección'
    Wait-Paused '0110'
}

function Open-TestLibrary([switch]$Survivors) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'private library window' {
        $window = [SmokeWindow]::Find($app.Id)
        if ($window -ne [IntPtr]::Zero) { $window }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 1100, 740, $true)
    if ($QueueOrder -or $Limits) {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    }
    if ($Survivors) {
        [void](Wait-Until 'only the two unselected names after restarting' {
            (Transfer-Row $names[1]) -and (Transfer-Row $names[2]) -and
                -not (Transfer-Row $names[0]) -and -not (Transfer-Row $names[3])
        } 30)
        return
    }
    [void](Wait-Until 'all test rows in the default name order' {
        $top = -1
        foreach ($name in ($names | Sort-Object)) {
            $row = Transfer-Row $name
            if (-not $row -or $row.Current.BoundingRectangle.Top -le $top) { return $false }
            $top = $row.Current.BoundingRectangle.Top
        }
        return $true
    } 30)
}

function Close-TestLibrary {
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'The private test library did not close normally'
    }
}

try {
    Mark-Phase "opening $($names.Count) test transfers"
    Open-TestLibrary
    if ($Limits) {
        Check-GroupLimits
    } elseif ($QueueOrder) {
        Check-GroupQueueOrder
    } elseif ($RemovalLayout) {
        Check-RemovalLayout
    } elseif ($RemovalScroll) {
        Check-RemovalScroll
    } else {
        Wait-Paused '0101'
        if ($RemoveMode) { Check-GroupRemoval } else { Check-GroupPause }
    }
    Close-TestLibrary
    $code = 0
} catch {
    $detail = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        if ($RemoveMode) { try { Show-RemovalFailure } catch {} }
        if ($Limits -and $Capture) { try { Save-Limits '-failure' } catch {} }
        if (($QueueOrder -or $removalScenario) -and $Capture) {
            try {
                $image = Get-WindowBitmap -IncludeCaption
                $failure = if ($removalScenario) { 'removal-failed.png' } else { 'queue-failed.png' }
                try { $image.Save((Join-Path $Work $failure), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $image.Dispose() }
            } catch {}
        }
        try { $detail += [Environment]::NewLine + ((Controls | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        try {
            foreach ($name in $names) {
                $row = Transfer-Row $name
                $toggle = $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty)
                $detail += [Environment]::NewLine + "$name selected=$toggle focus=$($row.Current.HasKeyboardFocus)"
                if ($QueueOrder) { $detail += ' ' + (Get-UiDescription $windowHandle $name -Focusable) }
            }
        } catch {}
    }
    $detail | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    $code = 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $code
