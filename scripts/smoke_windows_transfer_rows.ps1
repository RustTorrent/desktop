function Test-PaintedPickerCheckbox([Drawing.Bitmap]$image, [int]$x, [int]$y, [double]$scale) {
    $ink = 0
    for ($dy = -3; $dy -le 3; $dy++) {
        for ($dx = -3; $dx -le 3; $dx++) {
            $pixel = $image.GetPixel($x + [int]($dx * $scale), $y + [int]($dy * $scale))
            if ([int]$pixel.R - [int]$pixel.G -gt 55) { $ink++ }
        }
    }
    return $ink -ge 14
}

function Open-RowContextMenuAtRight([string]$label) {
    $bounds = (Named $label).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if ($bounds.IsEmpty -or -not [SmokeWindow]::ClientToScreen($windowHandle,[ref]$origin)) { throw 'Missing row bounds' }
    $x = [int]($bounds.Right - 7 - $origin.X)
    $y = [int](($bounds.Top + $bounds.Bottom) / 2 - $origin.Y)
    $point = [IntPtr](($y -shl 16) -bor $x)
    # Match the Shift+F10 path. Keep this synthetic activation from repainting
    # the non-client frame over a client capture on the private desktop.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr](-1))
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 0x200, [IntPtr]::Zero, [IntPtr]($point.ToInt64() + 1))
    foreach ($msg in 0x200, 0x204, 0x205) {
        $buttons = if ($msg -eq 0x204) { 2 } else { 0 }
        if (-not [SmokeWindow]::PostMessage($windowHandle,$msg,[IntPtr]$buttons,$point)) { throw 'Right mouse event failed' }
    }
}

