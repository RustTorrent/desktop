# Continue the same file from the library while its detached player is waiting on another range.
function Test-DetachedContinue {
    $manager = $windowHandle
    $file = 'Estudio de movimiento.avi'
    $title = "$file · RustTorrent"
    Invoke-Button 'Reproducir en una ventana separada'
    $player = Wait-Until 'separate player window for the restored video' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
    }
    $windowHandle = $player
    $null = Wait-Until 'restored blue picture is still paused in its own window' {
        (Named 'Reproducir (Espacio)') -and (Playback-Time) -eq 48 -and (Frame-Colour) -eq 'blue'
    }
    Seek-Timeline 60
    $null = Wait-Until 'the detached player is waiting for the unavailable minute' {
        (Playback-Time) -eq 60 -and (Named 'Salto a 1:00')
    }

    $windowHandle = $manager
    Invoke-Button 'Continuar viendo'
    Invoke-Button "Continuar $file, $file, desde 0:48"
    $windowHandle = $player
    $marker = Wait-Until 'the same player resumes the available blue scene' {
        $time = Playback-Time
        if ([SmokeWindow]::FindTitle($app.Id, $title) -eq $player -and $time -ge 48 -and $time -lt 52 -and
            (Named 'Pausar (Espacio)') -and -not (Named 'Salto a 1:00') -and (Frame-Colour) -eq 'blue') {
            Frame-Colour -Marker
        }
    } 30
    $null = Wait-Until 'decoded frames advance after selecting Continue in the manager' {
        $time = Playback-Time
        $time -ge 48 -and $time -lt 52 -and (Frame-Colour) -eq 'blue' -and
            [Math]::Abs((Frame-Colour -Marker) - $marker) -gt 2
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    $windowHandle = $manager
    $null = Wait-Until 'player is closed and the original transfer is back in the manager' {
        [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero -and (Named $file) -and (Named 'Abrir torrent').Current.IsEnabled
    }
}
