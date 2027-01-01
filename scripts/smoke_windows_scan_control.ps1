# Native UI Automation worker on the isolated desktop created by the Python fixture.
param([string]$Application, [string]$Work, [int]$PieceCount, [switch]$PlayerMode, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class ScanIo {
    [StructLayout(LayoutKind.Sequential)] private struct Counters {
        public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes;
    }
    [DllImport("kernel32.dll", SetLastError=true)]
    private static extern bool GetProcessIoCounters(IntPtr process, out Counters value);
    public static ulong ReadBytes(IntPtr process) {
        Counters value;
        if (!GetProcessIoCounters(process, out value)) throw new Win32Exception();
        return value.ReadBytes;
    }
}
'@
$app = $null
$windowHandle = [IntPtr]::Zero

function Phase([string]$name) {
    [IO.File]::WriteAllText((Join-Path $Work 'phase.txt'), $name)
}

function Scan-Percent([string]$prefix) {
    foreach ($node in (Controls)) {
        $label = [string](Label $node)
        if ($label -and $label.StartsWith($prefix) -and $label -match '(\d+)\s*%') { return [int]$Matches[1] }
    }
}

function Wait-Pieces([int]$verified) {
    $null = Wait-Until "verified map $verified / $PieceCount" { Named "$verified de $PieceCount piezas verificadas" } 90
}

function Named-Action([string]$name) {
    $window = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    if ($window.Current.ProcessId -ne $app.Id) { throw 'Window owner changed' }
    $filter = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $name)
    $window.FindFirst($descendants, $filter)
}

function Blue-Scene([string]$transport) {
    $labels = @((Controls) | ForEach-Object { Label $_ })
    if ($labels -cnotcontains $transport) { return }
    $clock = $labels | Where-Object { $_ -match '^Ir a un momento \(Ctrl\+G\) · \d+:\d\d$' } | Select-Object -First 1
    if ($clock -notmatch '(\d+):(\d\d)$') { return }
    $seconds = 60 * [int]$matches[1] + [int]$matches[2]
    $image = Get-WindowBitmap
    try {
        $pixel = $image.GetPixel([int]($image.Width * .38), [int]($image.Height * .49))
        if ($pixel.B -gt 145 -and $pixel.R -lt 100 -and $pixel.G -lt 110) { return $seconds }
    } finally { $image.Dispose() }
}

