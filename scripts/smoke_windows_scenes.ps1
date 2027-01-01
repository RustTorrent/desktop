# Run by smoke_windows_scenes.py on an isolated Windows desktop.
param([string]$Application, [string]$Work, [switch]$Reopen, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$case = Get-Content -LiteralPath (Join-Path $Work 'fixture.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero
$blue = 'Ir a 0:49 · Marea alta'
$red = 'Ir a 0:12 · Salida del puerto'

function Phase([string]$name) { [IO.File]::WriteAllText((Join-Path $Work 'phase.txt'), $name) }

function Open-Scenes {
    Invoke-Control 'open the time picker' { Clock-Control }
    Invoke-Button 'Escenas guardadas'
    $null = Wait-Until 'personal scenes are visible' { Named 'Guardar escena' }
}

function Pause-Playback {
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'transport acknowledged the pause' { Named 'Reproducir (Espacio)' }
}

function Check-Frame([int]$second, [string]$colour) {
    $null = Wait-Until "paused $colour frame at $second seconds" {
        (Playback-Time) -eq $second -and (Named 'Reproducir (Espacio)') -and (Frame-Colour) -eq $colour
    } 20
}

function Goto-Scene([string]$caption, [int]$second, [string]$colour) {
    Invoke-Button $caption
    Check-Frame $second $colour
    # A clock or image updated optimistically cannot establish that playback remained paused.
    Start-Sleep -Milliseconds 1150
    Check-Frame $second $colour
}

function Scene-Field {
    (Controls) | Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and
        $_.Current.Name -ceq 'Nombre de la escena' } | Select-Object -First 1
}

function Scene-Value {
    $edit = Scene-Field
    if ($edit) { $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Press-Key([int]$key, [scriptblock]$acknowledge) {
    $bits = ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16) -bor 1
    if ($key -eq 0x23) { $bits = $bits -bor 0x01000000 }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)) { throw 'Key down failed' }
    try {
        if ($acknowledge) { & $acknowledge } else { Start-Sleep -Milliseconds 100 }
    } finally {
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000))) {
            throw 'Key up failed'
        }
    }
}

function Open-SceneShortcut {
    $focus = Wait-Until 'paused player keyboard focus target' { Named 'Reproducir (Espacio)' }
    $focus.SetFocus()
    $null = Wait-Until 'keyboard focus in the player transport' { (Named 'Reproducir (Espacio)').Current.HasKeyboardFocus }
    Invoke-Modified 17 { Press-Key 0x42 { $null = Wait-Until 'Ctrl+B opens the scene editor' { Scene-Field } } }
}

function Name-Scene([string]$append, [string]$expected) {
    $field = Wait-Until 'scene name field' { Scene-Field }
    $field.SetFocus()
    $null = Wait-Until 'focus in scene name field' { (Scene-Field).Current.HasKeyboardFocus }
    $value = [string](Scene-Value)
    if ($value + $append -cne $expected) { throw "Unexpected initial scene name '$value'" }
    if ($value) { Press-Key 0x23 } # Append after the existing selection when renaming.
    foreach ($character in $append.ToCharArray()) {
        $value += $character
        $vk = [int][char]::ToUpperInvariant($character)
        $ack = { $null = Wait-Until "name prefix '$value'" { (Scene-Value) -ceq $value } 6 }
        try {
            if ([char]::IsUpper($character)) { Invoke-Modified 16 { Press-Key $vk $ack } }
            else { Press-Key $vk $ack }
        } catch { throw "Scene name expected '$value', found '$(Scene-Value)'. $_" }
    }
    Invoke-Button 'Guardar'
}

function Row-Action([string]$caption, [string]$action) {
    Invoke-Control "$action for $caption" {
        $row = Named $caption
        if (-not $row) { return }
        $bounds = $row.Current.BoundingRectangle
        (Controls) | Where-Object {
            $y = $_.Current.BoundingRectangle.Top + $_.Current.BoundingRectangle.Height / 2
            $_.Current.Name -ceq $action -and $y -ge $bounds.Top -and $y -le $bounds.Bottom
        } | Select-Object -First 1
    }
}

