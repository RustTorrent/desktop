# Runs on an isolated desktop with the two private transfers prepared by the Python driver.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$Reopen)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$limited = 'Costa norte.avi'
$sibling = 'Costa sur.avi'
$labels = Get-Content -LiteralPath (Join-Path $Work 'labels.json') -Raw -Encoding UTF8 | ConvertFrom-Json

function Local-Text([string]$source) {
    $property = $labels.PSObject.Properties[$source]
    if (-not $property) { throw "Missing translated label: $source" }
    return $property.Value
}

$limitsCommand = Local-Text 'Límites de velocidad…'
$down = Local-Text 'Bajada'
$up = Local-Text 'Subida'
$editorTitle = (Local-Text 'Límites de velocidad') + " · $limited · RustTorrent"

function Select-Row([string]$name) {
    Invoke-Control "select $name" { Transfer-Row $name }
    $null = Wait-Until "focus row $name" {
        $row = Transfer-Row $name
        if ($row) { $row.SetFocus(); return $true }
    }
    $null = Wait-Until "$name has keyboard focus" {
        $row = Transfer-Row $name
        if (-not $row) { return }
        if ($row.Current.HasKeyboardFocus) { return $true }
        $row.SetFocus()
    }
}

function Open-Limits([string]$name, [switch]$Keyboard) {
    # Provide activation on the private desktop without touching the user's foreground window.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    Select-Row $name
    if ($Keyboard) {
        Invoke-Modified 16 {
            # UIA focus can be reported before the private window receives a key.
            # Recheck the menu before retrying the key on the same focused row.
            $null = Wait-Until "keyboard menu for $name" {
                if (Named $limitsCommand) { return $true }
                $row = Transfer-Row $name
                if (-not $row.Current.HasKeyboardFocus) { $row.SetFocus(); return }
                [TrackerText]::Press($windowHandle, 121)
                Start-Sleep -Milliseconds 140
                [bool](Named $limitsCommand)
            }
        }
    } else {
        $row = (Transfer-Row $name).Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        if ($row.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing transfer row' }
        $x = [int]($row.Left + 12 - $origin.X)
        $y = [int](($row.Top + $row.Bottom) / 2 - $origin.Y)
        $point = [IntPtr](($y -shl 16) -bor $x)
        $null = Wait-Until "row menu for $name" {
            if (Named $limitsCommand) { return $true }
            [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point.ToInt64() + 1))
            foreach ($msg in 0x200, 0x204, 0x205) {
                $buttons = if ($msg -eq 0x204) { 2 } else { 0 }
                if (-not [SmokeWindow]::PostMessage($windowHandle, $msg, [IntPtr]$buttons, $point)) { throw 'Cannot right-click transfer' }
            }
            Start-Sleep -Milliseconds 150
            [bool](Named $limitsCommand)
        }
    }
    Invoke-Button $limitsCommand
    $null = Wait-Until 'speed limits editor' { (Field $down) -and (Field $up) }
}

function Field([string]$name) {
    (Controls) | Where-Object {
        $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit -and $_.Current.Name -ceq $name
    } | Select-Object -First 1
}

function Value([string]$name) {
    $inputField = Field $name
    if ($inputField) { $inputField.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Enter-Rate([string]$name, [string]$value) {
    $entry = Wait-Until "editable $name field" { Field $name }
    $entry.SetFocus()
    $null = Wait-Until "focus on $name" { (Field $name).Current.HasKeyboardFocus }
    Invoke-Modified 17 {
        [SelectionModifier]::ModifierEvent($windowHandle, 65, $true)
        [SelectionModifier]::ModifierEvent($windowHandle, 65, $false)
        Start-Sleep -Milliseconds 120
    }
    $bits = ([SmokeWindow]::MapVirtualKey(8, 0) -shl 16) -bor 1
    [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]8, [IntPtr]$bits)
    try { $null = Wait-Until "$name cleared" { (Value $name) -ceq '' } 6 }
    finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]8, [IntPtr]($bits -bor 0xc0000000)) }
    $prefix = ''
    foreach ($digit in $value.ToCharArray()) {
        $prefix += $digit
        $key = [int]$digit
        $bits = ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16) -bor 1
        [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)
        try { $null = Wait-Until "$name reads $prefix" { (Value $name) -ceq $prefix } 6 }
        catch { throw "$name expected $prefix, found '$(Value $name)'. $_" }
        finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000)) }
    }
}

