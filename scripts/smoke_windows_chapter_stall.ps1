# UI Automation on the private desktop created by smoke_windows_chapter_stall.py.
param([string]$Application, [string]$Work, [switch]$Pending)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
$case = Get-Content -LiteralPath (Join-Path $Work 'fixture.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero
$result = 1
try {
    $launch = [Diagnostics.ProcessStartInfo]::new()
    $launch.FileName = $Application
    $launch.WorkingDirectory = Split-Path -LiteralPath $Application
    $launch.UseShellExecute = $false
    $launch.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($launch)
    $windowHandle = Wait-Until 'library window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 34, 30, 960, 655, $true)
    Invoke-Button $case.title 25
    Invoke-Button 'Archivos'
    Play-FileRow $case.video
    $null = Wait-Until 'opening red chart' { (Playback-Time) -ge 0 -and (Frame-Colour) -eq 'red' } 30
    $null = Wait-Until 'playback blocked at the missing torrent pieces' { Named 'Esperando piezas del torrent' } 35
    Invoke-Button 'Imagen'
    Invoke-Button 'Estadísticas de reproducción'
    $offset = Wait-Until 'diagnostics show a pending read in the missing interval' {
        $labels = @((Controls) | ForEach-Object { Label $_ })
        $index = [Array]::IndexOf($labels, 'Lectura pendiente')
        if ($index -ge 0 -and $index + 1 -lt $labels.Count -and $labels[$index + 1] -match '^(\d+) B$') {
            $value = [long]$matches[1]
            if ($value -ge $case.start -and $value -lt $case.end) { $value }
        }
    } 8
    Invoke-Button 'Cerrar estadísticas'
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'pause acknowledged' { Named 'Reproducir (Espacio)' }
    if ((Frame-Colour) -ne 'red') { throw 'Expected the held red picture before choosing a different chapter' }
    Invoke-Control 'open chapters' { Clock-Control }
    if ($Pending) {
        $canal = '0:23   Canal'
        Invoke-Button $canal
        $null = Wait-Until 'the missing Canal chapter is pending at 0:23' {
            (Playback-Time) -eq 23 -and (Named 'Salto a 0:23') -and (Named 'Reproducir (Espacio)')
        } 20
        Invoke-Control 'reopen chapters during the pending seek' { Clock-Control }
        $origin = [SmokeWindow+Point]::new()
        $null = [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)
        $null = Wait-Until 'Canal is the highlighted chapter and all four chapters are visible' {
            $image = Get-WindowBitmap
            try {
                $fills = foreach ($label in '0:00   Salida', '0:03   Dársena', '0:10   Estuario', $canal) {
                    $node = Named $label
                    if (-not $node -or $node.Current.IsOffscreen -or -not $node.Current.IsEnabled) { return $false }
                    $b = $node.Current.BoundingRectangle
                    if ($b.Top -lt $origin.Y -or $b.Bottom -gt $origin.Y + $image.Height) { return $false }
                    $image.GetPixel([int]($b.Left + $b.Width * .69 - $origin.X), [int]($b.Top + $b.Height / 2 - $origin.Y)).ToArgb()
                }
                $image.Save((Join-Path $Work 'chapters.png'), [Drawing.Imaging.ImageFormat]::Png)
                return $fills[0] -eq $fills[1] -and $fills[1] -eq $fills[2] -and $fills[2] -ne $fills[3]
            } finally { $image.Dispose() }
        }
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Invoke-Control 'choose previously verified Dársena chapter' {
        (Controls) | Where-Object { $_.Current.Name -match '^0:03\s+Dársena$' } | Select-Object -First 1
    }
    $null = Wait-Until 'blue chapter displayed on a paused clock' {
        (Playback-Time) -eq 3 -and (Named 'Reproducir (Espacio)') -and (Frame-Colour) -eq 'blue'
    } 23
    $timer.Stop()
    Start-Sleep -Milliseconds 1350
    if ((Playback-Time) -ne 3 -or -not (Named 'Reproducir (Espacio)') -or (Frame-Colour) -ne 'blue') {
        throw 'The requested chapter did not remain paused'
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    $null = Wait-Until 'library restored' { (Named 'Abrir torrent').Current.IsEnabled }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'Native application did not exit normally' }
    @{offset=$offset; milliseconds=$timer.ElapsedMilliseconds} | ConvertTo-Json |
        Set-Content -LiteralPath (Join-Path $Work 'result.json') -Encoding UTF8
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
