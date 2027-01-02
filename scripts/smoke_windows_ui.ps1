# Common native window and UI Automation support for private desktop smoke tests.
Add-Type -AssemblyName System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
public static class SmokeWindow {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect size);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr window, out Rect size);
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] private struct MinMaxInfo {
        public Point Reserved, MaxSize, MaxPosition, MinTrackSize, MaxTrackSize;
    }
    [DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
    private static extern IntPtr SendMessageTimeout(IntPtr window, uint msg, IntPtr wparam,
        ref MinMaxInfo info, uint flags, uint timeout, out UIntPtr result);
    public static Point MinimumTrackSize(IntPtr window) {
        var info = new MinMaxInfo();
        UIntPtr result;
        if (SendMessageTimeout(window, 0x24, IntPtr.Zero, ref info, 2, 3000, out result) == IntPtr.Zero)
            throw new Win32Exception();
        if (info.MinTrackSize.X <= 0 || info.MinTrackSize.Y <= 0)
            throw new InvalidOperationException("The native window did not report a minimum tracking size.");
        return info.MinTrackSize;
    }
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
    // WM_CHAR carries UTF-16 code units. The ANSI entry point can turn an
    // en dash into a control character and invalidate the entire text event.
    [DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Unicode)] public static extern bool PostMessage(IntPtr window, uint msg, IntPtr wparam, IntPtr lparam);
    [DllImport("user32.dll")] public static extern uint MapVirtualKey(uint key, uint mode);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr window, int x, int y, int width, int height, bool repaint);
    private delegate bool EnumProc(IntPtr window, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc callback, IntPtr param);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern uint RegisterWindowMessage(string name);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out int processId);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetWindowText(IntPtr window, StringBuilder text, int count);
    public static IntPtr Find(int processId) {
        return FindTitle(processId, "RustTorrent");
    }
    public static IntPtr FindTitle(int processId, string title) {
        return FindTitle(processId, title, true);
    }
    public static IntPtr FindTitle(int processId, string title, bool visibleOnly) {
        IntPtr found = IntPtr.Zero;
        EnumWindows(delegate(IntPtr window, IntPtr ignored) {
            int owner;
            GetWindowThreadProcessId(window, out owner);
            if ((processId == 0 || owner == processId) && (!visibleOnly || IsWindowVisible(window))) {
                var name = new StringBuilder(128);
                GetWindowText(window, name, name.Capacity);
                // Earlier installers use the bare name. Only the library gains a version.
                string caption = name.ToString();
                if (caption == title || (title == "RustTorrent" && System.Text.RegularExpressions.Regex.IsMatch(
                    caption, @"^RustTorrent \u00B7 v[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.+-]+)?\z"))) {
                    found = window;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
public static class TrackerText {
    static void Post(IntPtr window, uint msg, uint key, uint bits) {
        if (!SmokeWindow.PostMessage(window, msg, (IntPtr)(long)key, (IntPtr)(long)bits)) {
            throw new Win32Exception();
        }
    }
    // Winit groups consecutive WM_CHAR messages with the preceding key event.
    // Post the whole fixture URL in one native-call loop on the isolated HWND.
    public static void Type(IntPtr window, string line) {
        uint key = 0x87u; // VK_F24 does not translate into an extra character.
        uint bits = (SmokeWindow.MapVirtualKey(key, 0) << 16) | 1;
        Post(window, 0x100, key, bits);
        foreach (char c in line) Post(window, 0x102, c, bits);
        Post(window, 0x101, key, bits | 0xc0000000);
    }
    public static void Press(IntPtr window, uint key) {
        uint bits = (SmokeWindow.MapVirtualKey(key, 0) << 16) | 1;
        if (key == 0x2e) bits |= 1u << 24; // extended Delete key
        Post(window, 0x100, key, bits);
        Post(window, 0x101, key, bits | 0xc0000000);
    }
}
'@
[void][SmokeWindow]::SetProcessDPIAware()
$descendants = [Windows.Automation.TreeScope]::Descendants
$all = [Windows.Automation.Condition]::TrueCondition

function Get-UiDescription([IntPtr]$handle, [string]$name, [switch]$Focusable) {
    if (-not ('SmokeAutomation' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Reflection;
using System.Runtime.InteropServices;
// AccessKit exposes row status using native UIA FullDescription, which the
// Windows PowerShell 5.1 managed AutomationElement wrapper does not expose.
public sealed class SmokeAutomation : ITypeLibImporterNotifySink {
    [DllImport("oleaut32.dll", CharSet=CharSet.Unicode, PreserveSig=false)]
    static extern void LoadTypeLibEx(string path, int regKind, [MarshalAs(UnmanagedType.Interface)] out object lib);
    public void ReportEvent(ImporterEventKind kind, int code, string message) {}
    public Assembly ResolveRef(object lib) { return null; }
    static readonly Assembly types;
    static readonly object client, descendants;
    static readonly MethodInfo fromHandle, condition, combine, find, property;
    static SmokeAutomation() {
        object lib;
        LoadTypeLibEx(System.IO.Path.Combine(Environment.SystemDirectory, "UIAutomationCore.dll"), 2, out lib);
        types = new TypeLibConverter().ConvertTypeLibToAssembly(lib, "SmokeUia.dll", TypeLibImporterFlags.None,
            new SmokeAutomation(), null, null, "NativeUia", null);
        var automation = types.GetType("NativeUia.IUIAutomation");
        var element = types.GetType("NativeUia.IUIAutomationElement");
        client = Activator.CreateInstance(types.GetType("NativeUia.CUIAutomationClass"));
        descendants = Enum.Parse(types.GetType("NativeUia.TreeScope"), "TreeScope_Descendants");
        fromHandle = automation.GetMethod("ElementFromHandle");
        condition = automation.GetMethod("CreatePropertyCondition");
        combine = automation.GetMethod("CreateAndCondition");
        find = element.GetMethod("FindFirst");
        property = element.GetMethod("GetCurrentPropertyValue");
    }
    public static string Description(IntPtr handle, string name, bool focusable) {
        var root = fromHandle.Invoke(client, new object[] { handle });
        var match = condition.Invoke(client, new object[] { 30005, name }); // UIA_NamePropertyId
        if (focusable) {
            var control = condition.Invoke(client, new object[] { 30009, true }); // UIA_IsKeyboardFocusablePropertyId
            match = combine.Invoke(client, new object[] { match, control });
        }
        var node = find.Invoke(root, new object[] { descendants, match });
        return node == null ? "" : property.Invoke(node, new object[] { 30159 }) as string ?? "";
    }
}
'@
    }
    [SmokeAutomation]::Description($handle, $name, $Focusable.IsPresent)
}

function Wait-Until($description, [scriptblock]$sample, $seconds = 14) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($app.HasExited) { throw "RustTorrent exited while waiting for $description" }
        try {
            $v = & $sample
            if ($v) { return $v }
        } catch [Windows.Automation.ElementNotAvailableException] { }
        Start-Sleep -Milliseconds 120
    } while ($timer.Elapsed.TotalSeconds -lt $seconds)
    throw "Timeout waiting for $description"
}

function Controls {
    $current = [Windows.Automation.AutomationElement]::FromHandle($windowHandle)
    if ($current.Current.ProcessId -ne $app.Id) { throw 'Window owner changed' }
    $current.FindAll($descendants, $all)
}

function Label($node) {
    if ($node.Current.Name) { return $node.Current.Name }
    $value = $node.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
    if ($value -is [string]) { return $value }
}

function Named($name, [switch]$Actionable) {
    foreach ($node in (Controls)) {
        if ((Label $node) -cne $name) { continue }
        if ($Actionable -and $node.Current.ControlType -eq [Windows.Automation.ControlType]::Text) { continue }
        return $node
    }
}

function Invoke-Control($description, [scriptblock]$lookup, $seconds = 14, [Diagnostics.Stopwatch]$activationTimer) {
    # Lookup and activation are one retryable operation. The transport clock is
    # rebuilt when a frame or pause state changes, invalidating a retained UIA node.
    $null = Wait-Until $description {
        $button = & $lookup
        if (-not $button -or -not $button.Current.IsEnabled) { return $false }
        $pattern = $null
        if ($activationTimer) { $activationTimer.Restart() }
        if ($button.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
            $pattern.Invoke()
        } elseif ($button.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) {
            $pattern.Select()
        } elseif ($button.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
            $pattern.Toggle()
        } else {
            throw "The native control '$description' has no activation pattern"
        }
        return $true
    } $seconds
}

function Invoke-Button($name, $seconds = 14, [Diagnostics.Stopwatch]$activationTimer) {
    Invoke-Control $name { Named $name -Actionable } $seconds $activationTimer
}

function Open-FileView($current) {
    $null = Wait-Until "open the '$current' file filter" {
        $filter = Named $current
        if (-not $filter -or -not $filter.Current.IsEnabled) { return $false }
        $pattern = $null
        if ($filter.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$pattern)) {
            if ($pattern.Current.ExpandCollapseState -ne [Windows.Automation.ExpandCollapseState]::Expanded) {
                $pattern.Expand()
            }
        } elseif ($filter.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
            $pattern.Invoke()
        } else {
            throw "No open action on the file filter '$current'"
        }
        return $true
    }
}

function Set-FileView($current, $choice, $next) {
    Open-FileView $current
    Invoke-Button $choice
    $null = Wait-Until "active file filter '$next'" { Named $next }
}

function Enter-SearchText($name, [string]$text) {
    $field = Wait-Until "empty '$name' field" {
        $edit = Named $name
        if ($edit -and $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq '') { $edit }
    }
    $field.SetFocus()
    $null = Wait-Until "focus in '$name'" { (Named $name).Current.HasKeyboardFocus }
    $prefix = ''
    foreach ($letter in $text.ToCharArray()) {
        # These search characters have dedicated virtual keys. Their Unicode
        # code points would instead generate Print Screen and Delete.
        $key = switch ($letter) {
            '*' { 0x6a }
            '.' { 0xbe }
            default { [int][char]::ToUpperInvariant($letter) }
        }
        $scan = [SmokeWindow]::MapVirtualKey($key, 0)
        $down = 1 -bor ($scan -shl 16)
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0100, [IntPtr]$key, [IntPtr]$down)) { throw 'Key down failed' }
        $prefix += $letter
        try {
            $null = Wait-Until "search text '$prefix'" {
                $edit = Named $name
                $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq $prefix
            }
        } finally {
            if (-not [SmokeWindow]::PostMessage($windowHandle, 0x0101, [IntPtr]$key, [IntPtr]($down -bor 0xc0000000))) { throw 'Key up failed' }
        }
    }
}

function Play-LibraryFile($title, $name, [scriptblock]$report) {
    # A restored torrent can still be checking the generated files. Start this
    # local-file test only after all pieces have been verified by the client.
    if ($report) { & $report "Show completed transfers for $title" }
    Invoke-Button 'Completadas'
    if ($report) { & $report "Select completed transfer $title" }
    Invoke-Button $title 40
    if ($report) { & $report "Open the file list for $title" }
    Invoke-Button 'Archivos'
    if ($report) { & $report "Play local file $name" }
    Play-FileRow $name
}

function Play-FileRow($name, [Diagnostics.Stopwatch]$activationTimer, [string]$playLabel = 'Reproducir') {
    # Each file has a separate accessible play button in its own table row.
    Invoke-Control "play the local file '$name'" {
        $nodes = @(Controls)
        $row = $nodes | Where-Object { $_.Current.Name -ceq $name -and $_.Current.IsKeyboardFocusable } |
            Select-Object -First 1
        if (-not $row) { return }
        $bounds = $row.Current.BoundingRectangle
        $nodes | Where-Object {
            $button = $_.Current.BoundingRectangle
            $_.Current.Name -ceq $playLabel -and $_.Current.IsEnabled -and
                $button.Top -ge $bounds.Top -and $button.Bottom -le $bounds.Bottom
        } | Select-Object -First 1
    } 25 $activationTimer
}

function Get-WindowBitmap([switch]$IncludeCaption) {
    $rect = [SmokeWindow+Rect]::new()
    if ($IncludeCaption) {
        if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$rect)) { throw 'Window closed' }
        $flags = 2
    } else {
        if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$rect)) { throw 'Window closed' }
        $flags = 3
    }
    $image = [Drawing.Bitmap]::new($rect.Right - $rect.Left, $rect.Bottom - $rect.Top)
    try {
        $graphics = [Drawing.Graphics]::FromImage($image)
        try {
            $dc = $graphics.GetHdc()
            try {
                if (-not [SmokeWindow]::PrintWindow($windowHandle, $dc, $flags)) { throw 'Frame unavailable' }
            } finally { $graphics.ReleaseHdc($dc) }
        } finally { $graphics.Dispose() }
        return $image
    } catch { $image.Dispose(); throw }
}

# The most common lower edge of the strokes follows the baseline even for
# captions that include a comma, an accent or a descender.
function Get-TextBaseline([Drawing.Bitmap]$frame, [Drawing.Rectangle]$text, [Drawing.Color]$background) {
    $counts = [int[]]::new($text.Height)
    for ($x = $text.Left; $x -lt $text.Right; $x++) {
        for ($y = $text.Bottom - 1; $y -ge $text.Top; $y--) {
            $pixel = $frame.GetPixel($x, $y)
            $contrast = [Math]::Max([Math]::Abs($pixel.R - $background.R),
                [Math]::Max([Math]::Abs($pixel.G - $background.G), [Math]::Abs($pixel.B - $background.B)))
            if ($contrast -ge 48) { $counts[$y - $text.Top]++; break }
        }
    }
    $peak = 0
    for ($i = 1; $i -lt $counts.Count; $i++) {
        if ($counts[$i] -gt $counts[$peak]) { $peak = $i }
    }
    if ($counts[$peak] -lt 5) { throw "No readable text in $text" }
    return $text.Top + $peak
}
