param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero

function Read-Transport {
    $labels = @((Controls) | ForEach-Object { Label $_ })
    foreach ($name in $labels) {
        if ($name -match '^Ir a un momento \(Ctrl\+G\) · (\d+):(\d\d)$') {
            return [pscustomobject]@{ Seconds = 60 * [int]$matches[1] + [int]$matches[2]
                Paused = $labels -ccontains 'Reproducir (Espacio)'
                Playing = $labels -ccontains 'Pausar (Espacio)' }
        }
    }
}

function Shows-BlueFrame {
    $frame = Get-WindowBitmap
    try {
        $p = $frame.GetPixel([int]($frame.Width * .38), [int]($frame.Height * .49))
        return $p.B -gt 145 -and $p.R -lt 100 -and $p.G -lt 110
    } finally { $frame.Dispose() }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'private library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    Play-LibraryFile 'Estudio del estuario' 'Escena.avi'
    $null = Wait-Until 'decoded blue scene after the six-second red introduction' {
        $t = Read-Transport
        $t.Playing -and $t.Seconds -ge 7 -and (Shows-BlueFrame)
    } 40
    Invoke-Button 'Pausar (Espacio)'
    $paused = Wait-Until 'paused transport with a blue decoded frame' {
        $t = Read-Transport
        if ($t.Paused -and $t.Seconds -ge 6 -and (Shows-BlueFrame)) { $t.Seconds }
    }
    Invoke-Button 'Reproducir en una ventana separada'
    $player = Wait-Until 'detached player for the same AVI' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'Escena.avi · RustTorrent')
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    $windowHandle = $player
    $null = Wait-Until 'detaching retains pause and the selected scene' {
        $t = Read-Transport
        $t.Paused -and [Math]::Abs($t.Seconds - $paused) -le 1 -and (Shows-BlueFrame)
    }
    $windowHandle = $manager
    Invoke-Button 'Piezas'
    Invoke-Button 'Verificar datos locales'
    $null = Wait-Until 'completed local verification without changed pieces' {
        (Named 'Verificación completada') -and (Named 'Sin cambios en los datos verificados.')
    } 30
    $windowHandle = $player
    $restored = Wait-Until 'original detached player restored the paused blue scene' {
        $t = Read-Transport
        if ($t.Paused -and [Math]::Abs($t.Seconds - $paused) -le 1 -and (Shows-BlueFrame) -and
            [SmokeWindow]::FindTitle($app.Id, 'Escena.avi · RustTorrent') -eq $player) { $t.Seconds }
    } 25
    Start-Sleep -Milliseconds 2300
    $still = Read-Transport
    if (-not $still.Paused -or $still.Seconds -ne $restored -or -not (Shows-BlueFrame)) {
        throw "Paused playback drifted after verification ($restored to $($still.Seconds) s)"
    }
    Invoke-Button 'Reproducir (Espacio)'
    $playing = Wait-Until 'Play advances the verified local file from the restored time' {
        $t = Read-Transport
        if ($t.Playing -and $t.Seconds -ge ($restored + 2) -and (Shows-BlueFrame)) { $t.Seconds }
    } 20
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'RustTorrent did not exit normally' }
    @{ paused = $paused; restored = $restored; playing = $playing } |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'result.json') -Encoding UTF8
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
