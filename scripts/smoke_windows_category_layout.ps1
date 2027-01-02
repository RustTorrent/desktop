param([string]$Application, [string]$Work, [switch]$MultipleFiles)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$names = Get-Content (Join-Path $Work 'names.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$labels = Get-Content (Join-Path $Work 'labels.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$measurements = @{}
$app = $null
$exitCode = 1

function Wait-ForPaint([scriptblock]$CheckFrame) {
    $previous = $null
    $issue = $null
    $steady = [Diagnostics.Stopwatch]::StartNew()
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt 12) {
        $picture = Get-WindowBitmap
        $stream = [IO.MemoryStream]::new()
        $hash = [Security.Cryptography.SHA256]::Create()
        try {
            $picture.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
            $state = [Convert]::ToBase64String($hash.ComputeHash($stream.ToArray()))
            if ($state -ne $previous) {
                $steady.Restart()
                $previous = $state
                $issue = $null
            } elseif ($steady.ElapsedMilliseconds -ge 280) {
                if (-not $CheckFrame) { return }
                # A queued activation can leave the old frame stable. Verify the
                # exact bitmap that settled and keep the original 12 s deadline.
                $issue = & $CheckFrame $picture
                if (-not $issue) { return }
            }
        } finally { $hash.Dispose(); $stream.Dispose(); $picture.Dispose() }
        Start-Sleep -Milliseconds 90
    }
    if ($issue) { throw $issue }
    throw 'The import dialog did not finish painting'
}

function Option-Node($name) {
    (Controls) | Where-Object { $_.Current.IsEnabled -and $_.Current.IsKeyboardFocusable -and (Label $_) -ceq $name } |
        Select-Object -First 1
}

function Capture-Import($id, [switch]$Menu) {
    Wait-ForPaint
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Lost the import dialog' }
    function Bounds($node) {
        $b = $node.Current.BoundingRectangle
        if (-not $b -or $b.IsEmpty) { throw "Missing bounds in $id" }
        @($b.Left - $origin.X; $b.Top - $origin.Y; $b.Right - $origin.X; $b.Bottom - $origin.Y)
    }
    $picture = Get-WindowBitmap
    try {
        $picture.Save((Join-Path $Work "$id.png"), [Drawing.Imaging.ImageFormat]::Png)
        $selector = Named $labels.category
        $rect = $selector.Current.BoundingRectangle
        $caption = (Controls) | Where-Object { (Label $_) -ceq $labels.caption -and -not $_.Current.IsKeyboardFocusable -and
            $_.Current.BoundingRectangle.Right -le $rect.Left -and [Math]::Abs($_.Current.BoundingRectangle.Top - $rect.Top) -lt $rect.Height } |
            Select-Object -First 1
        $frame = @{width=$picture.Width; height=$picture.Height; selector=(Bounds $selector); caption=(Bounds $caption);
            folder=(Bounds (Named $labels.folder)); options=(Bounds (Named $labels.options))}
        if ($Menu) {
            $frame.choices = [Collections.ArrayList]::new()
            foreach ($name in $names) { [void]$frame.choices.Add(@(Bounds (Option-Node $name))) }
        } else {
            $pattern = $labels.free.Replace('{0}', '*')
            $free = (Controls) | Where-Object { (Label $_) -like $pattern -and -not $_.Current.IsOffscreen } | Select-Object -First 1
            $frame.free = if ($free) { @(Bounds $free) } else { $null }
            $frame.footer = @(Bounds (Named $labels.cancel -Actionable))
        }
        $measurements[$id] = $frame
    } finally { $picture.Dispose() }
}

