# Private-desktop worker for smoke_windows_picker_navigation.py.
param([string]$Application, [string]$Work, [ValidateSet('Import','Edit','Play')][string]$Phase, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class PrivatePickerKeyboard {
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint thread);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool GetUserObjectInformation(
        IntPtr desktop, int index, StringBuilder value, int size, out int needed);
    public static void Check(IntPtr window, uint expectedProcess) {
        uint process; int needed;
        uint thread = GetWindowThreadProcessId(window, out process);
        var desktop = new StringBuilder(128);
        if (process != expectedProcess || !GetUserObjectInformation(GetThreadDesktop(thread), 2, desktop,
                desktop.Capacity * 2, out needed) || !desktop.ToString().StartsWith("RustTorrentQA", StringComparison.Ordinal))
            throw new InvalidOperationException("The test window must belong to this private desktop.");
    }
}
'@
$app = $null
$windowHandle = [IntPtr]::Zero
$search = 'Buscar en los archivos'
$first = 'Lote 01/Ficha 001.csv'
$last = 'Lote 32/Ficha 064.csv'

function Press-Key([int]$vk, [string]$expected, [scriptblock]$check) {
    # The noninteractive desktop does not own the foreground. Supply the native
    # activation and focus events to the same verified test window as the key.
    [PrivatePickerKeyboard]::Check($windowHandle, $app.Id)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0086, [IntPtr]1, [IntPtr](-1)) -or
        -not [SmokeWindow]::PostMessage($windowHandle, 0x0007, [IntPtr]::Zero, [IntPtr]::Zero)) { throw 'Focus event failed' }
    $down = 1 -bor ([SmokeWindow]::MapVirtualKey($vk, 0) -shl 16)
    if ($vk -ge 0x21 -and $vk -le 0x28) { $down = $down -bor (1 -shl 24) }
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$vk, [IntPtr]$down)) { throw 'Key down failed' }
    try { Start-Sleep -Milliseconds 80 }
    finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$vk, [IntPtr]($down -bor 0xc0000000)) }
    $null = Wait-Until $expected $check
}

function Focused-File {
    foreach ($node in (Controls)) {
        if ($node.Current.HasKeyboardFocus -and $node.Current.Name -clike 'Seleccionar Lote *') {
            return $node.Current.Name.Substring('Seleccionar '.Length)
        }
    }
}

function Move-To([int]$key, [string]$file) {
    Press-Key $key "keyboard focus on '$file'" { (Focused-File) -ceq $file }
}

function Wait-Count([int]$count) { Named "$count de 2048 archivos seleccionados" }

