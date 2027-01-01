# Native geometry and keyboard checks for the file selection menu.
param([string]$Application, [string]$Work, [ValidateSet('Import','Edit')][string]$Phase, [switch]$Baseline, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'menu-case.json') | ConvertFrom-Json
$l = $case.labels
$commands = @($l.all, $l.none, $l.video, $l.audio, $l.paired, $l.initial)
$levels = @($l.low, $l.normal, $l.high)
$app = $null
$windowHandle = [IntPtr]::Zero

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class PickerInk {
    [StructLayout(LayoutKind.Sequential)] struct GuiState {
        public uint Size, Flags;
        public IntPtr Active, Focus, Capture, Menu, Moving, Caret;
        public int Left, Top, Right, Bottom;
    }
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, IntPtr process);
    [DllImport("user32.dll")] static extern bool GetGUIThreadInfo(uint thread, ref GuiState state);
    public static bool HasNativeFocus(IntPtr window) {
        var state = new GuiState { Size = (uint)Marshal.SizeOf(typeof(GuiState)) };
        return GetGUIThreadInfo(GetWindowThreadProcessId(window, IntPtr.Zero), ref state)
            && state.Active == window && state.Focus == window;
    }
    static bool IsOutline(Color pixel, Color face) {
        int contrast = Math.Max(Math.Abs(pixel.R-face.R), Math.Max(Math.Abs(pixel.G-face.G),Math.Abs(pixel.B-face.B)));
        return contrast > 45 && pixel.R-pixel.G > 35 && pixel.R-pixel.B > 50;
    }
    public static int FocusEdges(Bitmap bitmap, Rectangle rect, int depth) {
        int x = rect.Left + rect.Width/2, y = rect.Top + rect.Height/2;
        Color face = bitmap.GetPixel(rect.Left+depth+3,y);
        bool top = false, bottom = false, left = false, right = false;
        for (int i=0; i<depth; i++) {
            top |= IsOutline(bitmap.GetPixel(x,rect.Top+i),face);
            bottom |= IsOutline(bitmap.GetPixel(x,rect.Bottom-1-i),face);
            left |= IsOutline(bitmap.GetPixel(rect.Left+i,y),face);
            right |= IsOutline(bitmap.GetPixel(rect.Right-1-i,y),face);
        }
        return (top?1:0) + (bottom?1:0) + (left?1:0) + (right?1:0);
    }
    public static Rectangle Bounds(Bitmap image, Rectangle area, Color background) {
        int left = area.Right, top = area.Bottom, right = area.Left, bottom = area.Top;
        for (int y = area.Top; y < area.Bottom; y++)
            for (int x = area.Left; x < area.Right; x++) {
                Color c = image.GetPixel(x, y);
                if (Math.Max(Math.Abs(c.R-background.R),Math.Max(Math.Abs(c.G-background.G),Math.Abs(c.B-background.B))) < 48) continue;
                left = Math.Min(left,x); top = Math.Min(top,y); right = Math.Max(right,x+1); bottom = Math.Max(bottom,y+1);
            }
        return right > left ? Rectangle.FromLTRB(left,top,right,bottom) : Rectangle.Empty;
    }
}
'@

function Write-Step([string]$action) {
    Add-Content -LiteralPath (Join-Path $Work "menu-progress-$Phase.txt") -Encoding UTF8 -Value ("{0:u} {1}" -f [DateTime]::UtcNow,$action)
}

function Click-Caption([string]$caption) {
    Write-Step "Invoke '$caption'"
    Invoke-Button $caption
}

function Count-Is([int]$amount) { Named ($l.counter -f $amount,$case.paths.Count) }

function Check-Selection([int[]]$wanted) {
    Write-Step "Check included file indices [$($wanted -join ', ')]"
    $null = Wait-Until "the $Phase picker has the expected checkboxes" {
        if (-not (Count-Is $wanted.Count)) { return $false }
        $rows = @(Controls)
        for ($i = 0; $i -lt $case.paths.Count; $i++) {
            $name = $l.checkbox -f $case.paths[$i]
            $node = $rows | Where-Object { $_.Current.Name -ceq $name } | Select-Object -First 1
            if (-not $node) { return $false }
            $value = $node.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
            if (($value -eq [Windows.Automation.ToggleState]::On) -ne ($wanted -contains $i)) { return $false }
        }
        $true
    }
}

