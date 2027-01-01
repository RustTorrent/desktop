param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$setup = Get-Content -Raw -LiteralPath (Join-Path $Work 'counter.json') | ConvertFrom-Json
$trace = [Collections.Generic.List[string]]::new()
$app = $null
$windowHandle = [IntPtr]::Zero

function Control([string]$name) {
    $window = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $name)
    $window.FindFirst($descendants, $condition)
}

function Read-Counter {
    $image = Get-WindowBitmap
    try {
        # The 160:96 chart fills the window horizontally; the bars occupy
        # its upper three quarters. Sample the client midpoint away from chrome.
        $levels = @(for ($i = 0; $i -lt 20; $i++) {
            $image.GetPixel([int][Math]::Floor(($i + .5) * $image.Width / 20), [int]($image.Height / 2)).R
        })
        for ($i = 0; $i -lt 3; $i++) {
            $step = $levels[$i + 1] - $levels[$i]
            if ($step -lt 11 -or $step -gt 74) { return -1 }
        }
        $id = 0
        for ($i = 4; $i -lt 20; $i += 2) {
            $a, $b = $levels[$i], $levels[$i + 1]
            if ([Math]::Min($a, $b) -gt 60 -or [Math]::Max($a, $b) -lt 190) { return -1 }
            $id = 2 * $id + [int]($a -gt $b)
        }
        return $id
    } finally { $image.Dispose() }
}

function Seek-Frame($target) {
    $null = Wait-Until "set slider to $($target.ms)" {
        $slider = Control 'Posición de reproducción'
        if (-not $slider -or -not $slider.Current.IsEnabled) { return $false }
        if (-not $slider.Current.HasKeyboardFocus) { $slider.SetFocus(); return $false }
        $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).SetValue($target.ms)
        return $true
    }
    $null = Wait-Until "paused screen ID $($target.id) at $($target.ms)" {
        (Read-Counter) -eq $target.id -and (Control 'Reproducir (Espacio)')
    }
}

$exitCode = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native library' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 24, 24, 960, 640, $true)) { throw 'Could not position player' }
    Invoke-Button 'Contador'
    Invoke-Button 'Piezas'
    $null = Wait-Until $setup.piece_label { Control $setup.piece_label } 25
    Invoke-Button 'Archivos'
    Play-FileRow 'Contador.mkv'
    $null = Wait-Until 'identified moving native video' { (Read-Counter) -gt 0 } 20
    for ($trial = 0; $trial -lt $setup.sequences.Count; $trial++) {
        Invoke-Control 'Pausar (Espacio)' { Control 'Pausar (Espacio)' }
        foreach ($target in $setup.sequences[$trial]) { Seek-Frame $target }
        # A native provisional frame can happen to have the same pixels. Confirm
        # the auxiliary exact still has arrived before observing its handoff.
        Invoke-Button 'Imagen'
        Invoke-Button 'Estadísticas de reproducción'
        $null = Wait-Until "precise still at $($target.pts) ms" {
            $labels = @((Controls) | ForEach-Object { Label $_ })
            $index = [Array]::IndexOf($labels, 'PTS del fotograma')
            $index -ge 0 -and $labels[$index + 1] -eq "$($target.pts) ms"
        }
        Invoke-Button 'Cerrar estadísticas'
        $null = Wait-Until 'unobscured held still' { -not (Control 'Cerrar estadísticas') -and (Read-Counter) -eq $target.id }
        $resume = (Control 'Reproducir (Espacio)').GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
        $invoke = [Delegate]::CreateDelegate([Action], $resume, 'Invoke')
        $initial = Read-Counter
        $trace.Add("$trial -1 $initial")
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $activation = [Threading.Tasks.Task]::Run([Action]$invoke)
        do {
            $id = Read-Counter
            $trace.Add("$trial $($watch.ElapsedMilliseconds) $id")
            Start-Sleep -Milliseconds 4
        } while ($id -lt $target.id + 12 -and $watch.ElapsedMilliseconds -lt 9000)
        if (-not $activation.Wait(5000)) { throw 'The accessible Resume action timed out' }
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    Invoke-Button 'Piezas'
    $null = Wait-Until 'same verified pieces after playback' { Control $setup.piece_label }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'The native app did not close normally' }
    $exitCode = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        try { $details += "`nLast chart ID: $(Read-Counter)" } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    $trace | Set-Content -LiteralPath (Join-Path $Work 'frames.tsv') -Encoding ASCII
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $exitCode
