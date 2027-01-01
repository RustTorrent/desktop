# Run with smoke_windows_shell_open.py on its disposable desktop and profile.
param([string]$Application, [string]$Work, [ValidateSet('review', 'review-queue', 'review-overflow', 'takeover', 'deferred', 'restart', 'restart-active', 'maintenance', 'locked-review', 'tray-recovery')][string]$Scenario)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$profileDir = Join-Path $Work 'profile'
$app = $null
$held = $null
$windowHandle = [IntPtr]::Zero
$children = [Collections.Generic.List[Diagnostics.Process]]::new()

function Step($message) { [IO.File]::WriteAllText((Join-Path $Work 'phase'), $message) }

function Start-Client([string]$arguments) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    $start.Arguments = $arguments
    $child = [Diagnostics.Process]::Start($start)
    $children.Add($child)
    $child
}

function Send-Open([string]$arguments) {
    $sender = Start-Client $arguments
    if (-not $sender.WaitForExit(12000) -or $sender.ExitCode -ne 0) { throw 'Shell handoff failed' }
}

function Manager([bool]$visible) {
    $handle = [SmokeWindow]::FindTitle($app.Id, 'RustTorrent', $visible)
    if ($handle -ne [IntPtr]::Zero) { $handle }
}

function Wait-FileReview {
    $null = Wait-Until 'torrent file selection' { (Named ($case.review.select -f 'Ruta A.txt')) -and (Named $case.review.add) }
}

