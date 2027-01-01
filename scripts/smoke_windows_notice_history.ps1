# Worker for smoke_windows_notice_history.py on its private desktop.
param([string]$Application, [string]$Work, [int]$Width, [int]$Height, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')

function Save-History([string]$stage) {
    if (-not $Capture) { return }
    # UIA can publish a changed count before Windows presents the new frame.
    Start-Sleep -Milliseconds 200
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $Work "history-$stage.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Unread-Count {
    $label = Get-UiDescription $windowHandle 'Siguiente sin leer'
    if ($label -match '^(\d+) sin leer$') { [int]$Matches[1] }
}

function History-Links {
    $window = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    $buttons = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Button)
    $top = (Named 'Página siguiente').Current.BoundingRectangle.Bottom
    foreach ($element in $window.FindAll($descendants, $buttons)) {
        $name = $element.Current.Name
        if ($name -notlike 'Atlas local,*') { continue }
        $r = $element.Current.BoundingRectangle
        if ($r.Top -ge $top + 16 -and $r.Bottom -lt $origin.Y + $Height -and $r.Height -ge 31) {
            [pscustomobject]@{Name=$name; Top=$r.Top; Rect=$r}
        }
    }
}

function Click-Transfer($link) {
    # A virtualized control may have a UIA node even when a stale scroll clip
    # hides it. Click its actual position, then verify which torrent was selected.
    if ([SmokeWindow]::Find($app.Id) -ne $windowHandle) { throw 'Test manager changed' }
    $x = [int]($link.Rect.Left - $origin.X + $link.Rect.Width/2)
    $y = [int]($link.Rect.Top - $origin.Y + $link.Rect.Height/2)
    if ($x -le 0 -or $x -ge $Width -or $y -le 0 -or $y -ge $Height) { throw 'Transfer outside manager' }
    $point = [IntPtr](($y -shl 16) -bor $x)
    # Post the whole click together. On a hidden desktop WM_MOUSELEAVE may
    # otherwise arrive between the synthetic move and the button press.
    [void][SmokeWindow]::PostMessage($windowHandle,0x86,[IntPtr]1,[IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle,7,[IntPtr]::Zero,[IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle,0x200,[IntPtr]::Zero,[IntPtr]($point.ToInt64()+1))
    foreach ($message in 0x200,0x201,0x202) {
        if (-not [SmokeWindow]::PostMessage($windowHandle,$message,[IntPtr][int]($message -eq 0x201),$point)) {
            throw 'Could not click the second transfer'
        }
    }
    $null = Wait-Until 'the second link closes history' { -not (Named 'Cerrar notificaciones') } 6
    $null = Wait-Until 'the second link selects its exact transfer' {
        $row = Transfer-Row $link.Name
        $row -and $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
            [Windows.Automation.ToggleState]::On
    }
}

# Read the painted divider immediately above the tab strip or status bar.
# Both run to the right edge, outside the table and file controls.
function Find-Divider($frame, [int]$top) {
    $x = $frame.Width - 2
    for ($y = $top - 1; $y -ge $top - 16; $y--) {
        $value = $frame.GetPixel($x,$y).G
        if ([Math]::Abs($value - $frame.GetPixel($x,$y-1).G) -gt 10 -and
            [Math]::Abs($value - $frame.GetPixel($x,$y+1).G) -gt 10) { return $y }
    }
    throw "Missing divider above y=$top"
}

function Client-Box($element) {
    $r = $element.Current.BoundingRectangle
    [Drawing.Rectangle]::new($r.Left - $origin.X, $r.Top - $origin.Y, $r.Width, $r.Height)
}

function Test-JumpRows($frame, $boxes, $target) {
    $header = $boxes['Nombre']
    $split = Find-Divider $frame $boxes['Archivos'].Top
    if ($target.Top -lt $header.Bottom -or $target.Bottom -gt $split) {
        throw "Selected transfer $target is outside the table at $($header.Bottom)..$split"
    }
    # Every title has the same prefix. Compare visible strokes with the
    # selected row in this frame, not the full virtualized UIA row bounds.
    $left = $header.Left + 6
    $bands = @()
    $start = $null
    for ($y = $header.Bottom; $y -le $split; $y++) {
        $ink = 0
        $bg = $frame.GetPixel($left,$y).G
        for ($x = $left + 2; $x -lt $left + 100 -and $ink -lt 4; $x++) {
            if ([Math]::Abs($frame.GetPixel($x,$y).G - $bg) -gt 55) { $ink++ }
        }
        if ($ink -ge 4) {
            if ($null -eq $start) { $start = $y }
        } elseif ($null -ne $start) {
            $bands += [pscustomobject]@{top=$start; bottom=$y; height=$y-$start}
            $start = $null
        }
    }
    $selected = @($bands | Where-Object { $_.top -ge $target.Top -and $_.bottom -le $target.Bottom })
    if ($selected.Count -ne 1 -or $selected[0].height -lt 7) { throw "Unreadable selection at $target" }
    $summary = [ordered]@{top=$header.Bottom; split=$split; selected=@($target.Top,$target.Bottom); ink=$bands}
    if ($Capture) {
        $summary | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $Work 'history-rows.json') -Encoding UTF8
    }
    if ($bands | Where-Object { $_.height -lt $selected[0].height - 1 }) {
        throw "Clipped transfer text after jump: $($summary | ConvertTo-Json -Depth 4 -Compress)"
    }
    return $summary
}

function Move-Page([string]$from, [int]$navigation, [string]$expected, $viewport) {
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr](-1))
    [void][SmokeWindow]::PostMessage($windowHandle, 6, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    $null = Wait-Until "keyboard focus on '$from'" { (Transfer-Row $from).Current.HasKeyboardFocus }
    $bits = 0x01000001 -bor ([SmokeWindow]::MapVirtualKey($navigation, 0) -shl 16)
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$navigation, [IntPtr]$bits) -or
        -not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$navigation, [IntPtr]($bits -bor 0xc0000000))) {
        throw "Could not post navigation key $navigation"
    }
    $null = Wait-Until "one visible page to '$expected'" {
        $row = Transfer-Row $expected
        if (-not $row) { return $false }
        $b = Client-Box $row
        $b.Top -ge $viewport.top -and $b.Bottom -le $viewport.split -and
            $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
                [Windows.Automation.ToggleState]::On
    }
}

