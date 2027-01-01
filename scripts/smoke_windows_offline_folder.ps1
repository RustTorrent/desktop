# Native UI worker for smoke_windows_offline_folder.py, on its isolated desktop.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$Prime, [switch]$Locate, [switch]$Baseline)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$start = [Diagnostics.ProcessStartInfo]::new()
$start.FileName = $Application
$start.WorkingDirectory = Split-Path -LiteralPath $Application
$start.UseShellExecute = $false
$start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
$saved = Get-Content -LiteralPath (Join-Path $Work 'profile/session/session.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$destination = $saved.torrents.'0'.output_folder

function Open-Library([switch]$Offline) {
    $script:restartHandle = [IntPtr]::Zero
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'library window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { return $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 52, 48, 1040, 720, $true)
    $null = Wait-Until 'independent transfer in the restored library' { Named 'Cuaderno del puerto.txt' } 30
    if (Named 'Cerrar detalle') { Invoke-Button 'Cerrar detalle' }
    if ($Offline) {
        $null = Wait-Until 'offline transfer reports its progress as unverified' {
            (Get-UiDescription $windowHandle 'Atlas de costa') -like '*Sin verificar*'
        }
    }
    Invoke-Button 'Atlas de costa'
}

function Close-Library {
    if (-not [SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000)) { throw 'RustTorrent did not close normally' }
    if ($restartHandle -ne [IntPtr]::Zero) {
        [uint32]$code = 0
        if (-not [OfflineRestart]::GetExitCodeProcess($restartHandle, [ref]$code) -or $code -ne 0) {
            throw 'The restarted RustTorrent exited abnormally'
        }
    } elseif ($app.ExitCode -ne 0) { throw 'RustTorrent exited abnormally' }
}

function Confirm-PausedPieces {
    $null = Wait-Until 'recovered transfer is in manual pause' { (Named 'Reanudar').Current.IsEnabled } 30
    Invoke-Button 'Piezas'
    $null = Wait-Until 'eight verified pieces from the original disk' { Named '8 de 30 piezas verificadas' } 30
}

function Confirm-Offline {
    $null = Wait-Until 'offline destination, disabled folder action and enabled retry' {
        $folder = Named 'Abrir carpeta de descarga'
        (Named 'Reintentar').Current.IsEnabled -and (Named 'La carpeta de descarga ya no está disponible.') -and
            (Named $destination) -and (Get-UiDescription $windowHandle 'Abrir carpeta de descarga') -ceq $destination -and
            $folder -and -not $folder.Current.IsEnabled
    }
}

$result = 1
try {
    if ($Prime) {
        Open-Library
        Confirm-PausedPieces
        Close-Library
        exit 0
    }
    Open-Library -Offline
    Confirm-Offline
    if ($Capture -and (-not $Locate -or $Baseline)) {
        $image = Get-WindowBitmap
        try { $image.Save((Join-Path $Work 'offline.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
    Invoke-Button 'Reintentar'
    # The inspector already shows the failure. Wait for the attempted retry's
    # own result before closing this session.
    $null = Wait-Until 'the offline retry has returned its error' { Named 'Cerrar' }
    Confirm-Offline
    Close-Library

    Open-Library -Offline
    Confirm-Offline
    if ($Baseline) {
        if (Named 'Localizar carpeta…') { throw 'This build already offers recovery at a new location' }
        Close-Library
        exit 0
    }
    if ($Locate) {
        . (Join-Path $PSScriptRoot 'smoke_windows_file_picker.ps1')
        . (Join-Path $PSScriptRoot 'smoke_windows_offline_locate.ps1')
        Choose-RelocatedData
    } else {
        [IO.File]::WriteAllText((Join-Path $Work 'reconnect'), '')
        $null = Wait-Until 'folder reconnected' { Test-Path -LiteralPath (Join-Path $Work 'reconnected') }
        $null = Wait-Until 'folder is available again in the inspector' {
            (Named 'La carpeta de descarga está disponible.') -and (Named 'Reintentar').Current.IsEnabled
        }
        Invoke-Button 'Reintentar'
    }
    Confirm-PausedPieces
    Close-Library

    Open-Library
    Confirm-PausedPieces
    [IO.File]::WriteAllText((Join-Path $Work 'resume'), '')
    $null = Wait-Until 'the manual pause and saved destination are intact' { Test-Path -LiteralPath (Join-Path $Work 'resume-checked') }
    Invoke-Button 'Reanudar'
    $null = Wait-Until 'all selected pieces on disk after explicit resume' { Test-Path -LiteralPath (Join-Path $Work 'downloaded') } 40
    Close-Library
    $result = 0
} catch {
    $detail = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $detail += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $detail | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