function Check-Rates([string]$download, [string]$upload) {
    $null = Wait-Until "rates $download/$upload" {
        (Value $down) -ceq $download -and (Value $up) -ceq $upload
    }
}

function Limit-Description([string]$expected) {
    if ($expected -ceq '—') { return $expected }
    if ($expected -ceq 'Sin límite') { return Local-Text $expected }
    if ($expected -cnotmatch '^(\d+) KiB/s · (.+)$') { throw "Incorrect test expectation: $expected" }
    return $Matches[1] + (Local-Text ' KiB/s') + ' · ' + (Local-Text $Matches[2])
}

function Check-Maximum([string]$title, [string]$download, [string]$upload) {
    $title = Local-Text $title
    $download = Limit-Description $download
    $upload = Limit-Description $upload
    $null = Wait-Until "$title shows download $download and upload $upload" {
        (Named $title) -and
            (Get-UiDescription $windowHandle (Local-Text 'Máximo de bajada')) -ceq $download -and
            (Get-UiDescription $windowHandle (Local-Text 'Máximo de subida')) -ceq $upload
    }
}

function Check-PaintedHelp($picture, $frame, $bounds, [double]$scale) {
    # UIA may expose the full label even when the fixed footer clips its last line.
    $left = [int][Math]::Floor($bounds.Left - $frame.Left)
    $right = [int][Math]::Ceiling($bounds.Right - $frame.Left)
    $bottom = [int][Math]::Ceiling($bounds.Bottom - $frame.Top)
    $top = [Math]::Max([int][Math]::Floor($bounds.Top - $frame.Top), $bottom - [int][Math]::Ceiling(16 * $scale))
    $visible = 0
    for ($y = $top; $y -lt $bottom; $y++) {
        $background = $picture.GetPixel($left - 2, $y)
        for ($x = $left; $x -lt $right; $x++) {
            $pixel = $picture.GetPixel($x, $y)
            if ([Math]::Abs([int]$pixel.R - $background.R) -gt 50) { $visible++; break }
        }
    }
    if ($visible -lt [int][Math]::Ceiling(6 * $scale)) {
        throw "The final line of the limit explanation paints only $visible scanlines above the footer"
    }
}

function Check-Layout([string]$title, [string]$name) {
    $title = Local-Text $title
    $frame = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)) { throw 'Missing editor window' }
    $caption = (Named $title).Current.BoundingRectangle
    $first = (Field $down).Current.BoundingRectangle
    $second = (Field $up).Current.BoundingRectangle
    $left = (Named (Local-Text 'Máximo de bajada')).Current.BoundingRectangle
    $right = (Named (Local-Text 'Máximo de subida')).Current.BoundingRectangle
    $save = (Named (Local-Text 'Guardar')).Current.BoundingRectangle
    foreach ($direction in $down, $up) {
        if ((Get-UiDescription $windowHandle $direction -Focusable) -cne (Local-Text ' KiB/s').Trim()) {
            throw "Missing unit on the $direction input"
        }
    }
    foreach ($bounds in $caption, $first, $second, $left, $right, $save) {
        if ($null -eq $bounds -or $bounds.IsEmpty -or $bounds.Left -lt $frame.Left -or $bounds.Right -gt $frame.Right + 1 -or
            $bounds.Top -lt $frame.Top -or $bounds.Bottom -gt $frame.Bottom + 1) { throw "$name has a clipped control ($bounds)" }
    }
    if ([Math]::Abs($first.Width - $second.Width) -gt 2 -or [Math]::Abs($first.Height - $second.Height) -gt 1 -or
        [Math]::Abs($first.Left - $left.Left) -gt 2 -or [Math]::Abs($second.Left - $right.Left) -gt 2 -or
        $first.Right -gt $second.Left -or $left.Right -gt $right.Left -or
        [Math]::Abs($first.Top - $second.Top) -gt 1 -or [Math]::Abs($left.Top - $right.Top) -gt 1 -or
        $left.Top -lt $first.Bottom -or [Math]::Max($left.Bottom, $right.Bottom) -gt $save.Top) {
        throw "${name}: download or upload leaves its column or crosses the footer"
    }
    if (-not $Capture -and $name -ne 'limits-compact') { return }
    $hint = Named (Local-Text 'El perfil se comparte entre las transferencias. Usa 0 para seguirlo.')
    if (-not $hint -or $hint.Current.BoundingRectangle.IsEmpty) { throw "Missing the limit explanation in $name" }
    $picture = Get-WindowBitmap -IncludeCaption
    try {
        if ($name -eq 'limits-compact') {
            Check-PaintedHelp $picture $frame $hint.Current.BoundingRectangle ($first.Height / 32)
        }
        if (-not $Capture) { return }
        $picture.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        $crop = [Drawing.Rectangle]::FromLTRB(
            [int]([Math]::Min($caption.Left, (Named (Local-Text 'Esta transferencia')).Current.BoundingRectangle.Left) - $frame.Left) - 8,
            [int]($first.Top - $frame.Top) - 5, [int]([Math]::Max($second.Right, $right.Right) - $frame.Left) + 8,
            [int]([Math]::Min($save.Top - 4, $hint.Current.BoundingRectangle.Top) - $frame.Top))
        $crop.Intersect([Drawing.Rectangle]::new(0, 0, $picture.Width, $picture.Height))
        $detail = $picture.Clone($crop, $picture.PixelFormat)
        try { $detail.Save((Join-Path $Work "$name-detail.png"), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $detail.Dispose() }
    } finally { $picture.Dispose() }
}

