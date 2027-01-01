# Runs on the isolated desktop created by smoke_windows_schedule.py.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$Reopen)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$profileDir = Join-Path $Work 'profile'
$scheduled = 'Programar el perfil alternativo'
$startName = 'Hora de inicio'
$endName = 'Hora de fin'

function Phase([string]$name) { [IO.File]::WriteAllText((Join-Path $Work 'phase'), $name) }

function Wait-Forecast([string]$profile, [DateTime]$at) {
    $day = if ($at.Date -eq [DateTime]::Today) { 'hoy' }
        elseif ($at.Date -eq [DateTime]::Today.AddDays(1)) { 'mañana' }
        else { 'el ' + $at.ToString('dd/MM/yyyy', [Globalization.CultureInfo]::InvariantCulture) }
    $caption = "Cambiará a $profile $day a las " + $at.ToString('HH:mm')
    $null = Wait-Until "the library reports '$caption'" { Named $caption }
}

function Time-Field([string]$name) {
    (Controls) | Where-Object { $_.Current.Name -ceq $name -and
        $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit } | Select-Object -First 1
}

function Edit-Value([string]$name) {
    $field = Time-Field $name
    if ($field) { $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Field-Key([int]$key, [string]$name, [string]$expected) {
    $bits = ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16) -bor 1
    [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)
    try {
        if ($key -eq 0x87) {
            # Supply a colon independently of the private desktop's keyboard layout.
            [void][SmokeWindow]::PostMessage($windowHandle, 0x102, [IntPtr]58, [IntPtr]$bits)
        }
        $null = Wait-Until "$name reads '$expected'" { (Edit-Value $name) -ceq $expected } 6
    } catch { throw "$name expected '$expected', found '$(Edit-Value $name)'. $_" }
    finally {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000))
    }
}

