# Run on the private desktop allocated by smoke_windows_update_history.py.
param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$labels = $case.labels
$title = $labels.saved -f $case.version
$more = $labels.more -f $case.notes.Count
$app = $null
$windowHandle = [IntPtr]::Zero
$evidence = [ordered]@{}
$running = [Diagnostics.FileVersionInfo]::GetVersionInfo($Application).ProductVersion
$managerTitle = 'RustTorrent ' + [char]0xb7 + ' v' + $running

function Step([string]$name) { [IO.File]::WriteAllText((Join-Path $Work 'phase'), $name) }

function Open-Updates([string]$profile) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work $profile
    foreach ($name in 'HTTPS_PROXY', 'HTTP_PROXY', 'ALL_PROXY') { $start.EnvironmentVariables[$name] = $case.proxy }
    $start.EnvironmentVariables['NO_PROXY'] = ''
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'manager' {
        $h = [SmokeWindow]::FindTitle($app.Id, $managerTitle)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    $script:manager = $windowHandle
    Invoke-Button $labels.settings
    Invoke-Button $labels.updates
    $null = Wait-Until 'running version matches the title and manual release check' {
        (Named $labels.installed) -and (Named "RustTorrent $running") -and (Named $labels.check -Actionable)
    }
}

function Close-Client {
    if (-not [SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'The manager did not exit cleanly' }
    $app.Dispose()
    $script:app = $null
    $script:windowHandle = [IntPtr]::Zero
}

function Read-Note([string]$note) {
    foreach ($node in (Controls)) {
        $text = Label $node
        if ($text -and $text.EndsWith($note, [StringComparison]::Ordinal)) { return $node }
    }
}

function Read-Stamp {
    $pattern = $labels.stamp -f '*', $case.clock
    foreach ($node in (Controls)) {
        $text = Label $node
        if ($text -like "*$pattern*" -and $text -like "*$($case.year)*") { return $text }
    }
}

function Check-Authority {
    $prohibited = @($labels.github, $labels.latest, ($labels.available -f $case.version),
        ($labels.install -f $case.version), ($labels.signed -f $case.version), ($labels.saved -f $case.otherVersion))
    foreach ($node in (Controls)) {
        $text = Label $node
        if ($text -cin $prohibited -or $node.Current.ControlType -eq [Windows.Automation.ControlType]::Hyperlink) {
            throw "Local notes supplied an external action, live status or another language: '$text'"
        }
        if ($text -and $text.EndsWith($case.otherNotes[0], [StringComparison]::Ordinal)) { throw 'Mixed languages in release notes' }
    }
}

function Wheel([int]$direction) {
    # Generate a real wheel event in the Settings body on this unshown desktop.
    $rect = [SmokeWindow+Rect]::new()
    $point = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$rect)) { throw 'Settings closed while scrolling' }
    $point.X = [int]($rect.Right * 0.65)
    $point.Y = [int]($rect.Bottom * 0.56)
    $clientPoint = ($point.Y -shl 16) -bor $point.X
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$point)) { throw 'No client origin' }
    $screenPoint = ($point.Y -shl 16) -bor $point.X
    foreach ($i in 0..4) {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($clientPoint + $i % 2))
        [void][SmokeWindow]::PostMessage($windowHandle, 0x20a, [IntPtr](($direction * 120) -shl 16), [IntPtr]$screenPoint)
        Start-Sleep -Milliseconds 35
    }
    Start-Sleep -Milliseconds 220
}

function Reveal([string]$description, [scriptblock]$find, [int]$direction) {
    Wait-Until $description {
        $node = & $find
        $footer = (Named $labels.cancel -Actionable).Current.BoundingRectangle
        $header = (Named $labels.search).Current.BoundingRectangle
        if ($node -and -not $node.Current.IsOffscreen) {
            $bounds = $node.Current.BoundingRectangle
            if ($bounds.Height -ge 12 -and $bounds.Top -ge $header.Bottom - 1 -and $bounds.Bottom -le $footer.Top - 4) { return $node }
        }
        Wheel $direction
    }
}

function Capture([string]$state) {
    Start-Sleep -Milliseconds 320
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $Work "updates-$state.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Check-Offline([int]$attempt, [bool]$saved) {
    $before = (Reveal 'manual release check visible' { Named $labels.check -Actionable } 1).Current.BoundingRectangle
    $channels = if (Named $labels.automaticInstall) { '2' } else { '1' }
    [IO.File]::WriteAllText((Join-Path $Work "channels-$attempt"), $channels)
    [IO.File]::WriteAllText((Join-Path $Work 'active-check'), "$attempt")
    Invoke-Button $labels.check
    try {
        $null = Wait-Until 'catalogue check reached the isolated proxy' { Test-Path -LiteralPath (Join-Path $Work "request-$attempt") } 8
        $busy = Wait-Until 'release check in progress' {
            $check = Named $labels.checking -Actionable
            if (-not $check) { $check = Named $labels.check -Actionable }
            if ($check -and -not $check.Current.IsEnabled -and (-not $saved -or ((Named $title) -and (Read-Note $case.notes[0])))) { $check }
        } 5
        if ($busy.Current.BoundingRectangle -ne $before) { throw "The check button moved or resized ($before / $($busy.Current.BoundingRectangle))" }
        Check-Authority
    } finally { [IO.File]::WriteAllText((Join-Path $Work "disconnect-$attempt"), '') }
    $null = Wait-Until 'failed network check can be retried' { (Named $labels.check -Actionable).Current.IsEnabled -and (Named $labels.failure) }
    [IO.File]::WriteAllText((Join-Path $Work 'active-check'), '')
    Check-Authority
}