function Save-SceneCapture {
    $title = (Named 'Ir a un momento').Current.BoundingRectangle
    $controls = @('Escenas guardadas', $red, $blue, 'Cerrar', 'Guardar escena') |
        ForEach-Object { (Named $_).Current.BoundingRectangle }
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client coordinates' }
    $left = [int]($title.Left - $origin.X - 16)
    $top = [int]($title.Top - $origin.Y - 16)
    $right = [int](($controls | Measure-Object Right -Maximum).Maximum - $origin.X + 16)
    $bottom = [int](($controls | Measure-Object Bottom -Maximum).Maximum - $origin.Y + 16)
    $image = Get-WindowBitmap
    try {
        $rect = [Drawing.Rectangle]::FromLTRB($left, $top, $right, $bottom)
        $copy = $image.Clone($rect, $image.PixelFormat)
        try { $copy.Save((Join-Path $Work 'scenes.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $copy.Dispose() }
    } finally { $image.Dispose() }
}

$result = 1
try {
    Phase 'open restored native library'
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'private Windows library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    if ($Reopen) {
        Phase 'check scene isolation in a second episode'
        Play-LibraryFile $case.title $case.other ${function:Phase}
        Pause-Playback
        Open-Scenes
        if ((Named $red) -or (Named $blue)) { throw 'The second episode contains scenes from the first' }
        Invoke-Button 'Cerrar'
        Invoke-Button 'Volver a transferencias (Esc)'
    }
    Play-LibraryFile $case.title $case.chart ${function:Phase}
    if (-not $Reopen) {
        Phase 'open a detached native player'
        Invoke-Button 'Reproducir en una ventana separada'
        $windowHandle = Wait-Until 'detached chart window' {
            $h = [SmokeWindow]::FindTitle($app.Id, "$($case.chart) · RustTorrent")
            if ($h -ne [IntPtr]::Zero -and $h -ne $manager) { $h }
        }
    }
    $null = Wait-Until 'chart starts on an actual red frame' { (Playback-Time) -ge 1 -and (Frame-Colour) -eq 'red' } 35
    Pause-Playback
    if (-not $Reopen) {
        Phase 'add and rename a scene at the paused blue frame'
        Seek-Timeline 49
        Check-Frame 49 'blue'
        Open-Scenes
        Invoke-Button 'Guardar escena'
        Name-Scene 'Marea' 'Marea'
        Row-Action 'Ir a 0:49 · Marea' 'Renombrar escena'
        Name-Scene ' alta' 'Marea alta'
        $null = Wait-Until 'renamed blue scene' { Named $blue }
        Invoke-Button 'Cerrar'
        Phase 'add a second scene from the earlier red footage'
        Seek-Timeline 12
        Check-Frame 12 'red'
        Open-SceneShortcut
        Name-Scene 'Salida del puerto' 'Salida del puerto'
        $null = Wait-Until 'saved scenes ordered by time' {
            $early = Named $red
            $late = Named $blue
            $early -and $late -and $early.Current.BoundingRectangle.Top -lt $late.Current.BoundingRectangle.Top
        }
        if ($Capture) { Save-SceneCapture }
        Goto-Scene $blue 49 'blue'
    } else {
        Phase 'seek to both saved scenes after relaunch'
        Open-Scenes
        Goto-Scene $blue 49 'blue'
        Open-Scenes
        Goto-Scene $red 12 'red'
        Open-Scenes
        Phase 'cancel a deletion then remove both scenes'
        Row-Action $red 'Eliminar escena'
        Invoke-Button 'Cancelar'
        $null = Wait-Until 'cancel preserves the scene list' { (Named $red) -and (Named $blue) }
        foreach ($name in @($blue, $red)) {
            Row-Action $name 'Eliminar escena'
            Invoke-Button 'Eliminar'
            $null = Wait-Until "removed '$name'" { (Named 'Guardar escena') -and -not (Named $name) }
        }
        Invoke-Button 'Cerrar'
        Check-Frame 12 'red'
    }
    Invoke-Button 'Volver a transferencias (Esc)'
    $windowHandle = $manager
    $null = Wait-Until 'active library after leaving playback' { (Named 'Abrir torrent').Current.IsEnabled }
    if (-not [SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Library did not close normally' }
    $result = 0
} catch {
    $details = (Get-Content -LiteralPath (Join-Path $Work 'phase.txt') -Raw) + [Environment]::NewLine +
        ($_ | Out-String) + $_.ScriptStackTrace
    $report = Join-Path $Work 'error.txt'
    $details | Set-Content -LiteralPath $report -Encoding UTF8
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $details | Set-Content -LiteralPath $report -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