function Test-Inspector([string]$stage, [switch]$Recovery, [switch]$Files, [string]$Jump, $Fixed, $Details, $Destination) {
    $actions = @('Localizar carpeta…','Reintentar','Detalles técnicos')
    $toolbar = @('Buscar en el torrent','Elegir archivos…','Ubicación','Subir un nivel')
    $wanted = $actions + $toolbar + @('Nombre','Archivos','Perfil normal')
    $boxes = @{}
    $pathBox = $null
    foreach ($element in (Controls)) {
        $name = $element.Current.Name
        if ($Destination -and $name -eq $Destination -and $element.Current.IsEnabled -and
            $element.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsInvokePatternAvailableProperty)) {
            # Verify the copy action without writing the user's clipboard.
            $pathBox = Client-Box $element
        }
        if ($name -notin $wanted) { continue }
        $box = Client-Box $element
        # The main toolbar also contains Retry. Use the one in the inspector.
        if ($name -eq 'Reintentar' -and $boxes[$name].Top -gt $box.Top) { continue }
        $boxes[$name] = $box
    }
    $frame = Get-WindowBitmap
    try {
        $footer = Find-Divider $frame $boxes['Perfil normal'].Top
        $tabs = $boxes['Archivos']
        $view = if ($Jump) {
            Test-JumpRows $frame $boxes (Client-Box (Transfer-Row $Jump))
        }
        $positions = [ordered]@{tabBottom=$tabs.Bottom; footer=$footer}
        $required = @()
        if ($Recovery) { $required += $actions }
        if ($Files) { $required += $toolbar }
        foreach ($key in ($actions + $toolbar)) {
            $b = $boxes[$key]
            if (-not $b -or $b.Top -lt $tabs.Bottom -or $b.Top -ge $footer) {
                if ($key -in $required) { throw "$stage missing inspector control '$key'" }
                continue
            }
            if ($b.Bottom -gt $footer -or $b.Right -gt $Width -or $b.Left -lt 0) {
                throw "$stage clipped '$key' at $b above footer y=$footer"
            }
            if ($key -notin $required) { throw "$stage unexpected inspector control '$key'" }
            if ($Fixed -and $key -in $actions -and -not $b.Equals($Fixed[$key])) {
                throw "$stage moved '$key' from $($Fixed[$key]) to $b"
            }
            $positions[$key] = @($b.Left, $b.Top, $b.Right, $b.Bottom)
            if ($key -eq 'Subir un nivel') { continue } # Disabled icon at the root folder.
            $text = [Drawing.Rectangle]::Inflate($b,-4,-4)
            $null = Get-TextBaseline $frame $text $frame.GetPixel($text.Left,$text.Top)
        }
        if ($Details) {
            # Only the visible portion of the scrollable report counts. The
            # first line and at least one further line must fit above the actions.
            $actionTop = $boxes['Localizar carpeta…'].Top
            $end = [Math]::Min($Details.Bottom, $actionTop)
            if ($Details.Top -lt $tabs.Bottom -or $end - $Details.Top -lt 32) {
                throw "No space for technical details at $Details above y=$end"
            }
            $textWidth = [Math]::Min($Details.Width, 260)
            $first = [Drawing.Rectangle]::new($Details.Left, $Details.Top, $textWidth, 16)
            $rest = [Drawing.Rectangle]::new($Details.Left, $first.Bottom, $textWidth, $end - $first.Bottom)
            $bg = $frame.GetPixel($first.Left - 3, $first.Top)
            $positions.lines = @((Get-TextBaseline $frame $first $bg), (Get-TextBaseline $frame $rest $bg))
            if ($positions.lines[1] - $positions.lines[0] -lt 12) { throw 'Only one diagnostic line is legible' }
            # Check all four rows above the buttons. The focused disclosure
            # can paint a one-pixel outline just outside its click target.
            $focus = $boxes['Detalles técnicos']
            $right = [Math]::Max($Details.Right - 14, [int]$pathBox.Right)
            for ($y = $actionTop - 4; $y -lt $actionTop; $y++) {
                $ink = 0
                for ($x = $Details.Left; $x -lt $right; $x++) {
                    if ($y -eq $focus.Top - 1 -and $x -ge $focus.Left - 1 -and $x -le $focus.Right) { continue }
                    if ([Math]::Abs($frame.GetPixel($x,$y).G - $bg.G) -gt 55) { $ink++ }
                    if ($ink -ge 3) { throw "Technical text at y=$y touches actions at y=$actionTop" }
                }
            }
            if (-not $pathBox -or $pathBox.Top -lt $Details.Bottom -or $pathBox.Bottom -gt $actionTop) {
                throw 'The selected destination must be copyable on its own line above the actions'
            }
            $positions.pathBaseline = Get-TextBaseline $frame $pathBox $bg
        }
        if ($Capture) {
            $positions | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work "history-$stage-controls.json") -Encoding UTF8
        }
        [pscustomobject]@{view=$view; boxes=$boxes}
    } finally { $frame.Dispose() }
}

