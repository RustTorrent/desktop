# Inspect only the manager and settings HWNDs launched by smoke_windows_tray.py.
param([int]$ProcessId, [long]$Manager, [long]$Editor, [string]$Stage)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$Work = (Get-Location).Path
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class LimitTarget {
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(long point);
}
'@
$labels = Get-Content -LiteralPath 'limits.json' -Raw -Encoding UTF8 | ConvertFrom-Json
$app = Get-Process -Id $ProcessId
$windowHandle = [SmokeWindow]::Find($app.Id)
if ($windowHandle.ToInt64() -ne $Manager) { throw 'Unexpected test manager' }
$range = [Windows.Automation.RangeValuePattern]::Pattern

function Get-RateField($name) {
    foreach ($node in (Controls)) {
        if ($node.Current.Name -ceq $name -and $node.Current.IsKeyboardFocusable -and
            $node.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsRangeValuePatternAvailableProperty)) {
            return $node
        }
    }
}

function Assert-Rates([int]$download, [int]$upload, [switch]$Focused) {
    $null = Wait-Until "$Stage rates $download/$upload" {
        $down = Get-RateField $labels.download
        $up = Get-RateField $labels.upload
        $down -and $up -and
            $down.GetCurrentPattern($range).Current.Value -eq $download -and
            $up.GetCurrentPattern($range).Current.Value -eq $upload
    } 8
    if ($Focused) {
        # A detached editor may report UIA focus while covered by the manager.
        $null = Wait-Until "$Stage field exposed to pointer input" {
            $rect = (Get-RateField $labels.download).Current.BoundingRectangle
            $x = [long]($rect.Left + $rect.Width / 2)
            $y = [long]($rect.Top + $rect.Height / 2)
            [LimitTarget]::WindowFromPoint(($y -shl 32) -bor ($x -band 0xffffffffL)) -eq $windowHandle
        } 5
        # The unshown desktop has no foreground shell. Activate only the
        # verified HWND after checking z-order, without focusing any field.
        Invoke-Modified 0 -Activate {
            $null = Wait-Until "$Stage download focused by the shortcut" {
                (Get-RateField $labels.download).Current.HasKeyboardFocus
            } 5
        }
    }
}

function Save-EditorFrame($name) {
    if (-not $labels.capture) { return }
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $labels.capture "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Wait-Editor {
    Wait-Until 'detached settings' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $labels.title)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
}

trap {
    if ($app -and -not $app.HasExited) {
        try { Save-EditorFrame "$Stage-failed" } catch { }
        try {
            foreach ($item in (Controls)) {
                $info = $item.Current
                if ($info.Name -in $labels.download, $labels.upload) {
                    $value = $item.GetCurrentPropertyValue([Windows.Automation.RangeValuePattern]::ValueProperty, $true)
                    [Console]::Error.WriteLine("$($info.Name) $($info.ControlType.ProgrammaticName) focus=$($info.HasKeyboardFocus) focusable=$($info.IsKeyboardFocusable) rate=$value")
                }
            }
        } catch { }
    }
    break
}

if ($Stage -eq 'reuse') {
    $windowHandle = Wait-Editor
    if ($windowHandle.ToInt64() -ne $Editor) { throw 'The tray replaced an existing editor' }
    Assert-Rates $labels.draftDownload $labels.uploadRate -Focused
    if (-not (Named $labels.save).Current.IsEnabled) { throw 'The draft is no longer editable' }
    Save-EditorFrame 'reuse'
} else {
    Assert-Rates $labels.downloadRate $labels.uploadRate -Focused
    $null = Wait-Until 'active profile selector' { Named $labels.profile -Actionable }
    Save-EditorFrame $Stage
    if ($Stage -eq 'draft') {
        (Get-RateField $labels.download).GetCurrentPattern($range).SetValue($labels.draftDownload)
        Assert-Rates $labels.draftDownload $labels.uploadRate
        Invoke-Button $labels.detach
        $windowHandle = Wait-Editor
        Assert-Rates $labels.draftDownload $labels.uploadRate
        # The second shortcut must actively move focus back to Download.
        (Get-RateField $labels.upload).SetFocus()
        $null = Wait-Until 'focus on upload before hiding the editor' {
            (Get-RateField $labels.upload).Current.HasKeyboardFocus
        }
        Save-EditorFrame 'detached'
        exit 0
    }
}

Invoke-Button $labels.cancel
if ($Stage -eq 'reuse') {
    $null = Wait-Until 'discarded editor closed' {
        [SmokeWindow]::FindTitle($app.Id, $labels.title) -eq [IntPtr]::Zero
    }
    $windowHandle = [IntPtr]$Manager
}
$null = Wait-Until 'manager without a second settings editor' {
    -not (Get-RateField $labels.download) -and (Named $labels.settings -Actionable).Current.IsEnabled
}
