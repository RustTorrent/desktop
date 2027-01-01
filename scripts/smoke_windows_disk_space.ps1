param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$filter = $case.labels.'Espacio en disco'
$windowHandle = [IntPtr]::Zero
$app = $null

function Resize-Library([int]$width, [int]$height) {
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    [void][SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer)
    [void][SmokeWindow]::GetClientRect($windowHandle, [ref]$client)
    $w = $outer.Right - $outer.Left + $width - $client.Right
    $h = $outer.Bottom - $outer.Top + $height - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 70, 45, $w, $h, $true)) { throw 'Cannot size library' }
    Start-Sleep -Milliseconds 350
    [void][SmokeWindow]::GetClientRect($windowHandle, [ref]$client)
    if ($client.Right -ne $width -or $client.Bottom -ne $height) { throw 'Wrong client size' }
}

function Save-Frame([string]$name) {
    Start-Sleep -Milliseconds 260
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $Work "space-$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Click-Item([string]$name) {
    $item = Wait-Until $name { Named $name -Actionable }
    $rect = $item.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if ($rect.IsEmpty -or -not $item.Current.IsEnabled -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw "Not clickable $name" }
    $x = [int]($rect.Left + $rect.Width / 2 - $origin.X)
    $y = [int]($rect.Top + $rect.Height / 2 - $origin.Y)
    $point = [IntPtr](($y -shl 16) -bor $x)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point.ToInt64() + 1))
    foreach ($message in 0x200,0x201,0x202) {
        if (-not [SmokeWindow]::PostMessage($windowHandle, $message, [IntPtr][int]($message -eq 0x201), $point)) {
            throw "Click failed $name"
        }
    }
    Start-Sleep -Milliseconds 240
}

function Test-Rows([string]$expected) {
    $visible = foreach ($item in (Controls)) {
        if ($case.names -ccontains $item.Current.Name -and
            $item.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsTogglePatternAvailableProperty)) {
            [array]::IndexOf($case.names, $item.Current.Name)
        }
    }
    return (($visible | Sort-Object) -join '') -ceq $expected
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new($Application)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'isolated manager' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    Resize-Library 1120 720
    $null = Wait-Until 'two held and two ordinary transfers' {
        (Test-Rows '0123') -and (Named $filter) -and
            (Get-UiDescription $windowHandle $case.names[1] -Focusable) -eq $case.labels.'En pausa por espacio'
    } 25
    Click-Item $filter
    $null = Wait-Until 'only held imports in the sidebar filter' { Test-Rows '13' }
    Save-Frame 'sidebar'
    $reference = (Named $filter -Actionable).Current.BoundingRectangle
    foreach ($width in 968,930) {
        Resize-Library $width 540
        $item = Wait-Until 'disk filter in narrow sidebar' { Named $filter -Actionable }
        Save-Frame "sidebar-$width"
        $bounds = $item.Current.BoundingRectangle
        if ($bounds.IsEmpty -or $bounds.Width -lt $reference.Width - 1 -or -not (Test-Rows '13')) {
            throw "Disk filter lost its label or selection at width $width ($bounds vs $reference)"
        }
    }
    Click-Item $case.labels.'Todas'
    $null = Wait-Until 'back to all' { Test-Rows '0123' }
    Resize-Library 680 470
    Click-Item $case.labels.'Filtros'
    $null = Wait-Until 'disk filter in compact menu' { Named $filter -Actionable }
    Save-Frame 'menu'
    $option = (Named $filter -Actionable).Current.BoundingRectangle
    if ($option.IsEmpty -or $option.Width -gt 260 -or $option.Height -lt 28) {
        throw "Unexpected filter target at 680 x 470 and 100% scale ($option)"
    }
    Click-Item $filter
    $null = Wait-Until 'only held rows in compact window' { Test-Rows '13' }
    Click-Item $case.names[1]
    $null = Wait-Until 'resume first held download' { (Named $case.labels.'Reanudar ahora').Current.IsEnabled }
    Save-Frame 'compact'
    Click-Item $case.labels.'Reanudar ahora'
    $null = Wait-Until 'one held download remains' { Test-Rows '3' }
    Resize-Library 1120 720
    Click-Item $filter
    $null = Wait-Until 'sole transfer is selected for review' { (Named $case.labels.'Reanudar ahora').Current.IsEnabled }
    Save-Frame 'single'
    Click-Item $case.labels.'Reanudar ahora'
    $null = Wait-Until 'clean filter does not reveal other transfers' {
        (Test-Rows '') -and (Named $case.labels.'No quedan transferencias pendientes por espacio.')
    }
    Save-Frame 'resolved'
    Click-Item $case.labels.'Ver todas las transferencias'
    $null = Wait-Until 'all four return and filter disappears' { (Test-Rows '0123') -and -not (Named $filter) }
    Save-Frame 'all'
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(15000) -or $app.ExitCode) { throw 'Failed to close' }
    $code = 0
} catch {
    $detail = ($_ | Out-String) + $_.ScriptStackTrace
    try { Save-Frame 'failed' } catch {}
    try { $detail += [Environment]::NewLine + ((Controls | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    $detail | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    $code = 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill() }
}
exit $code
