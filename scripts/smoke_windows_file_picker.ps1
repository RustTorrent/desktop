# The common Open/Save dialog's native edit can omit the UIA Value setter.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class SmokePickerName {
    delegate bool EnumProc(IntPtr window, IntPtr param);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc callback, IntPtr param);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr window);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder name, int capacity);
    public static IntPtr Find(IntPtr dialog) {
        var found = IntPtr.Zero;
        EnumChildWindows(dialog, delegate(IntPtr window, IntPtr ignored) {
            var name = new StringBuilder(32);
            GetClassName(window, name, name.Capacity);
            if (name.ToString() != "Edit") return true;
            for (var item = window; item != IntPtr.Zero && item != dialog; item = GetParent(item)) {
                int id = GetDlgCtrlID(item);
                // Common dialog filename controls are cmb13 or edt1.
                if (id == 0x47c || (item == window && id == 0x480)) {
                    found = window;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr SendMessageTimeout(IntPtr window, uint msg, UIntPtr size, string text,
                                           uint flags, uint timeout, out UIntPtr result);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr SendMessageTimeout(IntPtr window, uint msg, UIntPtr size, StringBuilder text,
                                           uint flags, uint timeout, out UIntPtr result);
    public static bool Set(IntPtr field, string path) {
        UIntPtr result;
        var value = new StringBuilder(path.Length + 2);
        return SendMessageTimeout(field, 0x000c, UIntPtr.Zero, path, 2, 3000, out result) != IntPtr.Zero &&
            result != UIntPtr.Zero && SendMessageTimeout(field, 0x000d, (UIntPtr)(uint)value.Capacity, value, 2, 3000,
                out result) != IntPtr.Zero && value.ToString() == path;
    }
}
'@

function Set-SmokePickerName([IntPtr]$picker, [string]$path) {
    $field = Wait-Until 'the native filename edit in the test file picker' {
        $native = [SmokePickerName]::Find($picker)
        if ($native -ne [IntPtr]::Zero) { return $native }
        $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
        $property = [Windows.Automation.AutomationElement]::AutomationIdProperty
        $container = $dialog.FindFirst($descendants, [Windows.Automation.PropertyCondition]::new($property, 'FileNameControlHost'))
        if (-not $container) { return }
        $node = $container.FindFirst($descendants, [Windows.Automation.PropertyCondition]::new($property, '1001'))
        if ($node -and $node.Current.ClassName -ceq 'Edit' -and $node.Current.NativeWindowHandle -and
            $node.Current.ProcessId -eq $app.Id) { return [IntPtr]$node.Current.NativeWindowHandle }
    }
    if (-not [SmokePickerName]::Set($field, $path)) { throw 'The native filename field rejected the test path' }
}
