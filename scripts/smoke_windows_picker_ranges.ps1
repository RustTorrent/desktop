# Exercise native checkbox clicks and keyboard ranges on an isolated Windows desktop.
param([string]$Application, [string]$Work, [ValidateSet('Import','Edit')][string]$Phase, [switch]$Baseline,
    [switch]$Capture, [switch]$CaptureFolder)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$search = 'Buscar en los archivos'
$app = $null
$windowHandle = [IntPtr]::Zero

function File-Label([int]$sheet) { 'Seleccionar Costa/Ficha {0:000}.csv' -f $sheet }

function Count-Is([int]$expected) { Named "$expected de 2048 archivos seleccionados" }

function Confirm-RangePreview([int]$before, [int]$after, $normal, [string]$name) {
    # Every CSV is one byte. A checked file already inside an inclusion range
    # must contribute neither a file nor a byte to the proposed change.
    $amount = [Math]::Abs($after - $before)
    $verb = if ($after -gt $before) { 'Incluir' } else { 'Omitir' }
    $noun = if ($amount -eq 1) { 'archivo' } else { 'archivos' }
    $caption = "$verb $amount $noun · $amount B"
    $null = Wait-Until "visible preview '$caption' in the summary row" {
        $node = [Windows.Automation.AutomationElement]::FromHandle($windowHandle).FindFirst(
            [Windows.Automation.TreeScope]::Descendants,
            [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $caption))
        if (-not $node -or $node.Current.IsOffscreen) { return $false }
        $box = $node.Current.BoundingRectangle
        $bounds = [SmokeWindow+Rect]::new()
        if ($box.IsEmpty -or -not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$bounds)) { return $false }
        if ($box.Left -lt $bounds.Left -or $box.Right -gt $bounds.Right -or
            [Math]::Abs($box.Top - $normal.Top) -gt 1 -or [Math]::Abs($box.Bottom - $normal.Bottom) -gt 1) {
            throw "Range preview moved or clipped in $name ($box, original $normal)"
        }
        if ($Capture) {
            $image = Get-WindowBitmap -IncludeCaption
            try { $image.Save((Join-Path $Work "preview-$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $image.Dispose() }
        }
        return $true
    }
}

function Check-Folder([int]$selected) {
    Invoke-Button 'Borrar búsqueda'
    $label = 'Seleccionar Costa'
    $expected = "$selected de 64 archivos seleccionados · $selected B de 64 B"
    $null = Wait-Until "folder checkbox and expander report '$expected'" {
        (Get-UiDescription $windowHandle $label) -ceq $expected -and
            (Get-UiDescription $windowHandle 'Expandir Costa') -ceq $expected
    }
    if ($CaptureFolder) {
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing import window' }
        $title = (Named 'Añadir torrent').Current.BoundingRectangle
        $actions = (Named 'Seleccionar').Current.BoundingRectangle
        $last = (Named 'Expandir Lote 03').Current.BoundingRectangle
        $image = Get-WindowBitmap
        try {
            $bounds = [Drawing.Rectangle]::FromLTRB(
                [Math]::Max(0, [int]($title.Left - $origin.X - 12)),
                [Math]::Max(0, [int]($title.Top - $origin.Y - 8)),
                [Math]::Min($image.Width, [int]($actions.Right - $origin.X + 12)),
                [Math]::Min($image.Height, [int]($last.Bottom - $origin.Y + 2)))
            $crop = $image.Clone($bounds, $image.PixelFormat)
            try { $crop.Save((Join-Path $Work 'folder.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $crop.Dispose() }
        } finally { $image.Dispose() }
    }
}

function Check-PaintedRange {
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing import window' }
    $rows = @(1..5 | ForEach-Object { (Named (File-Label $_)).Current.BoundingRectangle })
    $title = (Named 'Añadir torrent').Current.BoundingRectangle
    $actions = (Named 'Seleccionar').Current.BoundingRectangle
    $summary = (Named 'Todos los archivos').Current.BoundingRectangle
    $null = Wait-Until 'the native checkbox fills match the selected range' {
        $image = Get-WindowBitmap
        try {
            for ($i = 0; $i -lt $rows.Count; $i++) {
                $row = $rows[$i]
                $scale = $row.Height / 40
                $x = [int]($row.Left - $origin.X + 16 * $scale)
                $y = [int](($row.Top + $row.Bottom) / 2 - $origin.Y)
                $checked = if ($Baseline) { $i -eq 1 -or $i -eq 4 } else { $i -gt 0 }
                if ((Test-PaintedPickerCheckbox $image $x $y $scale) -ne $checked) { return $false }
            }
            if ($Capture) {
                $bounds = [Drawing.Rectangle]::FromLTRB(
                    [Math]::Max(0, [int]($title.Left - $origin.X - 12)),
                    [Math]::Max(0, [int]($title.Top - $origin.Y - 8)),
                    [Math]::Min($image.Width, [int]($actions.Right - $origin.X + 12)),
                    [Math]::Min($image.Height, [int]($summary.Bottom - $origin.Y + 2)))
                $crop = $image.Clone($bounds, $image.PixelFormat)
                try { $crop.Save((Join-Path $Work 'range.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $crop.Dispose() }
            }
            return $true
        } finally { $image.Dispose() }
    }
}

function Click-File([int]$sheet, [int]$expected, [switch]$Shift, [int]$Before, [switch]$PreviewOnly) {
    $label = File-Label $sheet
    if ($Shift -and -not $Baseline) {
        $normal = (Wait-Until "count before pointing at $label" { Count-Is $Before }).Current.BoundingRectangle
        # A private desktop has no physical pointer. Focus the same checkbox
        # for the preview, then exercise an independent Shift+click below.
        (Named $label).SetFocus()
        $null = Wait-Until "focus on $label" { (Named $label).Current.HasKeyboardFocus }
        $actionName = if ($PreviewOnly) { 'cancel' } elseif ($expected -gt $Before) { 'add' } else { 'remove' }
        Invoke-Modified 16 -Activate {
            Confirm-RangePreview $Before $expected $normal "$($Phase.ToLowerInvariant())-$actionName"
        }
        $null = Wait-Until "normal count after releasing Shift on $label" { Count-Is $Before }
        if ($PreviewOnly) { return }
    }
    $row = Wait-Until "painted checkbox for $label" { Named $label }
    $rect = $row.Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    if ($rect.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw "Missing bounds for $label" }
    $x = [int]($rect.Left - $origin.X + 13)
    $y = [int](($rect.Top + $rect.Bottom) / 2 - $origin.Y)
    if ($x -lt 0 -or $x -ge $client.Right -or $y -lt 0 -or $y -ge $client.Bottom) { throw "$label outside client" }
    $point = [IntPtr](($y -shl 16) -bor $x)
    $keys = if ($Shift) { 4 } else { 0 }
    $click = {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
        [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
        # Moving by one pixel first also delivers a fresh move when two clicks
        # target the same row on an unshown desktop.
        [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]$keys, [IntPtr]($point.ToInt64() + 1))
        foreach ($msg in @(0x200, 0x201, 0x202)) {
            $flags = if ($msg -eq 0x201) { $keys -bor 1 } else { $keys }
            if (-not [SmokeWindow]::PostMessage($windowHandle, $msg, [IntPtr]$flags, $point)) {
                throw "Mouse event $msg failed for $label"
            }
        }
        $null = Wait-Until "click on $label selects exactly $expected files" { Count-Is $expected }
    }
    if ($Shift) { Invoke-Modified 16 $click } else { & $click }
}

function Check-Import {
    Invoke-Button 'Seleccionar'
    Invoke-Button 'Desmarcar todos'
    Invoke-Button 'Seleccionar Lote 01'
    $null = Wait-Until '64 checked files in the other folder' { Count-Is 64 }
    Enter-SearchText $search 'costa'
    Click-File 2 65
    if ($Baseline) { Click-File 5 66 -Shift } else {
        # Releasing the modifier without clicking must leave the anchor intact.
        Click-File 3 66 -Shift -Before 65 -PreviewOnly
        Click-File 5 68 -Shift -Before 65
    }
    Check-PaintedRange
    if (-not $Baseline) {
        Click-File 5 67
        Click-File 3 65 -Shift -Before 67
        Check-Folder 1
    }
    Invoke-Button 'Añadir en pausa'
    Invoke-Button 'Añadir'
    $null = Wait-Until 'the paused import returns to the library' { (Named 'Atlas de campo') -and -not (Named $search) } 35
}

function Check-Editor {
    Invoke-Button 'Atlas de campo'
    Invoke-Button 'Archivos'
    Invoke-Button 'Elegir archivos…'
    Invoke-Button 'Separar diálogo en una ventana'
    $title = 'Elegir archivos · Atlas de campo · RustTorrent'
    $script:windowHandle = Wait-Until 'detached file editor' {
        $h = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    Enter-SearchText $search 'costa'
    $firstCount = if ($Baseline) { 67 } else { 66 }
    Click-File 1 $firstCount
    $first = Named (File-Label 1)
    $first.SetFocus()
    $null = Wait-Until 'focus on the first checked file' { (Named (File-Label 1)).Current.HasKeyboardFocus }
    # Keep the pointer away from the list when End scrolls new rows under it.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]0x00010001)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    $bits = ([SmokeWindow]::MapVirtualKey(0x23, 0) -shl 16) -bor (1 -shl 24) -bor 1
    [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]0x23, [IntPtr]$bits)
    try {
        $null = Wait-Until 'End scrolls to the last matching file' { (Named (File-Label 64)).Current.HasKeyboardFocus }
    } finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]0x23, [IntPtr]($bits -bor 0xc0000000)) }
    $rangeCount = if ($Baseline) { 68 } else { 128 }
    $normal = (Wait-Until 'count before Shift+Space' { Count-Is $firstCount }).Current.BoundingRectangle
    Invoke-Modified 16 -Activate {
        if (-not $Baseline) { Confirm-RangePreview $firstCount $rangeCount $normal 'edit-keyboard' }
        [SelectionModifier]::ModifierEvent($windowHandle, 0x20, $true)
        try { $null = Wait-Until "Shift+Space leaves $rangeCount files checked after End" { Count-Is $rangeCount } }
        finally { [SelectionModifier]::ModifierEvent($windowHandle, 0x20, $false) }
    }
    if (-not $Baseline) {
        $null = Wait-Until 'normal count after releasing Shift+Space' { Count-Is $rangeCount }
        Set-FileView 'Todos los archivos' 'Incluidos' 'Archivos incluidos'
        Click-File 2 127
        Click-File 5 124 -Shift -Before 127
        $null = Wait-Until 'only clicked and intervening rows left the included list' {
            (Named (File-Label 1)) -and -not (Named (File-Label 2)) -and -not (Named (File-Label 3)) -and
                -not (Named (File-Label 4)) -and -not (Named (File-Label 5)) -and (Named (File-Label 6))
        }
        Set-FileView 'Archivos incluidos' 'Todos' 'Todos los archivos'
        Check-Folder 60
    }
    Invoke-Button 'Guardar'
    $script:windowHandle = $manager
    $null = Wait-Until 'saved file editor closes' { [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    if ($Phase -eq 'Import') { $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"' }
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'RustTorrent window' {
        $h = [SmokeWindow]::Find($app.Id)
        if ($h -ne [IntPtr]::Zero) { $h }
    } 30
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 30, 30, 1030, 770, $true)
    if ($Phase -eq 'Import') { Check-Import } else { Check-Editor }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(35000) -or $app.ExitCode -ne 0) { throw "Client did not close normally after $Phase" }
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + ((Controls | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