function Press-To([int]$key, [string]$caption) {
    Write-Step "Press virtual key $key and check focus on '$caption'"
    [TrackerText]::Press($windowHandle, $key)
    $null = Wait-Until "focus on '$caption' after key $key" { (Named $caption -Actionable).Current.HasKeyboardFocus }
}

function Keyboard-Menu([switch]$UseDown) {
    Write-Step "Focus the menu trigger before opening it"
    $anchor = Named $l.anchor -Actionable
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    # Keep hover away from the menu while inspecting the actual keyboard outline.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]0x00050005)
    $anchor.SetFocus()
    $null = Wait-Until 'the menu trigger has keyboard focus' { (Named $l.anchor -Actionable).Current.HasKeyboardFocus }
    if ($UseDown) { Press-To 0x28 $l.all }
    else { Press-To 0x0d $l.all }
}

function Measure-Menu([string]$state, [string[]]$captions) {
    Write-Step "Measure $state in the $Phase window"
    $null = Wait-Until 'the priority footer and menu have appeared' { (Named $l.high -Actionable) -and (Named $l.anchor -Actionable) }
    Start-Sleep -Milliseconds 260
    $outer = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    $client = [SmokeWindow+Rect]::new()
    [void][SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer)
    [void][SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)
    [void][SmokeWindow]::GetClientRect($windowHandle, [ref]$client)
    $frame = Get-WindowBitmap -IncludeCaption
    try {
        $file = "menu-$($Phase.ToLower())-$state"
        if ($Capture) { $frame.Save((Join-Path $Work "$file.png"), [Drawing.Imaging.ImageFormat]::Png) }
        $items = [ordered]@{}
        $controls = @(Controls)
        $scale = (Named $l.search).Current.BoundingRectangle.Height / 32
        foreach ($caption in $captions) {
            $node = $controls | Where-Object { $_.Current.Name -ceq $caption -and $_.Current.ControlType -ne [Windows.Automation.ControlType]::Text } | Select-Object -First 1
            if (-not $node) { throw "Missing menu control '$caption' in $state" }
            $r = $node.Current.BoundingRectangle
            $inside = -not $r.IsEmpty -and $r.Left -ge $origin.X -and $r.Top -ge $origin.Y -and
                $r.Right -le $origin.X+$client.Right -and $r.Bottom -le $origin.Y+$client.Bottom
            $row = [ordered]@{ x=$r.Left-$outer.Left; y=$r.Top-$outer.Top; width=$r.Width; height=$r.Height; withinClient=$inside; focused=$node.Current.HasKeyboardFocus }
            if ($inside) {
                # Exclude focus outlines, rounded corners and the trigger chevron.
                $inset = if ($Baseline) { 3 } else { 6 }
                $trim = if ($caption -ceq $l.anchor) { 23 } else { $inset }
                $area = [Drawing.Rectangle]::FromLTRB([int][Math]::Ceiling($row.x+$inset*$scale),
                    [int][Math]::Ceiling($row.y+$inset*$scale), [int][Math]::Floor($row.x+$r.Width-$trim*$scale),
                    [int][Math]::Floor($row.y+$r.Height-$inset*$scale))
                $bg = $frame.GetPixel($area.Left, [int]($row.y+$r.Height/2))
                $box = [Drawing.Rectangle]::new([int]$row.x,[int]$row.y,[int]$r.Width,[int]$r.Height)
                $row.focusEdges = [PickerInk]::FocusEdges($frame,$box,[int][Math]::Ceiling(4*$scale))
                $ink = [PickerInk]::Bounds($frame, $area, $bg)
                if (-not $ink.IsEmpty) {
                    $row.leftInk = $ink.Left-$row.x
                    $row.rightInk = $row.x+$row.width-$ink.Right
                    $row.baseline = (Get-TextBaseline $frame $area $bg) - $row.y
                }
            }
            $items[$caption] = $row
        }
        $headings = [ordered]@{}
        foreach ($caption in @($l.scope, $l.levels)) {
            $heading = $controls | Where-Object { $_.Current.Name -ceq $caption -and $_.Current.ControlType -eq [Windows.Automation.ControlType]::Text } | Select-Object -First 1
            if (-not $heading) { throw "Missing selection menu heading '$caption' in $state" }
            $r = $heading.Current.BoundingRectangle
            $headings[$caption] = [ordered]@{x=$r.Left-$outer.Left; y=$r.Top-$outer.Top; width=$r.Width; height=$r.Height}
            if (-not $Baseline -and ($r.IsEmpty -or $r.Left -lt $origin.X -or $r.Top -lt $origin.Y -or
                    $r.Right -gt $origin.X+$client.Right -or $r.Bottom -gt $origin.Y+$client.Bottom)) {
                throw "The menu heading '$caption' falls outside the client in $state"
            }
        }
        $window = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
        $result = [ordered]@{
            productVersion=[Diagnostics.FileVersionInfo]::GetVersionInfo($Application).ProductVersion
            language=$case.language; theme=$case.theme; phase=$Phase; state=$state
            title=$window.Current.Name; windowClass=$window.Current.ClassName; scale=$scale
            nativeFocus=[PickerInk]::HasNativeFocus($windowHandle)
            clientWidth=$client.Right; clientHeight=$client.Bottom; headings=$headings; items=$items
        }
        $result | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $Work "$file.json") -Encoding UTF8
        return $result
    } finally { $frame.Dispose() }
}

