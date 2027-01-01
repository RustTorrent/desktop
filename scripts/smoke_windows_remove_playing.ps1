param([string]$Application, [string]$Work, [ValidateSet('embedded','detached')][string]$PlayerMode,
      [ValidateSet('keep','delete')][string]$Policy, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$metrics = [ordered]@{player=$PlayerMode; files=$Policy}

function Save-Frame([string]$name) {
    if (-not $Capture) { return }
    $bitmap = Get-WindowBitmap -IncludeCaption
    try { $bitmap.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $bitmap.Dispose() }
}

function Check-Disk([string]$phase) {
    [IO.File]::WriteAllText((Join-Path $Work "$phase.ready"), '')
    $null = Wait-Until "persisted session and exact file contents after $phase" {
        Test-Path -LiteralPath (Join-Path $Work "$phase.verified")
    }
}

function Find-Node([string]$name) {
    $root = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $name)
    $root.FindFirst($descendants, $condition)
}

function Activate([string]$name) {
    Invoke-Control $name { Find-Node $name }
}

function Film-Time {
    $timeline = Find-Node 'Posición de reproducción'
    if (-not $timeline) { return -1 }
    $range = $timeline.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
    [int][Math]::Floor($range.Current.Value / 1000)
}

function Window-Bounds([IntPtr]$handle) {
    $rect = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($handle, [ref]$rect)) { throw 'Missing native window bounds' }
    [Drawing.Rectangle]::FromLTRB($rect.Left, $rect.Top, $rect.Right, $rect.Bottom)
}

function Separate-Player {
    $windowHandle = $manager
    Activate 'Reproducir en una ventana separada'
    Wait-Until 'detached film window' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'Scene.avi · RustTorrent')
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
}

function Check-Film([IntPtr]$handle, [int]$previous, [string]$phase) {
    $windowHandle = $handle
    $null = Wait-Until "Film A has a decoded red frame and advances its clock after $phase" {
        (Film-Time) -gt $previous -and (Frame-Colour) -eq 'red'
    } 20
    Save-Frame $phase
}