function Close-Manager {
    $manager = Manager $true
    if (-not $manager -or -not [SmokeWindow]::PostMessage($manager, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'The primary did not close cleanly'
    }
}

function Start-Manager([string]$arguments = '') {
    $script:app = Start-Client $arguments
    $script:windowHandle = Wait-Until 'visible manager in the new process' { Manager $true } 25
}

function Detach-SecondFile {
    $null = Wait-Until 'second document ready for review' { Named 'Seleccionar Ruta B.txt' }
    Invoke-Button 'Separar diálogo en una ventana'
    $child = Wait-Until 'detached editor naming the second .torrent' {
        $handle = [SmokeWindow]::FindTitle($app.Id, "Añadir torrent · $($case.nextName) · RustTorrent")
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    $script:windowHandle = $child
    $null = Wait-Until 'the file selection belongs to the detached editor' { Named 'Seleccionar Ruta B.txt' }
}

function Check-SavedSources([string[]]$expected) {
    $inbox = Join-Path $profileDir 'open-requests'
    $stored = @(foreach ($record in (Get-ChildItem -LiteralPath $inbox -File)) {
        if ($record.Extension -in '.json', '.review') {
            foreach ($argument in (Get-Content -Raw -Encoding UTF8 -LiteralPath $record.FullName | ConvertFrom-Json)) { $argument }
        }
    })
    if ($stored.Count -ne $expected.Count -or (Compare-Object $expected $stored -CaseSensitive)) {
        throw 'The inbox did not retain precisely the outstanding original shell arguments'
    }
}

function Edit-Value($name) {
    $node = (Controls) | Where-Object {
        $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and $_.Current.Name -ceq $name
    } | Select-Object -First 1
    if ($node) { $node.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function No-Review {
    $null = Wait-Until 'manager after dismissing the draft' {
        (Named $case.review.open) -and -not (Named $case.review.view) -and -not (Named $case.review.add)
    }
    # Sample across the idle refresh so a queued duplicate has time to reappear.
    Start-Sleep -Milliseconds 1100
    if ((Named $case.review.view) -or (Named $case.review.add)) { throw 'The same review reopened after Cancel' }
}

if ($Scenario -in 'review-queue', 'review-overflow') {
    . (Join-Path $PSScriptRoot 'smoke_windows_review_queue.ps1')
}

function Test-Review {
    Step 'Opening a local torrent in the hidden login instance'
    $script:app = Start-Client '--startup-tray'
    $manager = Wait-Until 'hidden Windows manager' { Manager $false } 25
    if ([SmokeWindow]::IsWindowVisible($manager)) { throw 'Login opened a visible manager' }
    Send-Open ('"' + $case.file + '"')
    $script:windowHandle = Wait-Until 'visible manager after Explorer handoff' { Manager $true }
    if ($windowHandle -ne $manager) { throw 'Explorer opened another manager' }
    Wait-FileReview
    Invoke-Button 'Cancelar'
    No-Review

    Step 'Editing and minimizing a separate magnet review'
    $first = '--magnet "' + $case.first + '"'
    Send-Open $first
    $null = Wait-Until 'original magnet URL' { (Edit-Value 'Enlace magnet') -ceq $case.first }
    Invoke-Button 'Separar diálogo en una ventana'
    $child = Wait-Until 'detached magnet review' {
        $hwnd = [SmokeWindow]::FindTitle($app.Id, 'Añadir magnet · RustTorrent')
        if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
    }
    $script:windowHandle = $child
    Invoke-Button 'Añadir trackers'
    Enter-SearchText 'Trackers del magnet' 'borrador'
    if (-not [SmokeWindow]::PostMessage($child, 0x0112, [IntPtr]0xf020, [IntPtr]::Zero)) { throw 'Minimize failed' }
    $null = Wait-Until 'minimized detached review' { [SmokeWindow]::IsIconic($child) }
    Step 'Reopening the same shell link and checking the edited review'
    Send-Open $first
    $script:windowHandle = $manager
    $null = Wait-Until 'restored original magnet editor' {
        if (Edit-Value 'Enlace magnet') { throw 'The repeated link created a second magnet review in the manager' }
        -not [SmokeWindow]::IsIconic($child)
    }
    $script:windowHandle = $child
    $null = Wait-Until 'original unsaved tracker text and typing focus' {
        (Edit-Value 'Trackers del magnet') -ceq 'borrador' -and (Named 'Trackers del magnet').Current.HasKeyboardFocus
    }

    Step 'Opening a different offer for the same hash'
    Send-Open ('--magnet "' + $case.second + '"')
    $script:windowHandle = $manager
    $null = Wait-Until 'separate review for a distinct tracker offer' { (Edit-Value 'Enlace magnet') -ceq $case.second }
    Invoke-Button 'Cancelar'
    $script:windowHandle = $child
    $null = Wait-Until 'first draft survives the second review' { (Edit-Value 'Trackers del magnet') -ceq 'borrador' }
    Invoke-Button 'Cancelar'
    $script:windowHandle = $manager
    No-Review

    Step 'Checking repeated Explorer handoff during a file selection'
    Send-Open ('"' + $case.file + '"')
    Wait-FileReview
    Invoke-Button 'Añadir en pausa'
    Send-Open ('"' + $case.file + '"')
    $null = Wait-Until 'paused import choice survives reopening' {
        (Named 'Añadir en pausa').GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
            [Windows.Automation.ToggleState]::On
    }
    Invoke-Button 'Cancelar'
    No-Review

    Step 'Reviewing two different .torrent files with the same info hash'
    Send-Open ('"' + $case.file + '"')
    Wait-FileReview
    Invoke-Button 'Añadir en pausa'
    Send-Open ('"' + $case.variant + '"')
    Invoke-Button 'Cancelar'
    Wait-FileReview
    $null = Wait-Until 'independent pause choice for the second file' {
        (Named 'Añadir en pausa').GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
            [Windows.Automation.ToggleState]::Off
    }
    Invoke-Button 'Añadir en pausa'
    Invoke-Button 'Añadir'
    $null = Wait-Until 'confirmed transfer in the library' {
        (Named $case.name) -and -not (Named 'Añadir')
    }
}

function Test-Recovery {
    Step 'Starting an Explorer handoff while the session owner holds its lock'
    $lockPath = Join-Path $profileDir 'session.lock'
    $script:held = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'ReadWrite')
    $held.Lock(0,1)
    $script:app = Start-Client ('"' + $case.file + '"')
    $inbox = Join-Path $profileDir 'open-requests'
    $request = Wait-Until 'the sender to publish its request' {
        if (Test-Path -LiteralPath $inbox) { Get-ChildItem -LiteralPath $inbox -File -Filter '*.json' | Select-Object -First 1 }
    }
    if ($Scenario -eq 'deferred') {
        Step 'Opening the manager without arguments while the document sender also waits'
        $manual = Start-Client ''
        $wait = [Diagnostics.Stopwatch]::StartNew()
        if (-not $app.WaitForExit(18000) -or $app.ExitCode -ne 0 -or -not [IO.File]::Exists($request.FullName)) {
            throw 'The acknowledged shell request did not survive a delayed owner'
        }
        if (-not $manual.WaitForExit([Math]::Max(0, 18000 - [int]$wait.ElapsedMilliseconds)) -or $manual.ExitCode -ne 0) {
            throw 'The parallel show-window request did not finish at the handoff deadline'
        }
        $remaining = @(Get-ChildItem -LiteralPath $inbox -File -Filter '*.json')
        if ($remaining.Count -ne 1 -or $remaining[0].FullName -ne $request.FullName) {
            throw 'A background restart would replay a stale show-window request'
        }
        $documents = @(Get-Content -Raw -Encoding UTF8 -LiteralPath $request.FullName | ConvertFrom-Json)
        if ($documents.Count -ne 1 -or $documents[0] -cne $case.file) { throw 'Deferred request lost its exact document' }
    }
    $held.Dispose()
    $script:held = $null
    if ($Scenario -eq 'deferred') { $script:app = Start-Client '' }
    Step 'Checking the recovered torrent in the process that owns the session'
    $script:windowHandle = Wait-Until 'the new primary process to show the manager' { Manager $true } 20
    Wait-FileReview
    if ([IO.File]::Exists($request.FullName)) { throw 'Shown request was not drained' }
    Invoke-Button 'Cancelar'
    No-Review
}

function Test-Restart {
    Step 'Holding Settings open during a multiple-file Explorer launch and a magnet handoff'
    Start-Manager
    Invoke-Button 'Ajustes'
    $null = Wait-Until 'attached Settings is open' { Named 'Buscar un ajuste' }
    Send-Open ('"{0}" "{1}"' -f $case.file, $case.nextFile)
    Send-Open ('--magnet "{0}"' -f $case.first)
    if (-not (Named 'Buscar un ajuste') -or (Named 'Añadir') -or (Edit-Value 'Enlace magnet')) {
        throw 'Shell requests displaced the Settings dialog before exit'
    }
    Close-Manager

    Step 'Reopening the manager and reviewing the three pending documents in their delivered order'
    Start-Manager
    Wait-FileReview
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'the second .torrent now has its own file review' {
        (Named 'Seleccionar Ruta B.txt') -and (Named 'Añadir')
    }
    Invoke-Button 'Añadir en pausa'
    Invoke-Button 'Añadir'
    $null = Wait-Until 'the original magnet link follows the accepted torrent' {
        (Edit-Value 'Enlace magnet') -ceq $case.first
    }
    Invoke-Button 'Cancelar'
    No-Review
    $null = Wait-Until 'only the confirmed torrent appears in the library' {
        (Named $case.nextName) -and -not (Named $case.name)
    }
    Close-Manager

    Step 'Starting again after the explicit import and cancellations'
    Start-Manager
    $null = Wait-Until 'the confirmed torrent is restored' { Named $case.nextName }
    No-Review
}

function Test-ActiveRestart {
    Step 'Launching the primary directly with two files and a magnet; closing an edited file review'
    Start-Manager ('"{0}" "{1}" "{2}"' -f $case.file, $case.nextFile, $case.first)
    Wait-FileReview
    Invoke-Button 'Añadir en pausa'
    Close-Manager
    Check-SavedSources @($case.file, $case.nextFile, $case.first)

    Step 'Cancelling the reopened first file and exiting with the second editor detached'
    Start-Manager
    Wait-FileReview
    Invoke-Button 'Cancelar'
    Detach-SecondFile
    $script:windowHandle = Manager $true
    $null = Wait-Until 'the magnet can be edited while the separate file editor is open' {
        (Edit-Value 'Enlace magnet') -ceq $case.first
    }
    # UI Automation can invoke a manager control without moving keyboard focus from the detached file.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    Invoke-Button 'Añadir trackers'
    Enter-SearchText 'Trackers del magnet' 'borrador'
    Close-Manager
    Check-SavedSources @($case.nextFile, $case.first)

    Step 'Recovering the separate file and magnet while the cancelled first file stays dismissed'
    Start-Manager
    Detach-SecondFile
    Invoke-Button 'Cancelar'
    $script:windowHandle = Manager $true
    $null = Wait-Until 'only the original magnet remains after the detached file closes' {
        [SmokeWindow]::FindTitle($app.Id, "Añadir torrent · $($case.nextName) · RustTorrent", $false) -eq [IntPtr]::Zero -and
            (Edit-Value 'Enlace magnet') -ceq $case.first
    }
    Step 'Terminating the disposable manager with only the magnet left open'
    if (-not $children.Contains($app) -or $app.HasExited) { throw 'The disposable manager is no longer running' }
    $app.Kill()
    if (-not $app.WaitForExit(10000)) { throw 'The disposable manager did not terminate' }
    Check-SavedSources @($case.first)

    Step 'Reopening only the outstanding magnet and explicitly cancelling it'
    Start-Manager
    $null = Wait-Until 'the previously cancelled files did not reappear ahead of the magnet' {
        (Edit-Value 'Enlace magnet') -ceq $case.first
    }
    Invoke-Button 'Cancelar'
    No-Review
    Close-Manager
    Start-Manager
    No-Review
}

function Test-Maintenance {
    Step 'Holding only the updater lock and opening two torrents and a magnet from Explorer'
    $script:held = [IO.File]::Open((Join-Path $profileDir 'update.lock'), 'OpenOrCreate', 'ReadWrite', 'ReadWrite')
    $held.Lock(0,1)
    $launches = @(('"{0}" "{1}"' -f $case.file, $case.nextFile), ('--magnet "{0}"' -f $case.first))
    foreach ($arguments in $launches) {
        $sender = Start-Client $arguments
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while (-not $sender.WaitForExit(100)) {
            if ([SmokeWindow]::FindTitle($sender.Id, 'RustTorrent', $false) -ne [IntPtr]::Zero) {
                throw 'An Explorer launch opened a manager while the update lock was held'
            }
            if ($clock.Elapsed.TotalSeconds -gt 18) { throw 'The sender did not exit during maintenance' }
        }
        if ($sender.ExitCode -ne 0) { throw 'The sender failed to queue a document during maintenance' }
    }
    if ((Test-Path -LiteralPath (Join-Path $profileDir 'session/session.json')) -or
        (Test-Path -LiteralPath (Join-Path $profileDir 'diagnostics/debug.log'))) {
        throw 'An Explorer launch started a session while the update lock was held'
    }
    Check-SavedSources @($case.file, $case.nextFile, $case.first)
    $held.Dispose()
    $script:held = $null

    Step 'Releasing the update lock and reviewing all three original requests'
    Start-Manager
    Wait-FileReview
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'second local torrent after maintenance' { Named 'Seleccionar Ruta B.txt' }
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'original magnet after maintenance' { (Edit-Value 'Enlace magnet') -ceq $case.first }
    Invoke-Button 'Cancelar'
    No-Review
}

function Test-LockedReview {
    Step 'Opening two documents from Explorer and holding their shared receipt open'
    Start-Manager
    Send-Open ('"{0}" "{1}"' -f $case.file, $case.nextFile)
    Wait-FileReview
    $receipts = @(Get-ChildItem -LiteralPath (Join-Path $profileDir 'open-requests') -File -Filter '*.review')
    if ($receipts.Count -ne 1) { throw 'The Explorer launch should have one receipt for both documents' }
    Check-SavedSources @($case.file, $case.nextFile)
    # A backup reader shares reads and writes, but does not permit an atomic rename or deletion.
    $script:held = [IO.File]::Open($receipts[0].FullName, 'Open', 'Read', 'ReadWrite')
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'the second file is shown after cancelling the first' { Named 'Seleccionar Ruta B.txt' }
    Close-Manager
    $held.Dispose()
    $script:held = $null

    Step 'Reopening after releasing the receipt and checking that only the outstanding file comes back'
    Start-Manager
    $null = Wait-Until 'only the second document resumes' {
        if (Named 'Seleccionar Ruta A.txt') { throw 'The cancelled first document reopened after a locked receipt' }
        Named 'Seleccionar Ruta B.txt'
    }
    Invoke-Button 'Cancelar'
    No-Review
    Close-Manager
    Start-Manager
    No-Review
}

function Test-TrayRecovery {
    Step 'Closing with a file review open and starting the next session in the notification area'
    Start-Manager ('"{0}"' -f $case.file)
    Wait-FileReview
    Close-Manager
    Check-SavedSources @($case.file)
    $script:app = Start-Client '--startup-tray'
    $manager = Wait-Until 'manager created for login in the notification area' { Manager $false } 25
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ([SmokeWindow]::IsWindowVisible($manager)) { throw 'A restored review opened the manager at login without a new shell request' }
        if ($app.HasExited) { throw 'The background manager exited before activation' }
        Start-Sleep -Milliseconds 100
    } while ($clock.Elapsed.TotalSeconds -lt 4)

    Step 'Selecting the registered notification icon and reading the recovered review'
    $callback = [SmokeWindow]::RegisterWindowMessage('RustTorrent.TrayCallback')
    # NOTIFYICON_VERSION_4 packs the icon identifier and NIN_SELECT in LPARAM.
    if (-not $callback -or -not [SmokeWindow]::PostMessage($manager, $callback, [IntPtr]::Zero, [IntPtr]0x10400)) {
        throw 'The test notification area could not deliver the icon selection'
    }
    $script:windowHandle = Wait-Until 'visible manager after selecting the tray icon' { Manager $true }
    if ($windowHandle -ne $manager) { throw 'Activation must show the existing manager' }
    Wait-FileReview
    Invoke-Button 'Cancelar'
    No-Review
}

$result = 1
try {
    switch ($Scenario) {
        'review' { Test-Review }
        'review-queue' { Test-ReviewQueue }
        'review-overflow' { Test-ReviewOverflow }
        'restart' { Test-Restart }
        'restart-active' { Test-ActiveRestart }
        'maintenance' { Test-Maintenance }
        'locked-review' { Test-LockedReview }
        'tray-recovery' { Test-TrayRecovery }
        default { Test-Recovery }
    }
    Close-Manager
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($held) { $held.Dispose() }
    foreach ($child in $children) {
        if (-not $child.HasExited) { $child.Kill(); $child.WaitForExit() }
        $child.Dispose()
    }
}
exit $result