function Confirm-Geometry($sample, [string[]]$actions) {
    $scale = $sample.scale
    $items = $sample.items
    $trigger = $items[$l.anchor]
    $heading = $sample.headings[$l.scope]
    $footer = $sample.headings[$l.levels]
    foreach ($name in (@($l.anchor) + $actions + $levels)) {
        $r = $items[$name]
        if (-not $r.withinClient -or [Math]::Abs($r.height-32*$scale) -gt 1 -or $null -eq $r.baseline) {
            throw "The painted '$name' target does not occupy a complete control row: $($r | ConvertTo-Json -Compress)"
        }
        if ([Math]::Abs($r.baseline-$trigger.baseline) -gt 1.5) { throw "The baseline of '$name' differs from the trigger: $($r.baseline) versus $($trigger.baseline)" }
    }
    $reference = $items[$actions[0]]
    foreach ($name in $actions) {
        $r = $items[$name]
        if ($r.y -lt $heading.y+$heading.height-1 -or $r.y+$r.height -gt $footer.y+1) {
            throw "The command '$name' overlaps a section heading in $($sample.state)"
        }
        if ([Math]::Abs($r.x-$reference.x) -gt 1 -or [Math]::Abs($r.width-$reference.width) -gt 1 -or
            [Math]::Abs($r.leftInk-12*$scale) -gt 2 -or $r.rightInk -lt 10*$scale) {
            throw "The caption or its row is misaligned for '$name': $($r | ConvertTo-Json -Compress)"
        }
    }
    for ($i = 0; $i -lt $levels.Count; $i++) {
        $r = $items[$levels[$i]]
        if ([Math]::Abs($r.width-$items[$l.low].width) -gt 1 -or [Math]::Abs($r.y-$items[$l.low].y) -gt 1 -or
                [Math]::Abs($r.leftInk-$r.rightInk) -gt 3 -or ($i -and $r.x -le $items[$levels[$i-1]].x)) {
            throw "The priority strip is uneven at '$($levels[$i])': $($r | ConvertTo-Json -Compress)"
        }
    }
}

function Choose([string]$caption, [int[]]$wanted) {
    Click-Caption $l.anchor
    Click-Caption $caption
    Check-Selection $wanted
}