function Check-FullInventory {
    $first = $labels.select.Replace('{0}', 'Norte.txt')
    $second = $labels.select.Replace('{0}', 'Sur.txt')
    $null = Wait-Until 'two file rows' { (Named $first -Actionable) -and (Named $second -Actionable) }
    Wait-ForPaint
    $image = Get-WindowBitmap
    try {
        $image.Save((Join-Path $Work 'two-files.png'), [Drawing.Imaging.ImageFormat]::Png)
        $top = (Named $first -Actionable).Current.BoundingRectangle
        $last = (Named $second -Actionable).Current.BoundingRectangle
        $filter = (Named $labels.filter -Actionable).Current.BoundingRectangle
        $gap = $filter.Top - $last.Bottom
        $clip = (Controls) | Where-Object {
            $bounds = $_.Current.BoundingRectangle
            $_.Current.ControlType -eq [Windows.Automation.ControlType]::Custom -and
                $bounds.Top -eq $top.Top -and $bounds.Width -ge $top.Width -and $bounds.Bottom -lt $last.Bottom - 1
        } | Select-Object -First 1
        $origin = [SmokeWindow+Point]::new()
        $null = [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)
        @{width=$image.Width; height=$image.Height; firstTop=$top.Top-$origin.Y; lastBottom=$last.Bottom-$origin.Y;
            filterTop=$filter.Top-$origin.Y; gap=$gap} | ConvertTo-Json | Set-Content (Join-Path $Work 'two-files.json') -Encoding UTF8
        # Windows exposes the entire checkbox even when the file list clips it.
        if ($clip -or $top.Height -ne $last.Height -or $last.Top -ne $top.Bottom -or $gap -lt 4) {
            throw "The second file is clipped at the initial window size (gap to the filter: $gap)"
        }
    } finally { $image.Dispose() }
    (Named $second -Actionable).SetFocus()
    $null = Wait-Until 'keyboard focus on the last file' { (Named $second -Actionable).Current.HasKeyboardFocus }
    # The private desktop does not own the foreground. Activate its verified import window
    # after moving keyboard focus so the screenshot includes the native focus outline.
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0086, [IntPtr]1, [IntPtr](-1)) -or
        -not [SmokeWindow]::PostMessage($windowHandle, 0x0006, [IntPtr]1, [IntPtr]::Zero) -or
        -not [SmokeWindow]::PostMessage($windowHandle, 0x0007, [IntPtr]::Zero, [IntPtr]::Zero)) { throw 'Focus event failed' }
    Wait-ForPaint -CheckFrame {
        param($focusImage)
        $focusImage.Save((Join-Path $Work 'two-files-focus.png'), [Drawing.Imaging.ImageFormat]::Png)
        $file = (Named $second -Actionable).Current
        if (-not $file.HasKeyboardFocus) { return 'The last file lost keyboard focus after activation' }
        $last = $file.BoundingRectangle
        $x = [int]($last.Left + $last.Width / 2 - $origin.X)
        $y = [int]($last.Top - $origin.Y)
        $inset = [Math]::Max(1, [Math]::Round($last.Height / 32))
        $upper = $focusImage.GetPixel($x, $y + $inset).ToArgb()
        $lower = $focusImage.GetPixel($x, $y + [int]$last.Height - 2 * $inset).ToArgb()
        $inside = $focusImage.GetPixel($x, $y + [int]($last.Height / 2)).ToArgb()
        if ($upper -eq $inside -or $lower -ne $upper) { return 'The two horizontal edges of the last file focus outline are not visible' }
    }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $torrent = if ($MultipleFiles) { 'Cartas.torrent' } else { 'Perfil de costa.torrent' }
    $title = if ($MultipleFiles) { 'Cartas' } else { 'Perfil de costa.txt' }
    $start.Arguments = '"' + (Join-Path $Work $torrent) + '"'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'private import' { $h=[SmokeWindow]::Find($app.Id); if ($h -ne [IntPtr]::Zero) { $h } } 25
    $layouts = if ($MultipleFiles) { 'detached-default' } else { 'attached', 'detached-default', 'detached' }
    foreach ($mode in $layouts) {
        if ($mode -eq 'detached-default') {
            if ($MultipleFiles) {
                $freePattern = $labels.free.Replace('{0}', '*')
                $null = Wait-Until 'both files and their destination have loaded in the attached review' {
                    (Named ($labels.select.Replace('{0}', 'Sur.txt')) -Actionable) -and
                        ((Controls) | Where-Object { (Label $_) -like $freePattern })
                }
                Wait-ForPaint
            }
            Invoke-Button $labels.detach
            $windowHandle = Wait-Until 'detached import' {
                $h = [SmokeWindow]::FindTitle($app.Id, "$($labels.title) · $title · RustTorrent")
                if ($h -ne [IntPtr]::Zero) { $h }
            }
        } elseif ($mode -eq 'detached') {
            [void][SmokeWindow]::MoveWindow($windowHandle, 40, 30, 490, 350, $true)
        }
        if ($MultipleFiles) { Check-FullInventory; continue }
        $null = Wait-Until 'category selector' { Named $labels.category }
        Capture-Import "$mode-before"
        Invoke-Button $labels.category
        $null = Wait-Until 'two long category names' { (Option-Node $names[0]) -and (Option-Node $names[1]) }
        Capture-Import "$mode-menu" -Menu
        $index = if ($mode -eq 'attached') { 0 } else { 1 }
        Invoke-Control $names[$index] { Option-Node $names[$index] }
        $folder = if ($index -eq 0) { 'Norte' } else { 'Sur' }
        $null = Wait-Until 'category switches the import folder' {
            (Get-UiDescription $windowHandle $labels.category) -ceq $names[$index] -and
            (Get-UiDescription $windowHandle $labels.folder) -eq (Join-Path $Work $folder)
        }
        Capture-Import "$mode-selected"
        if ($mode -ne 'detached') {
            Invoke-Button $labels.category
            Invoke-Control 'clear category' { Option-Node $labels.none }
            $null = Wait-Until 'reset to default category' { (Get-UiDescription $windowHandle $labels.category) -ceq $labels.none }
        }
    }
    if (-not $MultipleFiles) {
        $measurements | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $Work 'measurements.json') -Encoding UTF8
    }
    Invoke-Button $labels.cancel
    # The next process opens another torrent in this profile. Let Cancel finish
    # clearing the reviewed document before shutting the library down.
    $null = Wait-Until 'the import was cancelled' {
        [SmokeWindow]::FindTitle($app.Id, "$($labels.title) · $title · RustTorrent") -eq [IntPtr]::Zero
    }
    $manager = [SmokeWindow]::Find($app.Id)
    if ($manager -eq [IntPtr]::Zero -or
        -not [SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'The library did not exit cleanly after cancellation' }
    $exitCode = 0
} catch {
    $reason = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle) {
        try { $reason += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $reason | Set-Content (Join-Path $Work 'error.txt') -Encoding UTF8
} finally { if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() } }
exit $exitCode
