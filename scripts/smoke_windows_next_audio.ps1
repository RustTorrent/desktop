param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'fixture.json') | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero
$result = 1

function Test-Preparation($value) {
    if (-not (Named 'Inicio del siguiente')) { return $false }
    $node = Named $value
    if (-not $node) { return $false }
    $description = $node.Current.HelpText
    if (-not $description) { $description = Get-UiDescription $windowHandle $value }
    return $description -ceq $case.next
}

function Save-PlayerImage($phase) {
    if (-not $Capture) { return }
    $image = Get-WindowBitmap
    try { $image.Save((Join-Path $Work "$phase.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'isolated library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    Invoke-Button $case.title 30
    Invoke-Button 'Archivos'
    $null = Wait-Until 'loopback peer advertising the missing pieces' {
        Test-Path -LiteralPath (Join-Path $Work 'peer-ready')
    } 40
    Play-FileRow $case.first
    $null = Wait-Until 'the red clip playing before unchoking the peer' {
        (Playback-Time) -ge 3 -and (Frame-Colour) -eq 'red'
    } 24
    Invoke-Button 'Imagen'
    Invoke-Button 'Estadísticas de reproducción'
    $null = Wait-Until "$($case.pending) before allowing any requests" { Test-Preparation $case.pending }
    [IO.File]::WriteAllText((Join-Path $Work 'offer'), '')
    $clock = Wait-Until "$($case.complete) after exactly three deliveries during the first clip" {
        if ((Test-Path -LiteralPath (Join-Path $Work 'delivered')) -and (Test-Preparation $case.complete)) {
            $time = Playback-Time
            if ($time -ge 3 -and $time -lt $case.duration -and (Named $case.first)) { $time }
        }
    }
    Save-PlayerImage 'prepared'
    Invoke-Button 'Cerrar estadísticas'
    $report = "$($case.pending) -> $($case.complete) at first track second $clock."
    $null = Wait-Until 'automatic handoff to the second track after EOF' {
        (Named $case.next) -and -not (Named $case.first)
    } 38
    if ($case.missingIndex) {
        $null = Wait-Until 'the second track waiting for the missing M4A index' {
            (Named 'Esperando piezas del torrent') -and (Playback-Time) -lt 1
        }
        Start-Sleep -Milliseconds 2000
        if ((Playback-Time) -ge 1 -or -not (Named 'Esperando piezas del torrent')) {
            throw 'The M4A wait was only transient'
        }
        $report += ' The second track waited for the missing M4A index.'
    } else {
        $at = Wait-Until 'the second track clock starts' {
            $time = Playback-Time
            if ($time -ge 1 -and $time -lt 12) { $time }
        }
        $later = Wait-Until 'the second audio clock advances without further deliveries' {
            $time = Playback-Time
            if ($time -ge $at + 2 -and (Named $case.next) -and (Named 'Pausar (Espacio)')) { $time }
        }
        $report += " Second track advanced from $at to $later seconds."
    }
    Save-PlayerImage 'handoff'
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'library after closing the player' { (Named 'Abrir torrent').Current.IsEnabled }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'Library did not close normally'
    }
    [IO.File]::WriteAllText((Join-Path $Work 'result.txt'), $report)
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    $report = Join-Path $Work 'error.txt'
    $details | Set-Content -LiteralPath $report -Encoding UTF8
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { (((Controls) | ForEach-Object { Label $_ }) -join ' | ') | Add-Content -LiteralPath $report -Encoding UTF8 } catch {}
    }
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