function Check-FixedFooter($first, $current) {
    foreach ($name in $levels) {
        if ([Math]::Abs($first.items[$name].y-$current.items[$name].y) -gt 1) {
            throw "Scrolling moved the priority '$name'"
        }
    }
}

function Check-FocusOutline($sample, [string]$expected) {
    foreach ($name in $sample.items.Keys) {
        $r = $sample.items[$name]
        if ($name -ceq $expected) {
            if (-not $r.focused -or $r.focusEdges -ne 4) {
                throw "The focused '$name' does not have a complete painted outline in $($sample.state): $($r | ConvertTo-Json -Compress)"
            }
        } elseif ($r.focusEdges -gt 0) {
            throw "The unfocused '$name' still has a focus outline in $($sample.state)"
        }
    }
}

try {
    Write-Step 'Launch the local fixture'
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    if ($Phase -eq 'Import') { $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"' }
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'the isolated library' { $h = [SmokeWindow]::Find($app.Id); if ($h -ne [IntPtr]::Zero) { $h } } 30
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 20, 20, 1040, 760, $true)
    if ($Phase -eq 'Edit') {
        Click-Caption 'Faro al norte'
        Click-Caption $l.files
        Click-Caption $l.choose
        Click-Caption $l.detach
        $windowHandle = Wait-Until 'a separate top-level file editor' {
            $h = [SmokeWindow]::FindTitle($app.Id, "$($l.editor) · Faro al norte · RustTorrent")
            if ($h -ne [IntPtr]::Zero -and $h -ne $manager) { $h }
        }
        [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 620, 535, $true)
        Check-Selection @(1,2,3)
    } else { Check-Selection @(0,1,2,3,4) }

    Click-Caption $l.anchor
    $wide = Measure-Menu 'regular' (@($l.anchor) + $commands + $levels)
    if ($Baseline) {
        foreach ($name in $commands) {
            if ($wide.items[$name].height -gt $wide.items[$l.anchor].height-8*$wide.scale) {
                throw "Expected to reproduce the short command '$name' in the previous release"
            }
        }
        foreach ($name in $levels) {
            if ([Math]::Abs($wide.items[$name].height-$wide.items[$l.anchor].height) -gt 1) {
                throw "The previous priority action '$name' must match the trigger height"
            }
        }
    } else {
        Confirm-Geometry $wide $commands
        Check-FocusOutline $wide $l.all
    }
    Click-Caption $l.none
    Check-Selection @()
    Choose $l.all @(0,1,2,3,4)
    Choose $l.initial $(if ($Phase -eq 'Import') { 0,1,2,3,4 } else { 1,2,3 })
    if ($Phase -eq 'Import') {
        Choose $l.audio @(4)
        Choose $l.video @(2)
        Choose $l.paired @(1,2,3)
        Click-Caption $l.pause
        Click-Caption $l.add
        $null = Wait-Until 'the paused import has finished and the file request has been acknowledged' {
            -not (Named $l.search) -and (Named 'Faro al norte' -Actionable).Current.IsEnabled
        } 30
    } else {
        # Six full-height command rows and their fixed footer cannot fit at this height.
        [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 460, 280, $true)
        if ($Baseline) {
            Click-Caption $l.anchor
            $null = Measure-Menu 'compact' (@($l.anchor) + $commands + $levels)
            [TrackerText]::Press($windowHandle, 0x1b)
        } else {
            Keyboard-Menu
            $first = Measure-Menu 'compact-top' (@($l.anchor, $l.all) + $levels)
            Confirm-Geometry $first @($l.all)
            Check-FocusOutline $first $l.all
            Press-To 0x28 $l.none
            Press-To 0x1b $l.anchor
            if (-not (Count-Is 3) -or (Named $l.all -Actionable)) { throw 'Escape changed the selection or left the menu open' }
            Keyboard-Menu -UseDown
            $audio = Named $l.audio -Actionable
            if (-not $audio) { throw 'UI Automation cannot find the offscreen audio command' }
            $heading = (Named $l.scope).Current.BoundingRectangle
            $footer = (Named $l.levels).Current.BoundingRectangle
            $bounds = $audio.Current.BoundingRectangle
            if (-not $bounds.IsEmpty -and $bounds.Height -ge 31*$first.scale -and
                    $bounds.Top -ge $heading.Bottom -and $bounds.Bottom -le $footer.Top) {
                throw 'The compact fixture must initially hide the audio command below the list'
            }
            Write-Step 'Set Windows UI Automation focus directly on the offscreen audio command'
            $audio.SetFocus()
            $null = Wait-Until 'UI Automation focus on the offscreen audio command' { (Named $l.audio -Actionable).Current.HasKeyboardFocus }
            $fromUia = Measure-Menu 'compact-uia' (@($l.anchor, $l.audio) + $levels)
            Confirm-Geometry $fromUia @($l.audio)
            Check-FixedFooter $first $fromUia
            Check-FocusOutline $fromUia $l.audio
            Press-To 0x1b $l.anchor
            if (-not (Count-Is 3)) { throw 'Focusing an offscreen command changed the file selection' }
            foreach ($choice in @(@{ command=$l.audio; count=1 }, @{ command=$l.paired; count=3 })) {
                Keyboard-Menu
                foreach ($name in $commands[1..5]) {
                    Press-To 0x28 $name
                    if ($name -ceq $choice.command) { break }
                }
                [TrackerText]::Press($windowHandle, 0x0d)
                $null = Wait-Until "Enter applies '$($choice.command)' in the compact menu" {
                    -not (Named $l.all -Actionable) -and (Count-Is $choice.count)
                }
            }
            Keyboard-Menu
            foreach ($name in $commands[1..5]) { Press-To 0x28 $name }
            $last = Measure-Menu 'compact-bottom' (@($l.anchor, $l.initial) + $levels)
            Confirm-Geometry $last @($l.initial)
            Check-FixedFooter $first $last
            Check-FocusOutline $last $l.initial
            if ($last.items[$l.initial].y-$first.items[$l.all].y -ge 4.8*$first.items[$l.all].height) {
                throw 'The compact fixture did not require the command list to scroll'
            }
            Press-To 0x28 $l.low
            Press-To 0x27 $l.normal
            Press-To 0x25 $l.low
            Press-To 0x23 $l.high
            Press-To 0x24 $l.all
            Press-To 0x09 $l.none
            Invoke-Modified 16 { Press-To 0x09 $l.all }
            Press-To 0x23 $l.high
            $priority = Measure-Menu 'compact-priority' (@($l.anchor, $l.all) + $levels)
            Confirm-Geometry $priority @($l.all)
            Check-FixedFooter $first $priority
            Check-FocusOutline $priority $l.high
            [TrackerText]::Press($windowHandle, 0x0d)
            $null = Wait-Until 'Enter applies priority and closes the menu' { -not (Named $l.all -Actionable) }
        }
        [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 620, 535, $true)
        Check-Selection @(1,2,3)
        if (-not $Baseline) {
            foreach ($path in $case.paths) {
                $null = Wait-Until "high priority for $path" { Named "$($l.priority) · $path" -Actionable }
            }
            Click-Caption $l.save
        } else { Click-Caption $l.cancel }
        $windowHandle = $manager
        $null = Wait-Until 'the detached editor has closed' {
            [SmokeWindow]::FindTitle($app.Id, "$($l.editor) · Faro al norte · RustTorrent") -eq [IntPtr]::Zero
        }
    }
    Write-Step 'Close the library and wait for the session to be saved'
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(18000) -or $app.ExitCode -ne 0) { throw 'The fixture did not exit cleanly' }
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
            if ($Capture) {
                $frame = Get-WindowBitmap -IncludeCaption
                try { $frame.Save((Join-Path $Work "menu-$Phase-failure.png"), [Drawing.Imaging.ImageFormat]::Png) }
                finally { $frame.Dispose() }
            }
        } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
