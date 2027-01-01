param([string]$Application, [string]$Work, [ValidateSet('collection', 'single', 'layout', 'layout-close')][string]$Case, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$labels = Get-Content -Raw -LiteralPath (Join-Path $Work 'labels.json') -Encoding utf8 | ConvertFrom-Json
$app = $null
$windowHandle = [IntPtr]::Zero

function Open-Transfer([string]$title) {
    Invoke-Control "select completed transfer '$title'" { Transfer-Row $title } 35
    # The private desktop has no physical foreground window. Dispatch Enter
    # only while the target library row holds focus. Stop once the UI changes.
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    (Transfer-Row $title).SetFocus()
    $null = Wait-Until "open '$title' from its focused library row" {
        if ((Named $labels.search) -or (Named $labels.back)) { return $true }
        $row = Transfer-Row $title
        if (-not $row -or -not $row.Current.IsEnabled) { return $false }
        if (-not $row.Current.HasKeyboardFocus) {
            [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
            [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
            $row.SetFocus()
            return $false
        }
        [SelectionModifier]::ModifierEvent($windowHandle, 13, $true)
        Start-Sleep -Milliseconds 65
        [SelectionModifier]::ModifierEvent($windowHandle, 13, $false)
        Start-Sleep -Milliseconds 250
        return $false
    } 30
}

function Confirm-Frame([string]$file, [int[]]$colour, [string]$captureName) {
    $null = Wait-Until "decoded frame from '$file'" {
        $frame = Get-WindowBitmap
        try {
            $pixel = $frame.GetPixel([int]($frame.Width * .45), [int]($frame.Height * .45))
            if ([Math]::Abs($pixel.R - $colour[0]) -ge 30 -or [Math]::Abs($pixel.G - $colour[1]) -ge 30 -or
                [Math]::Abs($pixel.B - $colour[2]) -ge 30) { return $false }
            if ($Capture) { $frame.Save((Join-Path $Work "$captureName.png"), [Drawing.Imaging.ImageFormat]::Png) }
            return $true
        } finally { $frame.Dispose() }
    } 35
}

function Open-Episode {
    Open-Transfer 'Estudio de cine'
    $episode = $labels.play -f 'Temporada 2/Episodio.avi'
    $null = Wait-Until 'media choices include both folders, a trailer and the main film' {
        (Named ($labels.play -f 'Temporada 1/Episodio.avi') -Actionable) -and
        (Named ($labels.play -f 'Extras/Tráiler.avi') -Actionable) -and
        (Named ($labels.play -f 'Película.avi') -Actionable) -and (Named $episode -Actionable)
    }
    if (Named ($labels.play -f 'Notas.txt')) { throw 'A text file appeared in the media chooser' }
    if ($Capture) {
        $frame = Get-WindowBitmap -IncludeCaption
        try { $frame.Save((Join-Path $Work 'picker.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $frame.Dispose() }
    }
    $null = Wait-Until "invoke '$episode' through UI Automation" {
        $button = Named $episode -Actionable
        if (-not $button -or -not $button.Current.IsEnabled) { return $false }
        $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
        return $true
    }
    Confirm-Frame 'Temporada 2/Episodio.avi' @(45, 60, 205) 'season-two-frame'
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'library' {
        $w = [SmokeWindow]::Find($app.Id)
        if ($w -ne [IntPtr]::Zero) { $w }
    } 35
    [void][SmokeWindow]::MoveWindow($windowHandle, 16, 16, 960, 660, $true)
    Invoke-Button $labels.completed
    if ($Case -in 'layout', 'layout-close') {
        . (Join-Path $PSScriptRoot 'smoke_windows_media_choice_layout.ps1')
        if ($Case -eq 'layout-close') { Test-PickerClose } else { Test-PickerLayout }
    } elseif ($Case -eq 'single') {
        Open-Transfer 'Sesión de tarde'
        Confirm-Frame 'Corto.avi' @(205, 45, 155) 'single-video-frame'
    } else {
        Open-Episode
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
            $frame = Get-WindowBitmap
            try { $frame.Save((Join-Path $Work 'failure.png'), [Drawing.Imaging.ImageFormat]::Png) } finally { $frame.Dispose() }
        } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $null = $app.WaitForExit(10000) }
}
exit $result
