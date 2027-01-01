# Use only the disposable profile and the unshown desktop created by the Python launcher.
param([string]$Application, [string]$Work, [ValidateSet('Settings','Import')][string]$Phase, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$l = $case.labels
$app = $null
$windowHandle = [IntPtr]::Zero

function Save-Frame([string]$name) {
    if (-not $Capture) { return }
    Start-Sleep -Milliseconds 240
    $image = Get-WindowBitmap -IncludeCaption
    try { $image.Save((Join-Path $Work "video-subtitles-$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Detach-Editor([string]$title, [int]$width, [int]$height) {
    Invoke-Button $l.detach
    $script:windowHandle = Wait-Until "separate window for '$title'" {
        $handle = [SmokeWindow]::FindTitle($app.Id, "$title · RustTorrent")
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 28, $width, $height, $true)) { throw 'Resize failed' }
}

function Open-Downloads {
    Invoke-Button $l.settings
    $null = Wait-Until 'attached Settings' { Named $l.save }
    if (-not (Named $l.policy -Actionable)) { Invoke-Button $l.downloads }
    $null = Wait-Until 'initial file selection field' { Named $l.policy -Actionable }
}

function Select-Policy([bool]$changed) {
    (Named $l.policy -Actionable).SetFocus()
    Invoke-Button $l.policy
    Invoke-Button $l.paired
    $null = Wait-Until 'the menu closes and the selector describes the matching rule' {
        -not (Named $l.allFiles -Actionable) -and (Named $l.save).Current.IsEnabled -eq $changed -and
            (Get-UiDescription $windowHandle $l.policy -Focusable) -ceq $l.help
    }
    $null = Wait-Until 'the whole help text and the selector fit above Save' {
        $help = (Named $l.help).Current.BoundingRectangle
        $control = (Named $l.policy -Actionable).Current.BoundingRectangle
        $footer = (Named $l.save).Current.BoundingRectangle
        $title = (Controls) | Where-Object {
            (Label $_) -ceq $l.policy -and -not $_.Current.IsKeyboardFocusable
        } | Select-Object -First 1
        $caption = $title.Current.BoundingRectangle
        $section = (Named $l.section -Actionable).Current.BoundingRectangle
        $help -and $control -and $footer -and $caption -and -not $help.IsEmpty -and -not $caption.IsEmpty -and
            $control.Height -ge 31 -and [Math]::Abs($caption.Left - $help.Left) -le 2 -and
            $help.Top -ge $caption.Bottom -and $help.Top -le $caption.Bottom + 6 -and
            (-not $section -or $caption.Top -ge $section.Bottom + 8) -and
            [Math]::Max($help.Bottom, $control.Bottom) -le $footer.Top - 12
    }
}

function Test-Settings {
    Open-Downloads
    Select-Policy $true
    Save-Frame 'settings-attached'
    Invoke-Button $l.save
    $null = Wait-Until 'saved preference and closed editor' { -not (Named $l.save) }
    Open-Downloads
    $null = Wait-Until 'the matching rule survives reopening Settings' {
        -not (Named $l.save).Current.IsEnabled -and (Get-UiDescription $windowHandle $l.policy -Focusable) -ceq $l.help
    }
    Detach-Editor $l.settings 520 450
    $null = Wait-Until 'compact section selector and file preference' {
        (Named $l.section -Actionable) -and (Named $l.policy -Actionable)
    }
    # A round trip back to the saved preset should disable Save again.
    Invoke-Button $l.policy
    Invoke-Button $l.allFiles
    $null = Wait-Until 'all files is a draft change' { (Named $l.save).Current.IsEnabled -and -not (Named $l.help) }
    Select-Policy $false
    Save-Frame 'settings-compact'
    Invoke-Button $l.cancel
    $script:windowHandle = $manager
    $null = Wait-Until 'detached Settings closed' {
        [SmokeWindow]::FindTitle($app.Id, "$($l.settings) · RustTorrent") -eq [IntPtr]::Zero
    }
}

function Confirm-Selection([int[]]$wanted, [string]$frame) {
    $counter = $l.counter -f $wanted.Count,$case.paths.Count
    $null = Wait-Until "the counter '$counter' and the manifest checkboxes agree" {
        $summary = (Named $counter).Current.BoundingRectangle
        if (-not $summary -or $summary.IsEmpty -or (Named $l.restore -Actionable)) { return $false }
        $rows = @(Controls)
        $bounds = [SmokeWindow+Rect]::new()
        [void][SmokeWindow]::GetWindowRect($windowHandle, [ref]$bounds)
        $scale = (Named $l.search).Current.BoundingRectangle.Height / 32
        if ($scale -le 0) { return $false }
        $image = Get-WindowBitmap -IncludeCaption
        try {
            for ($i = 0; $i -lt $case.paths.Count; $i++) {
                $name = $l.checkbox -f $case.paths[$i]
                $row = $rows | Where-Object { $_.Current.Name -ceq $name } | Select-Object -First 1
                if (-not $row) { return $false }
                $box = $row.Current.BoundingRectangle
                if ($box.IsEmpty -or $box.Bottom -gt $summary.Top) { return $false }
                $value = $row.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
                $selected = $wanted -contains $i
                if (($value -eq [Windows.Automation.ToggleState]::On) -ne $selected) { return $false }
                $x = [int]($box.Left - $bounds.Left + 16 * $scale)
                $y = [int](($box.Top + $box.Bottom) / 2 - $bounds.Top)
                if ((Test-PaintedPickerCheckbox $image $x $y $scale) -ne $selected) { return $false }
            }
            if ($frame -and $Capture) {
                $image.Save((Join-Path $Work "video-subtitles-$frame.png"), [Drawing.Imaging.ImageFormat]::Png)
            }
            return $true
        } finally { $image.Dispose() }
    } 25
}

function Test-Import {
    Confirm-Selection $case.wanted 'import-attached'
    Invoke-Button $l.menu
    Invoke-Button $l.none
    Confirm-Selection @()
    Invoke-Button $l.menu
    $null = Wait-Until 'the one-time command is enabled for both episodes' {
        (Named $l.paired -Actionable).Current.IsEnabled -and (Named $l.restore -Actionable)
    }
    Save-Frame 'import-menu'
    Invoke-Button $l.paired
    Confirm-Selection $case.wanted
    Invoke-Button $l.menu
    Invoke-Button $l.all
    Confirm-Selection (0..($case.paths.Count - 1))
    Detach-Editor "$($l.importTitle) · $($case.title)" 650 610
    Confirm-Selection (0..($case.paths.Count - 1))
    Invoke-Button $l.menu
    Invoke-Button $l.restore
    Confirm-Selection $case.wanted 'import-detached'
    Invoke-Button $l.pause
    Invoke-Button $l.add
    $script:windowHandle = $manager
    $null = Wait-Until 'the paused transfer appears in the library' {
        -not (Named $l.search) -and (Named $case.title -Actionable).Current.IsEnabled
    } 30
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new($Application)
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    if ($Phase -eq 'Import') { $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"' }
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'isolated library' {
        $h = [SmokeWindow]::FindTitle($app.Id, 'RustTorrent')
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    $windowHandle = $manager
    # The attached picker reserves at most 30% of the client height for rows.
    $height = if ($Phase -eq 'Import') { 830 } else { 720 }
    if (-not [SmokeWindow]::MoveWindow($manager, 20, 20, 1120, $height, $true)) { throw 'Resize failed' }
    if ($Phase -eq 'Settings') { Test-Settings } else { Test-Import }
    if (-not [SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
            -not $app.WaitForExit(18000) -or $app.ExitCode -ne 0) { throw "Abnormal exit after $Phase" }
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            Save-Frame "failure-$Phase"
            $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
        } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