function Confirm-FilmRows($field) {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Player chooser window closed' }
    $null = Wait-Until 'all four media results painted inside the native client' {
        $a = (Named $field).Current.BoundingRectangle
        $rects = @(21..24 | ForEach-Object { (Named "Entrada.avi  ·  Costa/Lote $_").Current.BoundingRectangle })
        $b = $rects[-1]
        $image = Get-WindowBitmap
        try {
            foreach ($rect in $rects) {
                $left = [int]($rect.Left - $origin.X)
                $right = [int]($rect.Right - $origin.X)
                $middle = [int](($rect.Top + $rect.Bottom)/2 - $origin.Y)
                if ($left -lt 0 -or $right -gt $image.Width -or $middle - 6 -lt 0 -or $middle + 6 -ge $image.Height) {
                    return $false
                }
                $min = 255
                $max = 0
                for ($y = $middle - 5; $y -le $middle + 5; $y += 2) {
                    for ($x = $left + 16; $x -lt $right - 16; $x += 3) {
                        $luma = $image.GetPixel($x, $y).G
                        $min = [Math]::Min($min, [int]$luma)
                        $max = [Math]::Max($max, [int]$luma)
                    }
                }
                if ($max - $min -lt 80) { return $false }
            }
            if ($Capture) {
                $cropBounds = [Drawing.Rectangle]::FromLTRB(
                    [Math]::Max(0, [int]([Math]::Min($a.Left, $b.Left) - $origin.X - 6)),
                    [Math]::Max(0, [int]($a.Top - $origin.Y - 6)),
                    [Math]::Min($image.Width, [int]([Math]::Max($a.Right, $b.Right) - $origin.X + 6)),
                    [Math]::Min($image.Height, [int]($b.Bottom - $origin.Y + 6)))
                $crop = $image.Clone($cropBounds, $image.PixelFormat)
                try { $crop.Save((Join-Path $Work 'play.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $crop.Dispose() }
            }
            return $true
        } finally { $image.Dispose() }
    } 8
}

function Check-Import {
    Invoke-Button 'Seleccionar'
    Invoke-Button 'Desmarcar todos'
    Enter-SearchText $search '*.csv'
    $null = Wait-Until 'a short visible window onto 2,048 matches' {
        (Named "Seleccionar $first") -and -not (Named "Seleccionar $last") -and (Wait-Count 0)
    }
    Move-To 0x28 $first
    Press-Key 0x22 'Page Down moves to another result' { $file = Focused-File; $file -and $file -cne $first }
    $page = Focused-File
    Press-Key 0x21 'Page Up moves back toward the first result' { $file = Focused-File; $file -and $file -cne $page }
    Move-To 0x23 $last
    Press-Key 0x20 'one file selected at the end of the results' { (Focused-File) -ceq $last -and (Wait-Count 1) }
    Move-To 0x24 $first
    Press-Key 0x20 'the first and last files selected' { (Focused-File) -ceq $first -and (Wait-Count 2) }
    Invoke-Button 'Añadir en pausa'
    Invoke-Button 'Añadir'
    $session = Join-Path $Work 'profile/session/session.json'
    $null = Wait-Until 'the paused import has finished saving its two selected files' {
        if (-not (Test-Path -LiteralPath $session -PathType Leaf)) { return $false }
        $row = (Get-Content -Raw -Encoding UTF8 -LiteralPath $session | ConvertFrom-Json).torrents.'0'
        $row.is_paused -and (@($row.only_files | Sort-Object) -join ',') -ceq '0,2047' -and
            (Named 'Atlas de campo') -and -not (Named $search)
    } 35
}

function Check-Editor {
    Invoke-Button 'Atlas de campo'
    Invoke-Button 'Archivos'
    Invoke-Button 'Elegir archivos…'
    Invoke-Button 'Separar diálogo en una ventana'
    $script:windowHandle = Wait-Until 'detached file editor' {
        $h = [SmokeWindow]::FindTitle($app.Id, 'Elegir archivos · Atlas de campo · RustTorrent')
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    $field = Wait-Until 'search in detached editor' { Named $search }
    $field.SetFocus()
    $null = Wait-Until 'focus in the detached editor search' { (Named $search).Current.HasKeyboardFocus }
    Move-To 0x28 'Lote 01'
    Press-Key 0x27 'arrow opens the focused folder' { (Focused-File) -ceq 'Lote 01' -and (Named 'Contraer Lote 01') }
    Move-To 0x27 $first
    Move-To 0x25 'Lote 01'
    Press-Key 0x25 'arrow collapses the focused folder' { (Focused-File) -ceq 'Lote 01' -and (Named 'Expandir Lote 01') }
    Set-FileView 'Todos los archivos' 'Incluidos' 'Archivos incluidos'
    Enter-SearchText $search '*.csv'
    Move-To 0x28 $first
    Press-Key 0x20 'removal follows the next included file' {
        (Focused-File) -ceq $last -and -not (Named "Seleccionar $first") -and (Wait-Count 1)
    }
    Set-FileView 'Archivos incluidos' 'Omitidos' 'Archivos omitidos'
    $field = Named $search
    $field.SetFocus()
    $null = Wait-Until 'focus returned to the existing search' { (Named $search).Current.HasKeyboardFocus }
    Move-To 0x28 $first
    Move-To 0x23 'Lote 31/Ficha 064.csv'
    Press-Key 0x20 'including the last omitted match leaves a reachable prior file' {
        (Focused-File) -ceq 'Lote 30/Ficha 064.csv' -and (Wait-Count 2)
    }
    Invoke-Button 'Guardar'
    $script:windowHandle = $manager
    $null = Wait-Until 'only the file editor closed' {
        [SmokeWindow]::FindTitle($app.Id, 'Elegir archivos · Atlas de campo · RustTorrent') -eq [IntPtr]::Zero -and
            (Named 'Elegir archivos…')
    }
}

function Check-Playback {
    $field = 'Buscar episodio o pista'
    Enter-SearchText $search 'lote 20'
    Invoke-Button 'Seleccionar Costa/Lote 20/Entrada.avi'
    $null = Wait-Until 'one coastal film excluded from the download' { Named '23 de 24 archivos seleccionados' }
    Invoke-Button 'Borrar búsqueda'
    Invoke-Button 'Añadir y reproducir…'
    $null = Wait-Until 'later episodes are outside the unfiltered playback viewport' {
        (Named 'Entrada.avi  ·  Campo/Lote 01') -and -not (Named 'Entrada.avi  ·  Costa/Lote 24')
    }
    Enter-SearchText $field 'costa *.avi'
    $label = 'Entrada.avi  ·  Costa/Lote 24'
    $null = Wait-Until 'only the four coastal folders appear in the filtered media menu' {
        $rows = @((Controls) | ForEach-Object { Label $_ } | Where-Object { $_ -clike 'Entrada.avi  ·  *' })
        ($rows -join '|') -ceq ((21..24 | ForEach-Object { "Entrada.avi  ·  Costa/Lote $_" }) -join '|') -and
            (Get-UiDescription $windowHandle $label) -ceq 'Costa/Lote 24/Entrada.avi'
    }
    Confirm-FilmRows $field
    $query = 'costa *.avi'
    foreach ($letter in ' 24'.ToCharArray()) {
        $query += $letter
        Press-Key ([int]$letter) "playback search '$query'" {
            $inputField = Named $field
            $inputField -and $inputField.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq $query
        }
    }
    Press-Key 0x28 'the matching video has keyboard focus' { (Named $label).Current.HasKeyboardFocus }
    Press-Key 0x0d 'Enter opens the selected video' { -not (Named $field) }
    $null = Wait-Until 'playing the green video from Lote 24' {
        $clock = @((Controls) | Where-Object { $_.Current.Name -match '^Ir a un momento \(Ctrl\+G\) · 0:(?!00)\d\d$' })
        if (-not $clock.Count) { return $false }
        $image = Get-WindowBitmap
        try {
            $pixel = $image.GetPixel([int]($image.Width * .30), [int]($image.Height * .49))
            $pixel.G -gt 135 -and $pixel.R -lt 110 -and $pixel.B -lt 110
        } finally { $image.Dispose() }
    } 35
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    if ($Phase -ne 'Edit') { $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"' }
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'RustTorrent native window' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 30, 30, 1030, 770, $true)
    switch ($Phase) {
        Import { Check-Import }
        Edit   { Check-Editor }
        Play   { Check-Playback }
    }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(35000)) { throw "RustTorrent did not finish closing after $Phase" }
    if ($app.ExitCode -ne 0) { throw "RustTorrent exited with code $($app.ExitCode) after $Phase" }
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $items = @(Controls)
            $focus = @($items | Where-Object { $_.Current.HasKeyboardFocus } | ForEach-Object { Label $_ })
            $details += [Environment]::NewLine + "Focused: $($focus -join ' | ')"
            $details += [Environment]::NewLine + (($items | ForEach-Object { Label $_ }) -join ' | ')
        } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