function Activate-WithKeyboard([string]$caption) {
    $node = Reveal "'$caption' visible above the footer" { Named $caption -Actionable } -1
    $node.SetFocus()
    $null = Wait-Until "keyboard focus on '$caption'" { (Named $caption -Actionable).Current.HasKeyboardFocus }
    [TrackerText]::Press($windowHandle, 13)
}

$result = 1
try {
    Step 'A first check with only another language cached shows the network error by itself'
    Open-Updates 'other-only'
    Check-Authority
    if ((Named $title) -or (Named $more -Actionable)) { throw 'A different language supplied a saved edition' }
    Check-Offline 1 $false
    if ((Named $title) -or (Read-Stamp)) { throw 'A failed first check created a saved edition' }
    Capture 'first-check'
    Close-Client

    Step 'Read the saved catalogue in the attached Settings window'
    Open-Updates 'profile'
    $null = Wait-Until 'saved edition and first three notes' {
        (Named $title) -and (Read-Note $case.notes[0]) -and (Read-Note $case.notes[2]) -and (Named $more -Actionable)
    }
    $stamp = Wait-Until 'local date and time of the successful check' { Read-Stamp }
    if ((Read-Note $case.notes[3]) -or (Named $labels.failure)) { throw 'A fresh launch did not show the three-note preview' }
    Check-Authority
    $start = (Named $labels.installed).Current.BoundingRectangle
    $release = (Named $title).Current.BoundingRectangle
    if ([Math]::Abs($release.Left - $start.Left) -gt 1) {
        throw "Installed version and saved notes are misaligned ($start / $release)"
    }
    Capture 'attached'
    Activate-WithKeyboard $more
    $null = Reveal 'eighth release note' { Read-Note $case.notes[-1] } -1
    Check-Offline 2 $true
    if ((Read-Stamp) -cne $stamp) { throw 'A failed check replaced the last successful timestamp' }
    $null = Reveal 'expanded notes retained after the request' { Named $labels.less -Actionable } -1

    Step 'Read the whole edition in the compact, detached editor'
    Invoke-Button $labels.detach
    $script:windowHandle = Wait-Until 'detached Settings' {
        $h = [SmokeWindow]::FindTitle($app.Id, "$($labels.settings) · RustTorrent")
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 60, 48, 520, 450, $true)) { throw 'Cannot size detached Settings' }
    $null = Reveal 'beginning of the saved edition' { Named $title } 1
    Capture 'detached-offline'
    $footer = (Named $labels.cancel -Actionable).Current.BoundingRectangle
    $collapse = (Reveal 'collapse command after the last note' { Named $labels.less -Actionable } -1).Current.BoundingRectangle
    $note = (Read-Note $case.notes[-1]).Current.BoundingRectangle
    $bottomFooter = (Named $labels.cancel -Actionable).Current.BoundingRectangle
    if ($footer -ne $bottomFooter -or $collapse.Bottom -gt $footer.Top - 4) {
        throw "The collapse command overlaps or moves the fixed footer ($collapse / $footer)"
    }
    if (-not $note -or $note.IsEmpty -or $note.Bottom -gt $collapse.Top + 1) {
        throw "The last note must appear above the collapse command ($note / $collapse)"
    }
    Capture 'detached-expanded'
    $evidence['compact'] = @{lastNoteBottom=$note.Bottom; collapseTop=$collapse.Top; collapseBottom=$collapse.Bottom; footerTop=$footer.Top}
    Activate-WithKeyboard $labels.less
    $null = Wait-Until 'the compact list collapsed without changing the edition' { (Named $more -Actionable) -and -not (Read-Note $case.notes[-1]) }
    Check-Authority
    Close-Client

    Step 'Restart without a network check and read the same dated edition'
    Open-Updates 'profile'
    $null = Wait-Until 'the original notes and timestamp survived restart' { (Named $title) -and (Read-Stamp) -ceq $stamp -and (Read-Note $case.notes[0]) }
    if (Named $labels.failure) { throw 'A new process reported a network failure before checking' }
    Check-Authority
    Close-Client

    $evidence['checked'] = $stamp
    $evidence | ConvertTo-Json | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'bounds.json')
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        try { Capture 'error' } catch {}
    }
    $details | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'error.txt')
} finally {
    if ($app) {
        if (-not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
        $app.Dispose()
    }
}
exit $result
