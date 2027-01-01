param([long]$ParentWindow, [long]$ParentMenu, [long]$ChildWindow, [long]$ChildMenu,
      [string]$Directory, [string]$Language)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class PopupInk {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool GetMenuItemRect(IntPtr owner, IntPtr menu, int position, out Rect rect);
    [DllImport("user32.dll")] static extern int GetMenuItemCount(IntPtr menu);
    [DllImport("user32.dll")] static extern uint GetMenuState(IntPtr menu, int position, uint flags);
    public static bool LabelsPainted(Bitmap image, IntPtr window, IntPtr menu) {
        Rect bounds;
        int count = GetMenuItemCount(menu);
        if (!GetWindowRect(window, out bounds) || count < 1) return false;
        for (int position = 0; position < count; position++) {
            if ((GetMenuState(menu, position, 0x400) & 0x800) != 0) continue; // MF_SEPARATOR
            Rect row;
            if (!GetMenuItemRect(IntPtr.Zero, menu, position, out row)) return false;
            int height = row.Bottom - row.Top, hits = 0;
            int left = Math.Max(0, row.Left - bounds.Left + height + 4);
            int right = Math.Min(image.Width - 1, row.Right - bounds.Left - 4);
            // Keep the radio gutter, shadows and item borders out of the text band.
            for (int y = Math.Max(0, row.Top - bounds.Top + height / 4);
                 y < Math.Min(image.Height, row.Bottom - bounds.Top - height / 4) && hits < 8; y++) {
                Color bg = image.GetPixel(right, y);
                for (int x = left; x < right; x++) {
                    Color p = image.GetPixel(x, y);
                    if (Math.Abs(p.R-bg.R) + Math.Abs(p.G-bg.G) + Math.Abs(p.B-bg.B) > 100) hits++;
                }
            }
            if (hits < 8) return false;
        }
        return true;
    }
}
'@

# Print only the two popup HWNDs opened by the test on its isolated desktop.
foreach ($menu in @(@('tray-menu', $ParentWindow, $ParentMenu), @('tray-profiles', $ChildWindow, $ChildMenu))) {
    $windowHandle = [IntPtr]$menu[1]
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $image = Get-WindowBitmap -IncludeCaption
        try {
            if ([PopupInk]::LabelsPainted($image, $windowHandle, [IntPtr]$menu[2])) {
                $path = Join-Path $Directory ("$Language-" + $menu[0] + '.png')
                $image.Save($path, [Drawing.Imaging.ImageFormat]::Png)
                break
            }
        } finally { $image.Dispose() }
        if ($timer.Elapsed.TotalSeconds -ge 5) { throw ('Incomplete native popup: ' + $menu[0]) }
        [void][SmokeWindow]::PostMessage($windowHandle, 0x000f, [IntPtr]::Zero, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 120
    }
}