function Return-Library {
    $script:windowHandle = Wait-Until 'main library ready after closing the editor' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -eq [IntPtr]::Zero) { return }
        $node = [Windows.Automation.AutomationElement]::FromHandle($handle)
        if ($node.Current.ProcessId -eq $app.Id) { $handle }
    }
    $null = Wait-Until 'transfer row available again' { Transfer-Row $limited }
}

function Check-ReturnedFocus([string]$name) {
    $null = Wait-Until "focus returns to $name after Cancel" {
        $row = Transfer-Row $name
        $row -and $row.Current.HasKeyboardFocus
    } 5
    # Read a fresh element after another library repaint without activating the row.
    Start-Sleep -Milliseconds 350
    $row = Transfer-Row $name
    if (-not $row -or -not $row.Current.HasKeyboardFocus) { throw "The library lost keyboard focus on $name after Cancel" }
}

function Check-Hint([string]$label) {
    $label = Local-Text $label
    $rect = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$rect) -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing editor bounds' }
    $null = Wait-Until "all of '$label' is visible above the footer" {
        $node = Named $label
        if (-not $node) { return }
        $bounds = $node.Current.BoundingRectangle
        $bounds.Height -gt 0 -and $bounds.Width -gt 0 -and -not $node.Current.IsOffscreen -and
            $bounds.Top -ge (Field $up).Current.BoundingRectangle.Bottom -and
            $bounds.Bottom -le (Named (Local-Text 'Guardar')).Current.BoundingRectangle.Top -and
            $bounds.Left -ge $origin.X -and $bounds.Right -le ($origin.X + $rect.Right + 1)
    } 5
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'native library window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 30, 30, 1040, 740, $true)
    Open-Limits $limited -Keyboard:(-not $Reopen)
    if (-not $Reopen) {
        Check-Rates '0' '0'
        Check-Maximum 'Máximo actual' 'Sin límite' 'Sin límite'
        Check-Layout 'Máximo actual' 'limits-attached'
        Invoke-Button (Local-Text 'Separar diálogo en una ventana')
        $windowHandle = Wait-Until 'detached native limits dialog' {
            $handle = [SmokeWindow]::FindTitle($app.Id, $editorTitle)
            if ($handle -ne [IntPtr]::Zero) { $handle }
        }
        $detached = $windowHandle
        Enter-Rate $down ''
        $null = Wait-Until 'an empty limit cannot be saved' {
            (Named (Local-Text 'Introduce un entero entre 0 y 976562 KiB/s.')) -and -not (Named (Local-Text 'Guardar')).Current.IsEnabled
        }
        Check-Hint 'Introduce un entero entre 0 y 976562 KiB/s.'
        Check-Maximum 'Máximo al guardar' '—' 'Sin límite'
        Enter-Rate $down '97656'
        # After rejecting the last digit, Home and a valid digit at the
        # beginning make the processed edit observable through UI Automation.
        [TrackerText]::Type($windowHandle, '3')
        [TrackerText]::Press($windowHandle, 36)
        [TrackerText]::Type($windowHandle, '2')
        Check-Rates '297656' '0'
        Enter-Rate $down '000017'
        [TrackerText]::Type($windowHandle, '8')
        Check-Layout 'Máximo al guardar' 'limits-six-digits'
        # Home/Delete runs after the attempted seventh digit. Remove one leading
        # zero and verify the remaining spelling instead of sampling a stale frame.
        [TrackerText]::Press($windowHandle, 36)
        [TrackerText]::Press($windowHandle, 0x2e)
        Check-Rates '00017' '0'
        Enter-Rate $down '976562'
        Check-Rates '976562' '0'
        Enter-Rate $down '256'
        Enter-Rate $up '7'
        Check-Maximum 'Máximo al guardar' '256 KiB/s · Esta transferencia' '7 KiB/s · Esta transferencia'
        $windowHandle = $manager
        Invoke-Button (Local-Text 'Perfil normal')
        Invoke-Button (Local-Text 'Alternativo')
        $null = Wait-Until 'alternative profile while the detached draft is open' { Named (Local-Text 'Perfil alternativo') }
        $windowHandle = $detached
        Check-Rates '256' '7'
        Check-Maximum 'Máximo al guardar' '64 KiB/s · Perfil alternativo' '7 KiB/s · Esta transferencia'
        Check-Hint 'El perfil se comparte entre las transferencias. Usa 0 para seguirlo.'
        Check-Layout 'Máximo al guardar' 'limits'
        # MoveWindow bypasses the minimum tracking size used by interactive resizing.
        # Convert the supported client size to a frame, accounting for non-client chrome.
        $frame = [SmokeWindow+Rect]::new()
        $client = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($detached, [ref]$frame) -or
            -not [SmokeWindow]::GetClientRect($detached, [ref]$client)) { throw 'Cannot measure limits window' }
        $originalField = (Field $down).Current.BoundingRectangle
        $scale = $originalField.Height / 32
        $width = [int][Math]::Ceiling(390 * $scale) + $frame.Right - $frame.Left - $client.Right
        $height = [int][Math]::Ceiling(333 * $scale) + $frame.Bottom - $frame.Top - $client.Bottom
        if (-not [SmokeWindow]::MoveWindow($detached, 30, 30, $width, $height, $true)) { throw 'Cannot resize transfer limits' }
        $null = Wait-Until 'minimum client size and reflowed rate columns' {
            [SmokeWindow]::GetWindowRect($detached, [ref]$frame) -and
                $frame.Right - $frame.Left -eq $width -and $frame.Bottom - $frame.Top -eq $height -and
                (Field $down).Current.BoundingRectangle.Width -lt $originalField.Width - 4
        }
        Check-Maximum 'Máximo al guardar' '64 KiB/s · Perfil alternativo' '7 KiB/s · Esta transferencia'
        Check-Hint 'El perfil se comparte entre las transferencias. Usa 0 para seguirlo.'
        Check-Layout 'Máximo al guardar' 'limits-compact'
        Enter-Rate $down '64'
        Check-Maximum 'Máximo al guardar' '64 KiB/s · Ambos límites' '7 KiB/s · Esta transferencia'
        Enter-Rate $down '0'
        Check-Maximum 'Máximo al guardar' '64 KiB/s · Perfil alternativo' '7 KiB/s · Esta transferencia'
        $windowHandle = $manager
        Invoke-Button (Local-Text 'Perfil alternativo')
        Invoke-Button (Local-Text 'Normal')
        $null = Wait-Until 'normal profile restored before saving' { Named (Local-Text 'Perfil normal') }
        $windowHandle = $detached
        Check-Maximum 'Máximo al guardar' 'Sin límite' '7 KiB/s · Esta transferencia'
        Enter-Rate $down '16'
        Check-Maximum 'Máximo al guardar' '16 KiB/s · Esta transferencia' '7 KiB/s · Esta transferencia'
        $null = Wait-Until 'edited download rate focused before submitting' { (Field $down).Current.HasKeyboardFocus }
        [TrackerText]::Press($windowHandle, 13)
        $windowHandle = $manager
        $null = Wait-Until 'saved limits and closed detached dialog' {
            [SmokeWindow]::FindTitle($app.Id, $editorTitle) -eq [IntPtr]::Zero
        }
    } else {
        Check-Rates '16' '7'
        Check-Maximum 'Máximo actual' '16 KiB/s · Esta transferencia' '7 KiB/s · Esta transferencia'
        Invoke-Button (Local-Text 'Quitar límites')
        Check-Rates '0' '0'
        Check-Maximum 'Máximo al guardar' 'Sin límite' 'Sin límite'
        Invoke-Button (Local-Text 'Cancelar')
        Return-Library
        Check-ReturnedFocus $limited
        Invoke-Button (Local-Text 'Límites de esta transferencia')
        Check-Rates '16' '7'
        Invoke-Button (Local-Text 'Cancelar')
        Return-Library
        Open-Limits $sibling
        Check-Rates '0' '0'
        Invoke-Button (Local-Text 'Cancelar')
        Return-Library
        Check-ReturnedFocus $sibling
        foreach ($name in @($limited, $sibling)) {
            Select-Row $name
            Invoke-Button (Local-Text 'Reanudar')
        }
        $null = Wait-Until 'limited download and verified unrestricted sibling' {
            Test-Path -LiteralPath (Join-Path $Work 'individual-verified')
        } 50
        Invoke-Button (Local-Text 'Perfil normal')
        Invoke-Button (Local-Text 'Alternativo')
        $null = Wait-Until 'global alternative profile' { Named (Local-Text 'Perfil alternativo') }
        Select-Row $limited
        Invoke-Button (Local-Text 'Límites de esta transferencia')
        Check-Rates '16' '7'
        Enter-Rate $down '256'
        Check-Maximum 'Máximo al guardar' '64 KiB/s · Perfil alternativo' '7 KiB/s · Esta transferencia'
        Check-Layout 'Máximo al guardar' 'limits-attached'
        Invoke-Button (Local-Text 'Guardar')
        $null = Wait-Until 'individual limits dialog closed' { -not (Field $down) }
        $expected = "$down  $(Limit-Description '64 KiB/s · Perfil alternativo')`n$up  $(Limit-Description '7 KiB/s · Esta transferencia')"
        $null = Wait-Until 'inspector exposes the effective caps and the source for each direction' {
            (Get-UiDescription $windowHandle (Local-Text 'Límites de esta transferencia')) -ceq $expected
        }
        [IO.File]::WriteAllText((Join-Path $Work 'combined'), '')
        $null = Wait-Until 'lower global limit measured alongside the 256 KiB/s transfer cap' {
            Test-Path -LiteralPath (Join-Path $Work 'global-verified')
        } 30
        Invoke-Button (Local-Text 'Límites de esta transferencia')
        Check-Rates '256' '7'
        Check-Maximum 'Máximo actual' '64 KiB/s · Perfil alternativo' '7 KiB/s · Esta transferencia'
        Invoke-Button (Local-Text 'Quitar límites')
        Invoke-Button (Local-Text 'Guardar')
        $null = Wait-Until 'transfer limits removed' { -not (Field $down) }
        $null = Wait-Until 'own limit indicator disappears after resetting' { -not (Named (Local-Text 'Límites de esta transferencia')) }
        Invoke-Button (Local-Text 'Perfil alternativo')
        [IO.File]::WriteAllText((Join-Path $Work 'restoring-normal'), '')
        Invoke-Button (Local-Text 'Normal')
        $null = Wait-Until 'unlimited transfer verified on disk' { Test-Path -LiteralPath (Join-Path $Work 'finished') } 35
    }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) { throw 'Library did not close normally' }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and $app.HasExited) { $details += " | process exited $($app.ExitCode)" }
    elseif ($app) {
        $details += " | live PID $($app.Id), worker window $windowHandle, current library $([SmokeWindow]::Find($app.Id))"
    }
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        if ($Capture) {
            try {
                $picture = Get-WindowBitmap -IncludeCaption
                try { $picture.Save((Join-Path $Work 'limits-failure.png'), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $picture.Dispose() }
            } catch {}
        }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
