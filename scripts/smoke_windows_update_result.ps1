# Run on the isolated desktop created by smoke_windows_update_result.py.
param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')

function Test-Receipt([string]$case, [string]$target, [string]$outcome, [string]$title, [bool]$retry) {
    $profileDir = Join-Path $Work $case
    $null = New-Item -ItemType Directory -Path $profileDir
    [IO.File]::WriteAllText((Join-Path $profileDir 'language.json'), '"es"')
    [IO.File]::WriteAllText((Join-Path $profileDir 'native-updates.json'), '{"check":false,"install":false}')
    [IO.File]::WriteAllText((Join-Path $profileDir 'library-view.json'),
        '{"theme":"dark","desktop_notifications":false,"close_to_tray":false}')
    $path = Join-Path $profileDir 'update-result.json'
    [IO.File]::WriteAllText($path, (@{version=$target;outcome=$outcome} | ConvertTo-Json -Compress))
    $start = [Diagnostics.ProcessStartInfo]::new($Application)
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    $app = [Diagnostics.Process]::Start($start)
    try {
        $windowHandle = Wait-Until 'private library' {
            $hwnd = [SmokeWindow]::Find($app.Id)
            if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
        } 25
        Invoke-Button 'Completadas'
        $null = Wait-Until "consumption of $case receipt" { -not (Test-Path -LiteralPath $path) }
        Invoke-Button 'Notificaciones'
        $null = Wait-Until "notice for $case" { Named $title }
        $action = 'Abrir ajustes de actualización'
        if ($Capture) {
            Start-Sleep -Milliseconds 200
            $frame = Get-WindowBitmap -IncludeCaption
            try { $frame.Save((Join-Path $Work "receipt-$case.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $frame.Dispose() }
        }
        if ($retry) {
            Invoke-Button $action
            $null = Wait-Until 'Update settings' { (Named 'Versión instalada') -and (Named 'Buscar actualización' -Actionable) }
            Invoke-Button 'Cancelar'
        } elseif (Named $action -Actionable) {
            throw "Unexpected retry for $case"
        }
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
            -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw "Failed to exit after $case" }
    } finally {
        if (-not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
        $app.Dispose()
    }
}

try {
    $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($Application).ProductVersion
    if ($version -notmatch '^(\d+)\.(\d+)\.(\d+)(?:[-+].+)?$') { throw 'Missing application version' }
    $next = '{0}.{1}.{2}' -f $Matches[1], $Matches[2], ([int]$Matches[3] + 1)
    Test-Receipt 'older' $next 'installed' 'Windows no pudo instalar la actualización' $true
    Test-Receipt 'current' $version 'installed' 'No hay avisos recientes.' $false
    Test-Receipt 'busy' $next 'busy' 'Hay otra instalación en curso' $true
    Test-Receipt 'restart' $next 'restart' 'La actualización requiere reiniciar Windows' $false
} catch {
    "$_ $($_.ScriptStackTrace)" | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding utf8
    exit 1
}
