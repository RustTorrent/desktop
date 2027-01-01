# Exercise a detached player and the manager on the same isolated desktop.
param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero

function Episode-Colour([string]$channel) {
    $frame = Get-WindowBitmap
    try {
        # Stay left of the open playlist and away from the top and bottom controls.
        $pixel = $frame.GetPixel([int]($frame.Width * .30), [int]($frame.Height * .49))
        switch ($channel) {
            'red'   { return $pixel.R -gt 140 -and $pixel.G -lt 100 -and $pixel.B -lt 100 }
            'blue'  { return $pixel.B -gt 140 -and $pixel.R -lt 100 -and $pixel.G -lt 100 }
            'green' { return $pixel.G -gt 130 -and $pixel.R -lt 110 -and $pixel.B -lt 110 }
        }
    } finally { $frame.Dispose() }
}

function Read-Clock($labels) {
    foreach ($name in $labels) {
        if ($name -match '^Ir a un momento \(Ctrl\+G\) · (\d+):(\d\d)$') {
            return 60 * [int]$matches[1] + [int]$matches[2]
        }
    }
    return -1
}

function Send-PageKey([int]$vk) {
    $scan = [SmokeWindow]::MapVirtualKey($vk, 0)
    $down = 1 -bor ($scan -shl 16) -bor (1 -shl 24)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$vk, [IntPtr]$down)) { throw 'Key down failed' }
    Start-Sleep -Milliseconds 75
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$vk, [IntPtr]($down -bor 0xc0000000))) { throw 'Key up failed' }
}

function Saved-Selection([string]$indices) {
    try {
        $session = Join-Path $Work 'profile/session/session.json'
        $sharing = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
        $stream = [IO.File]::Open($session, [IO.FileMode]::Open, [IO.FileAccess]::Read, $sharing)
        $reader = [IO.StreamReader]::new($stream)
        try { $state = $reader.ReadToEnd() | ConvertFrom-Json } finally { $reader.Dispose() }
        $record = $state.torrents.'0'
        if ($null -eq $record) { return $false }
        $wanted = if ($null -eq $record.only_files) { 0..3 } else { $record.only_files }
        (($wanted | Sort-Object) -join ',') -ceq $indices
    } catch { $false }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"'
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'the import window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 25
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 20, 20, 1040, 750, $true)
    Invoke-Button 'Seleccionar Episode 10.avi'
    Invoke-Button 'Añadir y reproducir…'
    Invoke-Button 'Episode 1.avi'
    $null = Wait-Until 'episode 1 decoding in the manager' { Episode-Colour 'red' } 20
    Invoke-Button 'Reproducir en una ventana separada'
    $player = Wait-Until 'the detached player for episode 1' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'Episode 1.avi · RustTorrent')
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    $windowHandle = $player
    Invoke-Button 'Lista'
    $priorTime = Wait-Until 'the original playlist with episodes 1, 2 and 3 playing normally' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $time = Read-Clock $labels
        if ($time -ge 3 -and ($labels -contains 'Episode 1.avi') -and ($labels -contains 'Episode 2.avi') -and
            ($labels -contains 'Episode 3.avi') -and ($labels -notcontains 'Episode 10.avi')) { $time }
    }

    $windowHandle = $manager
    Invoke-Button 'Elegir archivos…'
    Invoke-Button 'Separar diálogo en una ventana'
    $files = Wait-Until 'the detached file editor' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'Elegir archivos · Playlist study · RustTorrent')
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    $windowHandle = $files
    Invoke-Button 'Seleccionar Episode 2.avi'
    $windowHandle = $manager
    Invoke-Button 'Episode 10.avi'
    Invoke-Button 'Selección de archivos'
    Invoke-Button 'Incluir en la descarga'
    $null = Wait-Until 'episode 10 included while the editor still holds its draft' {
        Saved-Selection '0,1,2,3'
    }
    $windowHandle = $files
    Invoke-Button 'Guardar'
    $null = Wait-Until 'saving the draft kept the new episode and skipped episode 2' {
        Saved-Selection '0,1,2'
    }
    $windowHandle = $player
    $null = Wait-Until 'the open playlist updated without interrupting episode 1' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        ($labels -contains 'Episode 1.avi') -and ($labels -notcontains 'Episode 2.avi') -and
            ($labels -contains 'Episode 3.avi') -and ($labels -contains 'Episode 10.avi') -and
            ([SmokeWindow]::FindTitle($app.Id, 'Episode 1.avi · RustTorrent') -eq $player) -and
            (Read-Clock $labels) -ge $priorTime -and (Episode-Colour 'red')
    }
    Send-PageKey 0x22 # Page Down
    $null = Wait-Until 'the next selected episode 3 decoding in the original player' {
        ([SmokeWindow]::FindTitle($app.Id, 'Episode 3.avi · RustTorrent') -eq $player) -and (Episode-Colour 'blue')
    }
    $windowHandle = $manager
    Invoke-Button 'Episode 3.avi'
    Invoke-Button 'Selección de archivos'
    Invoke-Button 'Omitir de la descarga'
    $null = Wait-Until 'the completed current episode was excluded' { Saved-Selection '0,2' }
    $windowHandle = $player
    $null = Wait-Until 'the current episode is still playing after exclusion' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        ($labels -contains '2 / 3') -and ($labels -contains 'Pausar (Espacio)') -and
            ([SmokeWindow]::FindTitle($app.Id, 'Episode 3.avi · RustTorrent') -eq $player) -and (Episode-Colour 'blue')
    }
    Send-PageKey 0x22
    $null = Wait-Until 'the newly selected episode 10 decoding in the original player' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        ($labels -contains '2 / 2') -and ($labels -notcontains 'Episode 3.avi') -and
            ([SmokeWindow]::FindTitle($app.Id, 'Episode 10.avi · RustTorrent') -eq $player) -and (Episode-Colour 'green')
    }
    Send-PageKey 0x21 # Page Up must skip both excluded episodes.
    $null = Wait-Until 'previous returned to episode 1' {
        ([SmokeWindow]::FindTitle($app.Id, 'Episode 1.avi · RustTorrent') -eq $player) -and (Episode-Colour 'red')
    }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'The app did not exit normally' }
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