function Save-SuspendedWindow {
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work 'paused.png'), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    Phase 'Opening the private library'
    $windowHandle = Wait-Until 'private library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 35
    $manager = $windowHandle
    $initialVerified = $PieceCount - 1
    $downloadControl = 'Reanudar'
    if ($PlayerMode) {
        $initialVerified = $PieceCount
        $downloadControl = 'Pausar'
        $null = Wait-Until 'library restored after checking all sample files' { Named 'Archivo de campo' } 90
        Phase 'Starting AVI playback'
        Play-LibraryFile 'Archivo de campo' 'Escena.avi'
        $null = Wait-Until 'playing transport for the local AVI' { Named 'Pausar (Espacio)' } 40
        Invoke-Button 'Avanzar 10 s (→)'
        $null = Wait-Until 'playing the blue scene after the red introduction' {
            (Blue-Scene 'Pausar (Espacio)') -ge 7
        } 60
        Invoke-Button 'Pausar (Espacio)'
        $pausedTime = Wait-Until 'paused blue scene' { Blue-Scene 'Reproducir (Espacio)' }
        Phase "Detaching the paused scene at $pausedTime seconds"
        Invoke-Button 'Reproducir en una ventana separada'
        $player = Wait-Until 'detached AVI player' {
            $handle = [SmokeWindow]::FindTitle($app.Id, 'Escena.avi · RustTorrent')
            if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
        }
        $windowHandle = $player
        $null = Wait-Until 'same paused scene in detached player' {
            [Math]::Abs((Blue-Scene 'Reproducir (Espacio)') - $pausedTime) -le 1
        }
        $windowHandle = $manager
    } else {
        Invoke-Button 'Archivo de campo' 90
    }
    Invoke-Button 'Piezas'
    Phase 'Reading the initial piece map'
    Wait-Pieces $initialVerified
    $null = Wait-Until 'original download state' { (Named $downloadControl).Current.IsEnabled }
    [IO.File]::WriteAllText((Join-Path $Work 'ready'), '')
    $null = Wait-Until 'newly damaged piece on disk' { Test-Path -LiteralPath (Join-Path $Work 'changed') }

    $startingReads = [ScanIo]::ReadBytes($app.Handle)
    Invoke-Control 'start local verification' { Named-Action 'Verificar datos locales' }
    Phase 'Verifying the modified files'
    # A fast drive can process thousands of file opens between two UI snapshots.
    # Act as soon as the process has read two pieces, then confirm the engine's
    # own nonzero percentage once the click has taken effect.
    Invoke-Control 'suspend the check after real reads begin' {
        if (([ScanIo]::ReadBytes($app.Handle) - $startingReads) -ge 128KB) { Named-Action 'Pausar verificación' }
    } 35
    $paused = Wait-Until 'acknowledged verification suspension and progress' {
        $pct = Scan-Percent 'Verificación en pausa'
        if ($pct -gt 0 -and $pct -lt 100 -and (Named 'Continuar verificación').Current.IsEnabled) { $pct }
    }
    Phase "Verification suspended at $paused%"
    $null = Wait-Until 'independent transfer action while the disk check is paused' {
        (Named $downloadControl).Current.IsEnabled
    }
    Invoke-Button 'Trackers'
    $null = Wait-Until 'private torrent tracker inspector' { Named 'Sin trackers.' }
    Invoke-Button 'Piezas'
    $null = Wait-Until 'piece inspector reopened' { Named 'Elegir archivo' }
    if ($Capture -and -not $PlayerMode) { Save-SuspendedWindow }

    # Sample across multiple library refreshes. Process I/O independently detects
    # a scanner that keeps reading behind a frozen progress label.
    $before = [ScanIo]::ReadBytes($app.Handle)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $progressError = $null
    do {
        Start-Sleep -Milliseconds 500
        $current = Scan-Percent 'Verificación en pausa'
        if ($current -ne $paused) { $progressError = "Acknowledged suspension moved from $paused% to $current%" }
    } while ($timer.Elapsed.TotalSeconds -lt 3)
    $reads = [ScanIo]::ReadBytes($app.Handle) - $before
    if ($reads -gt 64KB) { throw "The suspended application read $reads bytes during the idle sample" }
    if ($PlayerMode) {
        $windowHandle = $player
        Phase 'Continuing verification through the detached player'
        $null = Wait-Until 'player offers to continue the suspended check' { (Named 'Continuar comprobación').Current.IsEnabled }
        if ($Capture) { Save-SuspendedWindow }
        Invoke-Button 'Continuar comprobación'
        $windowHandle = $manager
    } else {
        Phase 'Continuing verification through the library'
        Invoke-Button 'Continuar verificación'
    }
    $null = Wait-Until 'increasing verification progress after continue' {
        (Scan-Percent 'Verificando datos locales') -gt $paused -or (Named 'Verificación completada')
    } 60
    Wait-Pieces ($initialVerified - 1)
    $null = Wait-Until 'exact verification loss and original download state' {
        (Named 'Verificación completada') -and (Named 'Datos que han dejado de ser válidos: 64,0 KiB') -and
            (Named $downloadControl).Current.IsEnabled
    }
    $sceneResult = ''
    if ($PlayerMode) {
        $windowHandle = $player
        $restored = Wait-Until 'same detached player restores the verified blue scene and pause' {
            $time = Blue-Scene 'Reproducir (Espacio)'
            if ($time -and [Math]::Abs($time - $pausedTime) -le 1 -and
                [SmokeWindow]::FindTitle($app.Id, 'Escena.avi · RustTorrent') -eq $player) { $time }
        } 30
        Start-Sleep -Milliseconds 2200
        if ((Blue-Scene 'Reproducir (Espacio)') -ne $restored) { throw 'Paused playback drifted after verification' }
        $sceneResult = " The detached player continued the check and held the paused blue scene at $restored seconds."
    }
    if (-not [SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not exit normally after the verification'
    }
    if ($progressError) { throw "$progressError. Scan completed.$sceneResult" }
    "Verification held at $paused% through a tracker/piece tab round trip and a three-second idle sample ($reads process bytes read). The scan continued to completion.$sceneResult" |
        Set-Content -LiteralPath (Join-Path $Work 'result.txt') -Encoding UTF8
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