function Open-Confirmation([string]$name) {
    $windowHandle = $manager
    Invoke-Control "select $name in the library" { Transfer-Row $name }
    Activate 'Quitar'
    $null = Wait-Until "removal choices for $name" {
        (Find-Node 'Quitar de la biblioteca y conservar archivos') -and (Find-Node 'Cancelar')
    }
    if ($PlayerMode -eq 'detached') { return $manager }
    Activate 'Separar diálogo en una ventana'
    $editor = Wait-Until "separate confirmation targeting $name" {
        $handle = [SmokeWindow]::FindTitle($app.Id, "Quitar transferencia · $name · RustTorrent")
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    $windowHandle = $film
    Activate 'Acoplar a la biblioteca'
    Check-Film $manager -1 'embedded-before-confirmation'
    $null = Wait-Until 'old detached player closed while the confirmation stays open' {
        -not [SmokeWindow]::IsWindowVisible($film) -and [SmokeWindow]::IsWindowVisible($editor)
    }
    return $editor
}

function Click-Footer([string]$action, [Diagnostics.Stopwatch]$timer) {
    # The underlying library toolbar also has "Quitar". Only the confirmation
    # action shares the baseline of Cancel and sits to its right.
    $rect = Wait-Until "enabled '$action' in the removal footer" {
        $cancel = Find-Node 'Cancelar'
        if (-not $cancel) { return }
        $bounds = $cancel.Current.BoundingRectangle
        if ($action -eq 'Cancelar') { return $bounds }
        foreach ($node in (Controls)) {
            if ($node.Current.Name -cne $action -or -not $node.Current.IsEnabled) { continue }
            $candidate = $node.Current.BoundingRectangle
            if ($candidate.Left -ge $bounds.Right -and [Math]::Abs($candidate.Top - $bounds.Top) -le 2) { return $candidate }
        }
    }
    # A synchronous UIA Invoke can take two seconds on an unshown desktop.
    # Time the native button release and target only this test window.
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if ($rect.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Missing footer geometry' }
    $x = [int](($rect.Left + $rect.Right) / 2 - $origin.X)
    $y = [int](($rect.Top + $rect.Bottom) / 2 - $origin.Y)
    if ($x -lt 0 -or $x -ge $client.Right -or $y -lt 0 -or $y -ge $client.Bottom) { throw 'Action is outside the client' }
    $point = [IntPtr](($y -shl 16) -bor $x)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point.ToInt64() + 1))
    foreach ($msg in 0x200, 0x201, 0x202) {
        if ($msg -eq 0x202) { $timer.Restart() }
        $keys = if ($msg -eq 0x201) { 1 } else { 0 }
        if (-not [SmokeWindow]::PostMessage($windowHandle, $msg, [IntPtr]$keys, $point)) { throw 'Footer click failed' }
    }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'test library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 15, 15, 1000, 700, $true)
    Play-LibraryFile 'Film A' 'Scene.avi'
    Check-Film $manager -1 'initial-frame'
    $film = Separate-Player
    $fullscreen = $PlayerMode -eq 'embedded' -and $Policy -eq 'delete'
    foreach ($phase in 'cancelled','other','active') {
        [IO.File]::WriteAllText((Join-Path $Work 'phase.txt'), $phase)
        $target = if ($phase -eq 'other') { 'Film B' } else { 'Film A' }
        $editor = Open-Confirmation $target
        $playback = if ($PlayerMode -eq 'embedded') { $manager } else { $film }
        if ($phase -eq 'active' -and $fullscreen) {
            Add-Type -AssemblyName System.Windows.Forms
            $windowHandle = $manager
            $original = Window-Bounds $manager
            $monitor = [Windows.Forms.Screen]::FromHandle($manager).Bounds
            $metrics.beforeFullscreen = $original.ToString()
            $metrics.fullscreenBounds = $monitor.ToString()
            Activate 'Pantalla completa (F)'
            $null = Wait-Until 'embedded film covers the monitor with the separate confirmation still open' {
                (Window-Bounds $manager) -eq $monitor -and (Frame-Colour) -eq 'red' -and
                    [SmokeWindow]::IsWindowVisible($editor)
            }
            Save-Frame 'fullscreen-before-removal'
        }
        $windowHandle = $editor
        $action = 'Quitar'
        if ($phase -ne 'active' -or $Policy -eq 'delete') {
            Activate 'Eliminar también los archivos del disco'
            $null = Wait-Until 'permanent delete available' { (Find-Node 'Eliminar archivos').Current.IsEnabled }
            $action = 'Eliminar archivos'
        }
        Save-Frame "confirm-$phase"
        if ($phase -eq 'active' -and $fullscreen -and (Window-Bounds $manager) -ne $monitor) {
            throw 'Focusing the separate confirmation already took the film out of fullscreen'
        }
        $timer = [Diagnostics.Stopwatch]::new()
        if ($phase -eq 'cancelled') { $action = 'Cancelar' }
        Click-Footer $action $timer
        if ($phase -eq 'active') {
            [IO.File]::WriteAllText((Join-Path $Work 'active.ready'), '')
            if ($PlayerMode -eq 'detached') {
                $null = Wait-Until 'detached player window disappears' { -not [SmokeWindow]::IsWindowVisible($film) }
            } else {
                $windowHandle = $manager
                $null = Wait-Until 'embedded red film disappears from the manager' { (Frame-Colour) -ne 'red' }
                $windowHandle = $editor
            }
            $metrics.playerGoneMs = $timer.ElapsedMilliseconds
        }
        if ($editor -ne $manager) {
            $null = Wait-Until "separate confirmation closes after $phase" { -not [SmokeWindow]::IsWindowVisible($editor) }
        } else {
            $null = Wait-Until "attached confirmation closes after $phase" {
                -not (Find-Node 'Quitar de la biblioteca y conservar archivos')
            }
        }
        $metrics["${phase}DialogMs"] = $timer.ElapsedMilliseconds
        if ($phase -ne 'active') {
            $windowHandle = $playback
            $before = Film-Time
            Check-Film $playback $before "continues-$phase"
            if ($phase -eq 'other') {
                Seek-Timeline 150
                $null = Wait-Until 'playing film decodes its green scene after the other transfer is deleted' {
                    (Film-Time) -ge 150 -and (Frame-Colour) -eq 'green'
                }
                Save-Frame 'surviving-green-scene'
                Seek-Timeline 5
                Check-Film $playback 5 'surviving-red-scene'
            }
            Check-Disk $phase
            if ($PlayerMode -eq 'embedded') { $film = Separate-Player }
        } else {
            $windowHandle = $manager
            $null = Wait-Until 'manager returned without an embedded or detached film' {
                (Find-Node 'Completadas').Current.IsEnabled -and -not (Find-Node 'Superficie de vídeo') -and
                    [SmokeWindow]::FindTitle($app.Id, 'Scene.avi · RustTorrent') -eq [IntPtr]::Zero
            } 12
            $metrics.managerObservedMs = $timer.ElapsedMilliseconds
            if ($fullscreen) {
                $null = Wait-Until 'manager restores the pre-fullscreen position and size' {
                    (Window-Bounds $manager) -eq $original
                }
                $metrics.afterFullscreen = (Window-Bounds $manager).ToString()
            }
            $null = Wait-Until 'both transfer rows are gone' {
                -not (Transfer-Row 'Film A') -and -not (Transfer-Row 'Film B')
            }
            Save-Frame 'manager-after-removal'
            Check-Disk 'active'
        }
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $metrics.managerBoundsOnFailure = (Window-Bounds $manager).ToString()
            Save-Frame 'failure'
            $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
        } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    $metrics | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $Work 'result.json') -Encoding UTF8
    if ($app -and -not $app.HasExited) { $app.Kill(); $null = $app.WaitForExit(10000) }
}
exit $result
