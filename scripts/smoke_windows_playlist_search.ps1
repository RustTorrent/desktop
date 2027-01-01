# Native keyboard search in a detached player on a private Windows desktop.
param([string]$Application, [string]$Work)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$searchName = 'Buscar en los archivos'
$originalTitle = 'Episode 1.avi · RustTorrent'
$secondTitle = 'Film lab 7.avi · RustTorrent'

function Search-Value {
    $field = Named $searchName
    if ($field) { $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Focused-Name {
    foreach ($node in (Controls)) {
        if ($node.Current.HasKeyboardFocus) { return $node.Current.Name }
    }
}

function Read-Clock {
    foreach ($node in (Controls)) {
        if ($node.Current.Name -match '^Ir a un momento \(Ctrl\+G\) · (\d+):(\d\d)$') {
            return 60 * [int]$matches[1] + [int]$matches[2]
        }
    }
    return -1
}

function Press-Key([int]$vk, [string]$expectedText) {
    $scan = [SmokeWindow]::MapVirtualKey($vk, 0)
    $down = 1 -bor ($scan -shl 16)
    if ($vk -in 0x23,0x24,0x26,0x28) { $down = $down -bor (1 -shl 24) }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$vk, [IntPtr]$down)) { throw 'Key down failed' }
    try {
        if ($PSBoundParameters.ContainsKey('expectedText')) {
            $null = Wait-Until "search text '$expectedText'" { (Search-Value) -ceq $expectedText }
        } else {
            Start-Sleep -Milliseconds 80
        }
    } finally {
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$vk, [IntPtr]($down -bor 0xc0000000))) { throw 'Key up failed' }
    }
}

function Search-Files {
    Invoke-Button 'Lista'
    $field = Wait-Until 'playlist search field' { Named $searchName }
    $field.SetFocus()
    $null = Wait-Until 'native search field has focus' { (Named $searchName).Current.HasKeyboardFocus }
    $prefix = ''
    foreach ($letter in 'film lab'.ToCharArray()) {
        $prefix += $letter
        Press-Key ([int][char]::ToUpperInvariant($letter)) $prefix
    }
    $null = Wait-Until 'three filtered files' {
        (Named 'Film lab 2.avi') -and (Named 'Film lab 7.avi') -and (Named 'Film lab 20.avi') -and -not (Named 'Extra.avi')
    }
}

function Green-Frame {
    $frame = Get-WindowBitmap
    try {
        $pixel = $frame.GetPixel([int]($frame.Width * .30), [int]($frame.Height * .49))
        $pixel.G -gt 130 -and $pixel.R -lt 110 -and $pixel.B -lt 110
    } finally { $frame.Dispose() }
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
    $manager = Wait-Until 'native import window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 25
    $windowHandle = $manager
    Invoke-Button 'Añadir y reproducir…'
    Invoke-Button 'Episode 1.avi'
    Invoke-Button 'Reproducir en una ventana separada'
    $windowHandle = Wait-Until 'detached original video' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $originalTitle)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    $null = Wait-Until 'original video is playing' { (Read-Clock) -ge 2 }
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'paused transport' { Named 'Reproducir (Espacio)' }
    $before = Read-Clock
    Search-Files
    if ((Read-Clock) -ne $before -or -not (Named 'Reproducir (Espacio)') -or -not (Named 'Silenciar (M)') -or
        -not (Named 'Pantalla completa (F)') -or -not (Named $searchName).Current.HasKeyboardFocus) {
        throw 'Typing a search changed the clock, pause, mute, fullscreen, or keyboard focus'
    }
    Press-Key 0x1B
    $null = Wait-Until 'first Escape clears the text and keeps focus' {
        (Named $searchName).Current.HasKeyboardFocus -and (Search-Value) -ceq ''
    }
    Press-Key 0x1B
    $null = Wait-Until 'second Escape closes the list' { -not (Named $searchName) }
    Press-Key 0x20
    $null = Wait-Until 'Space resumes after closing the list' { (Named 'Pausar (Espacio)') -and (Read-Clock) -gt $before }
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'second pause' { Named 'Reproducir (Espacio)' }
    Search-Files
    $before = Read-Clock
    foreach ($move in @(@(0x28,'Film lab 2.avi'), @(0x26,$searchName), @(0x28,'Film lab 2.avi'),
                        @(0x23,'Film lab 20.avi'), @(0x24,'Film lab 2.avi'), @(0x28,'Film lab 7.avi'))) {
        Press-Key $move[0]
        $null = Wait-Until "keyboard focus on '$($move[1])'" { (Focused-Name) -ceq $move[1] }
        if ([SmokeWindow]::FindTitle($app.Id, $originalTitle) -ne $windowHandle -or (Read-Clock) -ne $before -or
            -not (Named 'Reproducir (Espacio)')) {
            throw 'Moving keyboard focus changed the paused video'
        }
    }
    Press-Key 0x0D
    $null = Wait-Until 'Enter opens the second filtered video in the same window' {
        ([SmokeWindow]::FindTitle($app.Id, $secondTitle) -eq $windowHandle) -and (Read-Clock) -ge 1 -and (Green-Frame)
    } 8
    # Enter directly in the search field uses the first match.
    if (Named $searchName) {
        Press-Key 0x1B
        if (Named $searchName) { Press-Key 0x1B }
        $null = Wait-Until 'closed playlist before next search' { -not (Named $searchName) }
    }
    Search-Files
    Press-Key 0x0D
    $null = Wait-Until 'Enter in the search field opens the first matching video' {
        ([SmokeWindow]::FindTitle($app.Id, 'Film lab 2.avi · RustTorrent') -eq $windowHandle) -and (Read-Clock) -ge 1
    }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'RustTorrent did not exit normally' }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $details += [Environment]::NewLine + "Focused control: $(Focused-Name); clock: $(Read-Clock). "
            $details += ((Controls) | ForEach-Object { Label $_ }) -join ' | '
        } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
