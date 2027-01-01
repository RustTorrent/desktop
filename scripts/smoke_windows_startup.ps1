param([Parameter(Mandatory)][string]$Executable)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')

$Executable = (Resolve-Path -LiteralPath $Executable).Path
$profileDir = Join-Path ([IO.Path]::GetTempPath()) ('rusttorrent-logon-' + [Guid]::NewGuid().ToString('N'))
$previousProfile = $env:RUSTTORRENT_DATA_DIR
$app = $null
try {
    [void](New-Item -ItemType Directory -Path $profileDir)
    $env:RUSTTORRENT_DATA_DIR = $profileDir
    $app = Start-Process -FilePath $Executable -ArgumentList '--startup-tray' -PassThru
    $hwnd = Wait-Until 'startup window' {
        $window = [SmokeWindow]::FindTitle($app.Id, 'RustTorrent', $false)
        if ($window -ne [IntPtr]::Zero) { $window }
    }
    # Sample through the first render and library initialization. A forced show on
    # eframe's first frame used to bring the window to the foreground at logon.
    for ($i = 0; $i -lt 40; $i++) {
        if ($app.HasExited -or [SmokeWindow]::IsWindowVisible($hwnd)) { throw 'Tray startup did not stay hidden.' }
        Start-Sleep -Milliseconds 100
    }
    $second = Start-Process -FilePath $Executable -ArgumentList '--startup-tray' -PassThru
    if (-not $second.WaitForExit(8000) -or $second.ExitCode -ne 0 -or [SmokeWindow]::IsWindowVisible($hwnd)) {
        throw 'A duplicate login launch disturbed the existing instance.'
    }
    $manual = Start-Process -FilePath $Executable -PassThru
    if (-not $manual.WaitForExit(12000) -or $manual.ExitCode -ne 0) { throw 'Manual launch did not hand off.' }
    [void](Wait-Until 'visible primary window' { [SmokeWindow]::IsWindowVisible($hwnd) })
    # Exercise the notification icon callback and its real TrackPopupMenu. The
    # last menu item is Exit in every application language.
    $callback = [SmokeWindow]::RegisterWindowMessage('RustTorrent.TrayCallback')
    if (-not [SmokeWindow]::PostMessage($hwnd, $callback, [IntPtr](-1), [IntPtr](0x1007b))) { throw 'Unable to open tray menu.' }
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class StartupMenu {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int left, top, right, bottom; }
    [StructLayout(LayoutKind.Sequential)] struct Point { public int x, y; }
    private delegate bool WindowProc(IntPtr window, IntPtr unused);
    [DllImport("user32.dll")] private static extern bool EnumThreadWindows(uint id, WindowProc callback, IntPtr unused);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetClassName(IntPtr window, System.Text.StringBuilder name, int capacity);
    [DllImport("user32.dll")] private static extern IntPtr SendMessage(IntPtr window, uint msg, IntPtr wparam, IntPtr lparam);
    [DllImport("user32.dll")] private static extern int GetMenuItemCount(IntPtr menu);
    [DllImport("user32.dll")] private static extern uint GetMenuItemID(IntPtr menu, int index);
    [DllImport("user32.dll")] private static extern bool GetMenuItemRect(IntPtr owner, IntPtr menu, uint index, out Rect rect);
    [DllImport("user32.dll")] private static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] private static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] private static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] private static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
    public static IntPtr Find(uint thread) {
        IntPtr result = IntPtr.Zero;
        EnumThreadWindows(thread, delegate(IntPtr window, IntPtr unused) {
            var name = new System.Text.StringBuilder(64);
            GetClassName(window, name, name.Capacity);
            if (name.ToString() != "#32768" || !IsWindowVisible(window)) return true;
            result = window;
            return false;
        }, IntPtr.Zero);
        return result;
    }
    public static bool ClickExit(IntPtr popup) {
        IntPtr menu = SendMessage(popup, 0x01e1, IntPtr.Zero, IntPtr.Zero); // MN_GETHMENU
        Rect item;
        // The engine adds the profile menu and its status after startup.
        int last = GetMenuItemCount(menu) - 1;
        if (last < 1 || GetMenuItemID(menu, last) != 2 ||
            !GetMenuItemRect(IntPtr.Zero, menu, (uint)last, out item)) return false;
        Point point = new Point { x = (item.left + item.right) / 2, y = item.bottom - 2 };
        Point before;
        if (WindowFromPoint(point) != popup || !GetCursorPos(out before) || !SetCursorPos(point.x, point.y)) return false;
        try {
            if (WindowFromPoint(point) != popup) return false;
            mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
            mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
            System.Threading.Thread.Sleep(120);
            return true;
        } finally {
            Point current;
            if (GetCursorPos(out current) && current.x == point.x && current.y == point.y) SetCursorPos(before.x, before.y);
        }
    }
}
'@
    $owner = 0
    $thread = [SmokeWindow]::GetWindowThreadProcessId($hwnd, [ref]$owner)
    [void](Wait-Until 'tray Exit command' {
        $popup = [StartupMenu]::Find($thread)
        $popup -ne [IntPtr]::Zero -and [StartupMenu]::ClickExit($popup)
    })
    if (-not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'Exit from the tray did not stop the application.' }
    Write-Output 'Tray startup, duplicate login, manual handoff and Exit passed.'
} finally {
    foreach ($child in @($manual, $second, $app)) {
        if ($child -and -not $child.HasExited) { $child.Kill(); $child.WaitForExit() }
    }
    $env:RUSTTORRENT_DATA_DIR = $previousProfile
    if ($app -and $app.HasExited -and [IO.Path]::GetDirectoryName($profileDir) -eq [IO.Path]::GetTempPath().TrimEnd('\')) {
        Remove-Item -LiteralPath $profileDir -Recurse -Force
    }
}
