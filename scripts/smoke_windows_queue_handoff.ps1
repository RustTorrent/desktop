# Native worker for smoke_windows_queue_handoff.py on an isolated desktop.
param([string]$Application, [string]$Work, [string]$Digest,
      [ValidateSet('resume', 'cancel')][string]$Action)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$profileDir = Join-Path $Work 'profile'
$policy = Join-Path $profileDir 'session/download-queue.json'
$session = Join-Path $profileDir 'session/session.json'
$log = Join-Path $profileDir 'diagnostics/debug.log'
$app = $null
$windowHandle = [IntPtr]::Zero

function Read-SharedText([string]$path) {
    # Observing an atomic replacement must never add a second blocker.
    $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
    $stream = [IO.File]::Open($path, 'Open', 'Read', $share)
    try {
        $reader = [IO.StreamReader]::new($stream)
        try { $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
}

function Get-HandoffRow {
    $saved = Read-SharedText $session | ConvertFrom-Json
    $rows = @($saved.torrents.PSObject.Properties | ForEach-Object { $_.Value })
    if ($rows.Count -ne 1 -or $rows[0].info_hash -cne $Digest -or
        $rows[0].only_files.Count -ne 1 -or $rows[0].only_files[0] -ne 1) {
        throw 'Expected one transfer with only Indice.txt selected'
    }
    $rows[0]
}

function Assert-Admission {
    $row = Get-HandoffRow
    $queue = Read-SharedText $policy | ConvertFrom-Json
    if ($Action -eq 'cancel') {
        if (-not $row.is_paused -or -not $row.paused_for_space -or $queue.limit -ne 1 -or
            $queue.order.Count -or $queue.active.Count) {
            throw 'A cancelled wait acquired a slot or lost the space hold'
        }
        return
    }
    if ($row.is_paused -or $row.paused_for_space -or $queue.limit -ne 1 -or
        $queue.order.Count -ne 1 -or $queue.order[0] -cne $Digest -or
        $queue.active.Count -ne 1 -or $queue.active[0] -cne $Digest) {
        throw 'The single automatic start did not remain active in the session and queue'
    }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.Arguments = '"' + (Join-Path $Work 'import.torrent') + '"'
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'native import window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 52, 50, 960, 736, $true)
    Invoke-Button 'Añadir y esperar espacio' 30
    $null = Wait-Until 'the oversized selection is held for disk space' {
        (Named 'La descarga se reanudará cuando quepan los archivos seleccionados.') -and
            (Named 'Cancelar espera').Current.IsEnabled -and (Named 'Elegir archivos…').Current.IsEnabled
    } 30
    Invoke-Button 'Elegir archivos…'
    $null = Wait-Until 'file picker' { (Named 'Expandir Catalogo') -or (Named 'Seleccionar Catalogo/Archivo.mkv') }
    if (Named 'Expandir Catalogo') { Invoke-Button 'Expandir Catalogo' }
    Invoke-Button 'Seleccionar Catalogo/Archivo.mkv'
    Invoke-Button 'Seleccionar Catalogo/Zeta.txt'
    $null = Wait-Until 'the 513-byte selection fits' {
        (Named '1 de 3 archivos seleccionados') -and (Named 'La selección cabe en el destino.')
    }

    # Deny FILE_SHARE_DELETE only on the saved queue. Keep the reader open
    # through the final failed rename and the following inspector refresh.
    $held = [IO.File]::Open($policy, 'Open', 'Read', [IO.FileShare]::ReadWrite)
    try {
        $before = Read-SharedText $policy
        $queue = $before | ConvertFrom-Json
        if ($queue.limit -ne 1 -or $queue.order.Count -or $queue.active.Count) {
            throw 'The paused import already occupied a slot'
        }
        if ((Read-SharedText $log).Contains('queue_update_failed')) { throw 'Queue failed before the edit' }
        Invoke-Button 'Guardar'
        $null = Wait-Until 'Windows rejected the queue replacement after saving the smaller selection' {
            $events = Read-SharedText $log
            if ($events.Contains('operation_failed')) { throw 'The failed handoff aborted the monitor' }
            $events.Contains('queue_update_failed')
        } 35
        $null = Wait-Until 'the fitting selection still offers Cancel wait after the failed handoff' {
            (Named 'La selección cabe en el destino. Reanudación pendiente.') -and
                (Named 'Cancelar espera').Current.IsEnabled -and -not (Named 'Reanudar cuando haya espacio')
        }
        $row = Get-HandoffRow
        if (-not $row.is_paused -or -not $row.paused_for_space -or (Read-SharedText $policy) -cne $before) {
            throw 'The blocked handoff altered the previous policy or cleared the space hold'
        }
        if ($Action -eq 'cancel') {
            Invoke-Button 'Cancelar espera'
            $null = Wait-Until 'the transfer has left the automatic wait' {
                -not (Named 'Cancelar espera') -and (Named 'Reanudar ahora').Current.IsEnabled -and
                    (Named 'La selección cabe en el destino. Puedes reanudar la descarga.')
            }
        }
    } finally { $held.Dispose() }

    if ($Action -eq 'resume') {
        $null = Wait-Until 'automatic start after releasing the queue reader' {
            (Named 'Pausar').Current.IsEnabled -and -not (Named 'Cancelar espera') -and
                -not (Named 'Volver a comprobar el espacio')
        } 40
    }
    # Sample the persisted slot through another complete 12-second monitor cycle.
    $stable = [Diagnostics.Stopwatch]::StartNew()
    $null = Wait-Until 'a stable queue decision' {
        Assert-Admission
        $stable.Elapsed.TotalSeconds -ge 13
    } 20
    [void][SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Clean application exit failed' }
    $result = 0
} catch {
    (($_ | Out-String) + $_.ScriptStackTrace) | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app) {
        if (-not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
        $app.Dispose()
    }
}
exit $result