function Change-Time([string]$name, [string]$value) {
    $field = Wait-Until "editable $name" { Time-Field $name }
    $field.SetFocus()
    $null = Wait-Until "focus in $name" { (Time-Field $name).Current.HasKeyboardFocus }
    Invoke-Modified 17 {
        [SelectionModifier]::ModifierEvent($windowHandle, 65, $true)
        [SelectionModifier]::ModifierEvent($windowHandle, 65, $false)
        Start-Sleep -Milliseconds 120
    }
    Field-Key 8 $name ''
    $prefix = ''
    foreach ($char in $value.ToCharArray()) {
        $prefix += $char
        if ($char -eq ':') { Field-Key 0x87 $name $prefix }
        else { Field-Key ([int]$char) $name $prefix }
    }
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    if ($Reopen) { $start.Arguments = '--startup-tray' }
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'native library window' {
        $handle = [SmokeWindow]::FindTitle($app.Id, 'RustTorrent', $false)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    if (-not $Reopen) {
        Phase 'configure weekly hours in the detached settings window'
        Invoke-Button 'Perfil normal'
        Invoke-Button 'Configurar horario…'
        Invoke-Button 'Separar diálogo en una ventana'
        $windowHandle = Wait-Until 'detached settings' {
            $handle = [SmokeWindow]::FindTitle($app.Id, 'Ajustes · RustTorrent')
            if ($handle -ne [IntPtr]::Zero) { $handle }
        }
        [void][SmokeWindow]::MoveWindow($windowHandle, 30, 30, 800, 636, $true)
        Invoke-Button $scheduled
        $null = Wait-Until 'default weekday schedule visible' {
            (Edit-Value $startName) -ceq '09:00' -and (Edit-Value $endName) -ceq '18:00'
        }
        if ($Capture) {
            Start-Sleep -Milliseconds 250
            $image = Get-WindowBitmap
            try { $image.Save((Join-Path $Work 'schedule.png'), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $image.Dispose() }
        }
        Invoke-Button 'Sábado'
        Invoke-Button 'Domingo'
        $clock = [DateTime]::Now
        $names = @('Lunes','Martes','Miércoles','Jueves','Viernes','Sábado','Domingo')
        $excluded = (([int]$clock.DayOfWeek + 6) % 7 + 2) % 7
        Invoke-Button $names[$excluded]
        $from = $clock.AddMinutes(-10)
        $until = $clock.AddSeconds(75)
        $until = $until.Date.AddHours($until.Hour).AddMinutes($until.Minute + 1)
        Change-Time $startName ($from.ToString('HH:mm'))
        Change-Time $endName ($from.ToString('HH:mm'))
        $null = Wait-Until 'equal start and end are not saved' { -not (Named 'Guardar').Current.IsEnabled }
        Change-Time $endName ($until.ToString('HH:mm'))
        $null = Wait-Until 'settings can be saved' { (Named 'Guardar').Current.IsEnabled }
        @{days=(127 -bxor (1 -shl $excluded)); startMinute=$from.Hour*60+$from.Minute;
          endMinute=$until.Hour*60+$until.Minute; boundary=([DateTimeOffset]$until).ToUnixTimeSeconds()} |
            ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'expected.json') -Encoding UTF8
        Invoke-Button 'Guardar'
        $windowHandle = $manager
        Invoke-Button 'Horario · Alternativo'
        Wait-Forecast 'Normal' $until
        [TrackerText]::Press($windowHandle, 27)
        $null = Wait-Until 'closed speed menu' { -not (Named 'Configurar horario…') }
    } else {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class ScheduleWindow {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int command);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
}
'@
        # A CI desktop without Explorer has no notification area. The application
        # shows its fallback window there so users can still reach their client.
        Start-Sleep -Milliseconds 1800
        $minimized = [SmokeWindow]::IsWindowVisible($manager)
        if ($minimized) {
            if ([ScheduleWindow]::FindWindow('Shell_TrayWnd', $null) -ne [IntPtr]::Zero) {
                throw 'Tray startup showed a window on a desktop with a notification area'
            }
            [void][ScheduleWindow]::ShowWindow($manager, 6)
            Phase 'measure the download across the clock boundary with the shell-less library minimized'
        } else {
            Phase 'measure the download across the clock boundary while the library stays in the tray'
        }
        $null = Wait-Until 'verified rate transition while the library remains hidden' {
            if ($minimized) {
                if (-not [ScheduleWindow]::IsIconic($manager)) { throw 'The library did not remain minimized' }
            } elseif ([SmokeWindow]::IsWindowVisible($manager)) { throw 'The tray window did not stay hidden' }
            Test-Path -LiteralPath (Join-Path $Work 'download-verified')
        } 170
        Phase 'restore the hidden window and override then resume the saved schedule'
        if ($minimized) {
            [void][ScheduleWindow]::ShowWindow($manager, 9)
        } else {
            $start.Arguments = ''
            $restore = [Diagnostics.Process]::Start($start)
            if (-not $restore.WaitForExit(12000) -or $restore.ExitCode -ne 0) { throw 'Manual launch did not restore the primary process' }
        }
        $null = Wait-Until 'restored library' { [SmokeWindow]::IsWindowVisible($manager) }
        Invoke-Button 'Horario · Normal'
        $weekly = (Get-Content -LiteralPath (Join-Path $profileDir 'session/bandwidth.json') -Raw -Encoding UTF8 | ConvertFrom-Json).schedule
        $now = [DateTime]::Now
        $next = $now.Date.AddMinutes($weekly.startMinute)
        if ($next -le $now) { $next = $next.AddDays(1) }
        if ($weekly.days -le 0 -or $weekly.days -gt 127) { throw 'Missing weekdays in the saved schedule' }
        while (-not ($weekly.days -band (1 -shl (([int]$next.DayOfWeek + 6) % 7)))) { $next = $next.AddDays(1) }
        Wait-Forecast 'Alternativo' $next
        Invoke-Button 'Alternativo'
        $null = Wait-Until 'manual alternative profile' { Named 'Perfil alternativo' }
        $manual = Get-Content -LiteralPath (Join-Path $profileDir 'session/bandwidth.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        if (-not $manual.alternative -or $manual.schedule.enabled) { throw 'Manual profile did not suspend the schedule' }
        Invoke-Button 'Perfil alternativo'
        Invoke-Button 'Seguir horario'
        $null = Wait-Until 'scheduled normal profile restored' { Named 'Horario · Normal' }
    }
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'RustTorrent did not exit normally' }
    $result = 0
} catch {
    $message = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $message += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $message | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
