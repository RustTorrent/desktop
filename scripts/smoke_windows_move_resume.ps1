# Confirm the protected folder in the native library without launching Explorer.
param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$case = Get-Content -LiteralPath (Join-Path $Work 'protected.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$start = [Diagnostics.ProcessStartInfo]::new()
$start.FileName = $Application
$start.WorkingDirectory = Split-Path -LiteralPath $Application
$start.UseShellExecute = $false
$start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'

function Confirm-RecoveryLocation {
    $null = Wait-Until 'the recovery action points to the folder with the sole remaining staged copy' {
        $button = Named 'Abrir carpeta de recuperación'
        $button -and $button.Current.IsEnabled -and
            (Get-UiDescription $windowHandle 'Abrir carpeta de recuperación') -eq $case.recovery -and
            (Test-Path -LiteralPath (Join-Path $case.recovery $case.file) -PathType Leaf)
    } 25
}

$app = $null
$windowHandle = [IntPtr]::Zero
try {
    foreach ($cancel in @($true, $false)) {
        $app = [Diagnostics.Process]::Start($start)
        $windowHandle = Wait-Until 'private library window' {
            $handle = [SmokeWindow]::Find($app.Id)
            if ($handle -ne [IntPtr]::Zero) { $handle }
        } 30
        [void][SmokeWindow]::MoveWindow($windowHandle, 48, 48, 1040, 720, $true)
        if (-not (Named 'Cerrar detalle')) { Invoke-Button 'Coastal survey' 30 }
        Invoke-Button 'Archivos'
        Confirm-RecoveryLocation
        if ($cancel) {
            if ($case.holdMarker) {
                [IO.File]::WriteAllText((Join-Path $Work 'recovery-visible'), '')
                $null = Wait-Until 'the supervisor checked the protected bytes and released the move marker' {
                    Test-Path -LiteralPath (Join-Path $Work 'marker-released')
                }
                Confirm-RecoveryLocation
            }
            $null = Wait-Until 'the library explains why it kept the staged file' {
                (Controls) | Where-Object { (Label $_) -like 'Faltaba un archivo en el origen.*' } | Select-Object -First 1
            }
            Invoke-Button 'Cancelar traslado'
            $null = Wait-Until 'move cancelled while the recovery folder remains available' {
                -not (Named 'Cancelar traslado') -and (Named 'Abrir carpeta de recuperación')
            }
            Confirm-RecoveryLocation
        } elseif (Named 'Cancelar traslado') {
            throw 'Cancelled move reappeared after relaunch'
        }
        if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
            -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Private library did not close normally' }
    }
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        # Let the isolated app release session.active before the supervisor
        # removes the profile. Keep the original UI failure in the report.
        try {
            if ([SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)) {
                $null = $app.WaitForExit(5000)
            }
        } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
}