# UI Automation activates a row without changing the modifier state.
# Share only the private window's input queue so GetKeyState sees the held modifier.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
public sealed class SelectionModifier : IDisposable {
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out int process);
    [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint thread);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool GetUserObjectInformation(
        IntPtr desktop, int index, StringBuilder value, int size, out int needed);
    [DllImport("user32.dll", SetLastError=true)] static extern bool AttachThreadInput(uint from, uint to, bool attach);
    [DllImport("user32.dll", SetLastError=true)] static extern bool GetKeyboardState([Out] byte[] state);
    [DllImport("user32.dll", SetLastError=true)] static extern bool SetKeyboardState(byte[] state);
    [DllImport("user32.dll")] static extern IntPtr GetActiveWindow();
    [DllImport("user32.dll")] static extern IntPtr GetFocus();
    [DllImport("user32.dll")] static extern IntPtr SetActiveWindow(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr SetFocus(IntPtr window);
    [DllImport("user32.dll")] static extern short GetKeyState(int key);
    [DllImport("user32.dll", SetLastError=true)] static extern IntPtr SendMessageTimeout(
        IntPtr window, uint message, IntPtr key, IntPtr bits, uint flags, uint timeout, out UIntPtr result);
    [DllImport("user32.dll")] public static extern uint MapVirtualKey(uint key, uint mode);
    public static void ModifierEvent(IntPtr window, int key, bool down) {
        uint bits = (MapVirtualKey((uint)key, 0) << 16) | 1;
        if (!down) bits |= 0xc0000000;
        UIntPtr result;
        if (SendMessageTimeout(window, down ? 0x100u : 0x101u, (IntPtr)key,
                               (IntPtr)(long)bits, 2, 3000, out result) == IntPtr.Zero)
            throw new Win32Exception();
    }
    readonly uint from, to;
    readonly IntPtr target;
    readonly byte[] previous = new byte[256];
    public SelectionModifier(IntPtr window, int expectedProcess, int key, bool withShift) {
        from = GetCurrentThreadId();
        target = window;
        int owner, needed;
        to = GetWindowThreadProcessId(window, out owner);
        var desktop = new StringBuilder(128);
        if (owner != expectedProcess || (key != 0 && key != 16 && key != 17 && key != 18) ||
            !GetUserObjectInformation(GetThreadDesktop(from), 2, desktop, desktop.Capacity * 2, out needed) ||
            !desktop.ToString().StartsWith("RustTorrentQA", StringComparison.Ordinal))
            throw new InvalidOperationException("Expected a test window on the isolated desktop.");
        if (!AttachThreadInput(from, to, true)) throw new Win32Exception();
        try {
            if (!GetKeyboardState(previous)) throw new Win32Exception();
            byte[] state = (byte[])previous.Clone();
            if (key != 0) state[key] = state[key == 16 ? 0xA0 : key == 17 ? 0xA2 : 0xA4] = 0x80;
            if (withShift) state[16] = state[0xA0] = 0x80;
            if (!SetKeyboardState(state)) throw new Win32Exception();
        } catch { AttachThreadInput(from, to, false); throw; }
    }
    public string Activate() {
        IntPtr active = GetActiveWindow(), focus = GetFocus();
        if (active != target) SetActiveWindow(target);
        if (GetFocus() != target) SetFocus(target);
        string state = String.Format("HWND {0}, active {1}->{2}, focus {3}->{4}",
            target, active, GetActiveWindow(), focus, GetFocus());
        if (GetActiveWindow() != target || GetFocus() != target) throw new InvalidOperationException(state);
        return state;
    }
    public static bool Down(int key) { return (GetKeyState(key) & 0x8000) != 0; }
    // Keep the private input queue attached between a navigation key and Ctrl+A.
    // Detaching it can deactivate the test window and erase its keyboard focus.
    bool holdingControl;
    public void HoldControl() {
        if (GetCurrentThreadId() != from || GetActiveWindow() != target || GetFocus() != target)
            throw new InvalidOperationException("The library must still have keyboard focus.");
        var pressed = new byte[256];
        if (!GetKeyboardState(pressed)) throw new Win32Exception();
        pressed[0x11] = pressed[0xA2] = 0x80;
        if (!SetKeyboardState(pressed)) throw new Win32Exception();
        holdingControl = true;
        ModifierEvent(target, 0x11, true);
        if (!Down(0x11)) throw new InvalidOperationException("Ctrl lost before the selection shortcut.");
    }
    public void Dispose() {
        try {
            if (!SetKeyboardState(previous)) throw new Win32Exception();
            if (holdingControl) ModifierEvent(target, 0x11, false);
        }
        finally { if (!AttachThreadInput(from, to, false)) throw new Win32Exception(); }
    }
}
'@

function Transfer-Row([string]$name) {
    # A selected single-file torrent can have the same name in the inspector,
    # in the file table and in the library. Only the library row has a toggle.
    foreach ($element in (Controls)) {
        if ($element.Current.Name -ceq $name -and
            $element.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsTogglePatternAvailableProperty)) {
            return $element
        }
    }
}

function Invoke-Modified([int]$key, [scriptblock]$action, [switch]$WithShift, [switch]$Activate) {
    $modifier = [SelectionModifier]::new($windowHandle, $app.Id, $key, $WithShift.IsPresent)
    try {
        if ($Activate) {
            $modifier.Activate() | Add-Content -LiteralPath (Join-Path $Work 'input-focus.txt') -Encoding UTF8
        }
        if ($key) { [SelectionModifier]::ModifierEvent($windowHandle, $key, $true) }
        if ($Activate -and $key -and -not [SelectionModifier]::Down($key)) { throw "Modifier $key not held on the private input queue" }
        if ($WithShift) { [SelectionModifier]::ModifierEvent($windowHandle, 16, $true) }
        & $action
    } finally {
        $modifier.Dispose()
        if ($WithShift) { [SelectionModifier]::ModifierEvent($windowHandle, 16, $false) }
        if ($key) { [SelectionModifier]::ModifierEvent($windowHandle, $key, $false) }
    }
}