function Wait-Tab([string]$name) {
    $null = Wait-Until "selected inspector tab '$name'" {
        $node = Named $name -Actionable
        if (-not $node) { return $false }
        $state = $node.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty)
        $state -eq [Windows.Automation.ToggleState]::On
    }
}

function Expanded-Details {
    # The native disclosure is a button without a toggle pattern. Locate the
    # multiline label without depending on the OS error wording.
    foreach ($element in (Controls)) {
        if ($element.Current.ControlType -eq [Windows.Automation.ControlType]::Text -and
            (Label $element) -match '[\r\n]') { return Client-Box $element }
    }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new($Application)
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'private library' {
        $hwnd = [SmokeWindow]::Find($app.Id)
        if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
    } 25
    # No matching row can be clicked in the library behind the popup.
    Invoke-Button 'Completadas'
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle,[ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing library bounds' }
    $w = $Width + $outer.Right - $outer.Left - $client.Right
    $h = $Height + $outer.Bottom - $outer.Top - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle,10,10,$w,$h,$true)) { throw 'Resize failed' }
    $origin = [SmokeWindow+Point]::new()
    $null = Wait-Until "library at $Width x $Height" {
        [SmokeWindow]::GetClientRect($windowHandle,[ref]$client) -and $client.Right -eq $Width -and
            $client.Bottom -eq $Height -and [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin)
    }
    Invoke-Button 'Notificaciones'
    $initial = Wait-Until 'first visible rows read out of 41 pending notices' {
        $count = Unread-Count
        if ($count -gt 0 -and $count -lt 41 -and (Get-UiDescription $windowHandle 'Pendientes') -eq '41') { $count }
    }
    Save-History 'unread'
    Invoke-Button 'Siguiente sin leer'
    $after = Wait-Until 'fewer unread notices' {
        $count = Unread-Count
        if ($count -gt 0 -and $count -lt $initial) { $count }
    }
    Save-History 'next'
    Invoke-Button 'Página siguiente'
    $null = Wait-Until 'page two with only the oldest transfer' { (Named 'Página 2 de 2') -and @(History-Links).Count -eq 1 }
    Save-History 'page2'
    Invoke-Button 'Página anterior'
    $null = Wait-Until 'returned to the first page' { Named 'Página 1 de 2' }
    $links = @(History-Links | Sort-Object Top)
    Save-History 'page1'
    if ($links.Count -lt 2 -or $links[0].Name -eq $links[1].Name -or $links[0].Rect.Bottom -ge $links[1].Top) {
        throw 'The first page must show two distinct, complete transfer links'
    }
    Click-Transfer $links[1]
    $null = Wait-Until 'folder recovery actions' { Named 'Localizar carpeta…' }
    Save-History 'selected'
    $compact = $Height -eq 470
    $jump = Test-Inspector 'jump' -Recovery -Files:(-not $compact) -Jump $links[1].Name
    # Move by exactly one painted page and back, without clamping at either end.
    $visible = $jump.view.ink.Count
    $fixture = Get-Content -LiteralPath (Join-Path $Work 'expected.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $titles = $fixture.title
    $index = [Array]::IndexOf($titles, $links[1].Name)
    if ($index -lt $visible) { throw 'Missing room for Page Up in the test library' }
    $other = $titles[$index - $visible]
    # Keep focus on the isolated input queue for both key strokes. Page Up
    # must hand focus to the new row before Page Down, without a UIA refocus.
    Invoke-Modified 0 -Activate {
        (Transfer-Row $links[1].Name).SetFocus()
        Move-Page $links[1].Name 0x21 $other $jump.view
        Save-History 'page-up'
        Move-Page $other 0x22 $links[1].Name $jump.view
        Save-History 'page-down'
    }
    if ($compact) {
        Wait-Tab 'Recuperación'
        Invoke-Button 'Archivos'
        Wait-Tab 'Archivos'
        Save-History 'files'
        $null = Test-Inspector 'files' -Files
        Invoke-Button 'Recuperación'
        Wait-Tab 'Recuperación'
        Save-History 'recovery'
    }
    $before = Test-Inspector 'recovery' -Recovery -Files:(-not $compact)
    Invoke-Button 'Detalles técnicos'
    $details = Wait-Until 'expanded technical details at rest' {
        $first = Expanded-Details
        if (-not $first) { return $false }
        Start-Sleep -Milliseconds 180
        if ($first.Equals((Expanded-Details))) { $first }
    }
    Save-History 'details'
    $null = Test-Inspector 'details' -Recovery -Files:(-not $compact) -Fixed $before.boxes -Details $details -Destination $fixture[$index].destination
    Invoke-Button 'Detalles técnicos'
    $null = Wait-Until 'collapsed technical details' { -not (Expanded-Details) }
    Save-History 'collapsed'
    $null = Test-Inspector 'collapsed' -Recovery -Files:(-not $compact) -Fixed $before.boxes
    [ordered]@{width=$Width; height=$Height; unread=$initial; remaining=$after; pageSize=$visible; pageUp=$other;
        first=$links[0].Name; selected=$links[1].Name} | ConvertTo-Json |
        Set-Content -LiteralPath (Join-Path $Work 'history-result.json') -Encoding UTF8
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'The test manager did not exit normally'
    }
    exit 0
} catch {
    $failure = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and $app.HasExited) {
        $failure = "RustTorrent exited with code $($app.ExitCode)" + [Environment]::NewLine + $failure
        $log = Join-Path $Work 'profile/diagnostics/debug.log'
        if ($Capture -and (Test-Path -LiteralPath $log)) {
            Copy-Item -LiteralPath $log -Destination (Join-Path $Work 'history-debug.log')
        }
    }
    $failure | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    if ($Capture) { $failure | Set-Content -LiteralPath (Join-Path $Work 'history-failure.txt') -Encoding UTF8 }
    if ($app -and -not $app.HasExited) {
        try { if ($windowHandle) { Save-History 'failed' } }
        finally { $app.Kill(); $app.WaitForExit() }
    }
    exit 1
}
