# UI Automation worker for the loopback download health scenarios.
param([string]$Application, [string]$Work, [switch]$NoTracker, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero

function Signal($name) { [IO.File]::WriteAllText((Join-Path $Work $name), '') }
function Has-Signal($name) { Test-Path -LiteralPath (Join-Path $Work $name) }
function Healthy-Inspector([switch]$Active) {
    $labels = @((Controls) | ForEach-Object { Label $_ })
    ($labels -ccontains 'Apendice.txt') -and (-not $Active -or ($labels -ccontains 'Pausar')) -and
        ($labels -cnotcontains 'Añadir tracker…') -and ($labels -cnotcontains 'Sin pares conectados') -and
        ($labels -cnotcontains 'Pares conectados, sin recibir datos')
}
function Tracker-Report($pattern) {
    foreach ($node in (Controls)) {
        if ((Label $node) -like "*127.0.0.1*$pattern*") { return $true }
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
    $windowHandle = Wait-Until 'native library window' {
        $hwnd = [SmokeWindow]::Find($app.Id)
        if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 64, 48, 830, 620, $true)
    Invoke-Button 'Atlas de costa' 25
    Invoke-Button 'Archivos'
    $null = Wait-Until 'paused transfer without a diagnosis' { Healthy-Inspector }
    Invoke-Button 'Reanudar'

    if ($NoTracker) {
        Invoke-Button 'Añadir tracker…' 15
        $null = Wait-Until 'tracker editor for the selected private transfer' {
            $entry = (Controls) | Where-Object {
                $_.Current.Name -ceq 'Direcciones de trackers' -and
                    $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and $_.Current.IsEnabled
            } | Select-Object -First 1
            $entry -and (Named 'Editar trackers') -and (Named 'Aplicar a la lista')
        }
        Invoke-Button 'Cancelar'
        $null = Wait-Until 'same transfer after closing the editor' { Named 'Añadir tracker…' }
    } else {
        $null = Wait-Until 'loopback tracker refused the announce' { Has-Signal 'refused' }
        $null = Wait-Until 'grace period after resuming' { Healthy-Inspector }
        Invoke-Button 'Trackers'
        $null = Wait-Until 'HTTP denial, retry schedule and unknown swarm counts' {
            Tracker-Report 'Acceso denegado (HTTP 403)*Reintento*Seeders —*Leechers —'
        }
        Signal 'allow-announces'
        $null = Wait-Until 'automatic retry reached the tracker' { Has-Signal 'announced' } 35
        $null = Wait-Until 'successful announce replaced the refusal with actual counts' {
            (Tracker-Report 'Anuncio recibido*Seeders 0*Leechers 1') -and -not (Tracker-Report '*HTTP 403')
        }
        Invoke-Button 'Archivos'
        $null = Wait-Until 'no connected peers after sustained inactivity' { Named 'Sin pares conectados' } 50
        if ($Capture) {
            $bitmap = Get-WindowBitmap
            try { $bitmap.Save((Join-Path $Work 'health.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $bitmap.Dispose() }
        }
        Invoke-Button 'Ver trackers'
        $null = Wait-Until 'tracker inspector with its real announcement' {
            if (-not (Named '1 tracker') -or -not (Named 'Editar trackers…')) { return $false }
            Tracker-Report 'Anuncio recibido'
        }
        Invoke-Button 'Archivos'
        Invoke-Button 'Pausar'
        $null = Wait-Until 'paused transfer clears the peer diagnosis' { (Named 'Reanudar') -and (Healthy-Inspector) }
        Signal 'offer-peer'
        Invoke-Button 'Reanudar'
        $null = Wait-Until 'the seed received its first piece request' { Has-Signal 'requested' } 24
        # A wire REQUEST precedes publication of the next native library snapshot.
        $null = Wait-Until 'connected seed clears the old diagnosis in the active file inspector' { Healthy-Inspector -Active } 5
        $null = Wait-Until 'connected seed withholding its blocks' { Named 'Pares conectados, sin recibir datos' } 50
        Invoke-Button 'Ver actividad de pares'
        $null = Wait-Until 'connected seed in the peers inspector' {
            (Named 'Buscar un par') -and (Named 'Seeders 1') -and
                (Get-UiDescription $windowHandle 'Todos 1' -Focusable) -ceq '1 par conectado' -and
                ((Controls) | Where-Object { (Label $_) -like 'Dirección 127.0.0.1:*, Tipo Seeder,*' } |
                    Select-Object -First 1)
        }
        Invoke-Button 'Archivos'
        $null = Wait-Until 'same live idle transfer' { Named 'Pares conectados, sin recibir datos' }
        Signal 'send-block'
        $null = Wait-Until 'seed sent less than a full piece' { Has-Signal 'partial-block' }
        $null = Wait-Until 'diagnosis cleared while transfer is still incomplete' { Healthy-Inspector }
        Signal 'send-rest'
        $null = Wait-Until 'selected bytes on disk match the fixture' { Has-Signal 'verified' } 24
        $null = Wait-Until 'healthy file inspector after recovery' { Healthy-Inspector }
        Invoke-Button 'Completadas'
        $null = Wait-Until 'download appears in completed transfers' { Named 'Atlas de costa' }
    }

    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not close normally'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
