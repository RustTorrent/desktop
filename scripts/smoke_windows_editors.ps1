# Exercise two native editors on the private desktop created by smoke_windows_desktop.py.
param([string]$Application, [string]$Work, [switch]$LiveUpdates, [switch]$KeyboardSearch, [switch]$CaptureWindows)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero

function Child-Window($title) {
    Wait-Until $title {
        $hwnd = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
    }
}

function Search-Value {
    $edit = Named 'Buscar un ajuste'
    if ($edit) { return $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Draft-Present {
    $save = Named 'Guardar'
    if (-not $save -or -not $save.Current.IsEnabled) { return $false }
    if ($KeyboardSearch) { return (Search-Value) -ceq 'salto' }
    $automatic = Named 'Buscar actualizaciones al iniciar y cada día'
    return $automatic -and $automatic.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq [Windows.Automation.ToggleState]::On
}

function Check-Footer($caption) {
    $null = Wait-Until "visible footer for $caption" {
        $button = Named $caption
        if (-not $button) { return $false }
        $client = [SmokeWindow+Rect]::new()
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -or
            -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { return $false }
        $bounds = $button.Current.BoundingRectangle
        $space = $origin.Y + $client.Bottom - $bounds.Bottom
        return $bounds.Width -gt 30 -and $space -ge 0 -and $space -le 42
    }
}

$result = 1
try {
    $profileDir = New-Item -ItemType Directory -Path (Join-Path $Work 'profile') -Force
    [IO.File]::WriteAllText((Join-Path $profileDir 'language.json'), '"es"')
    [IO.File]::WriteAllText((Join-Path $profileDir 'native-updates.json'), '{"check":false,"install":false}')
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir.FullName
    $app = [Diagnostics.Process]::Start($start)
    $manager = Child-Window 'RustTorrent'
    $windowHandle = $manager
    Invoke-Button 'Ajustes'
    Invoke-Button 'Separar diálogo en una ventana'
    $settings = Child-Window 'Ajustes · RustTorrent'
    $windowHandle = $settings
    $navigation = Wait-Until 'settings navigation' {
        if (Named 'Actualizaciones') { return 'rail' }
        if (Named 'Sección de ajustes') { return 'compact' }
    }
    if ($navigation -eq 'compact') { Invoke-Button 'Sección de ajustes' }
    Invoke-Button 'Windows'
    $null = Wait-Until 'Windows startup and file association controls' {
        $startup = Named 'Aplicaciones de inicio'
        $defaults = Named 'Aplicaciones predeterminadas'
        $startup -and $startup.Current.IsEnabled -and $defaults -and $defaults.Current.IsEnabled
    }
    if ($CaptureWindows) {
        Check-Footer 'Guardar'
        $picture = Get-WindowBitmap -IncludeCaption
        try { $picture.Save((Join-Path $Work 'windows-settings.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $picture.Dispose() }
    }
    $previewLabel = 'Incluir el nombre de la transferencia en los avisos'
    $toggle = [Windows.Automation.TogglePattern]::Pattern
    $preview = Wait-Until 'transfer names hidden by default' {
        $field = Named $previewLabel
        if ($field -and $field.Current.IsEnabled -and
            $field.GetCurrentPattern($toggle).Current.ToggleState -eq [Windows.Automation.ToggleState]::Off) { $field }
    }
    $preview.GetCurrentPattern($toggle).Toggle()
    $null = Wait-Until 'names enabled in the unsaved draft' {
        (Named $previewLabel).GetCurrentPattern($toggle).Current.ToggleState -eq [Windows.Automation.ToggleState]::On
    }
    (Named 'Mostrar avisos en Windows').GetCurrentPattern($toggle).Toggle()
    $null = Wait-Until 'muting system alerts disables the preview control' {
        $field = Named $previewLabel
        $field -and -not $field.Current.IsEnabled
    }
    (Named 'Mostrar avisos en Windows').GetCurrentPattern($toggle).Toggle()
    $null = Wait-Until 'enabling system alerts restores the selected preview' {
        $field = Named $previewLabel
        $field -and $field.Current.IsEnabled -and
            $field.GetCurrentPattern($toggle).Current.ToggleState -eq [Windows.Automation.ToggleState]::On
    }
    if ($navigation -eq 'compact') { Invoke-Button 'Sección de ajustes' }
    Invoke-Button 'Actualizaciones'
    $null = Wait-Until 'manual version check with automatic queries disabled' {
        $check = Named 'Buscar actualización'
        $automatic = Named 'Buscar actualizaciones al iniciar y cada día'
        return $check -and $check.Current.IsEnabled -and $automatic -and
            $automatic.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq [Windows.Automation.ToggleState]::Off
    }
    if ((Named 'Consultando versiones…') -or (Named 'Ver versión en GitHub')) {
        throw 'Unexpected public version query or release link before a check'
    }
    if ($LiveUpdates) {
        $edition = Get-Content -LiteralPath (Join-Path $Work 'expected.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        Invoke-Button 'Buscar actualización'
        $null = Wait-Until 'published release and notes in the native window' {
            $labels = (Controls) | ForEach-Object { Label $_ }
            $version = $labels | Where-Object { $_ -like "Notas de la versión $($edition.version) *" }
            return $version -and ($edition.notes[0] -in $labels)
        } 25
        $labels = (Controls) | ForEach-Object { Label $_ }
        $installed = $labels | Where-Object { $_ -match '^RustTorrent (\d+\.\d+\.\d+\S*)$' } | Select-Object -First 1
        if (-not $installed) { throw 'Installed version missing from Settings' }
        $comparison = switch ($labels) {
            'Tienes la versión más reciente.' { 'equal' }
            'Tu instalación es posterior a la versión publicada.' { 'older' }
            "Versión $($edition.version) disponible" { 'newer' }
        }
        [ordered]@{installed=($installed -split ' ', 2)[1]; comparison=$comparison; releaseLink=[bool](Named 'Ver versión en GitHub')} |
            ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Work 'live-status.json') -Encoding UTF8
    }
    $automatic = Wait-Until 'editable automatic check preference' { Named 'Buscar actualizaciones al iniciar y cada día' }
    $automatic.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
    $null = Wait-Until 'unsaved change in the detached settings window' {
        $toggle = Named 'Buscar actualizaciones al iniciar y cada día'
        $save = Named 'Guardar'
        return $toggle -and $toggle.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq [Windows.Automation.ToggleState]::On -and
            $save -and $save.Current.IsEnabled
    }
    if ($KeyboardSearch) {
        $search = Wait-Until 'settings search' { Named 'Buscar un ajuste' }
        $search.SetFocus()
        foreach ($letter in 'SALTO'.ToCharArray()) {
            $key = [int]$letter
            $scan = [SmokeWindow]::MapVirtualKey($key, 0)
            $press = 1 -bor ($scan -shl 16)
            $release = $press -bor 0xc0000000
            if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$press)) { throw 'Key down failed' }
            Start-Sleep -Milliseconds 75
            if (-not [SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]$release)) { throw 'Key up failed' }
            Start-Sleep -Milliseconds 100
        }
        $null = Wait-Until 'setting query stored in child' { (Search-Value) -ceq 'salto' }
    }
    Check-Footer 'Guardar'

    $windowHandle = $manager
    Invoke-Button 'Magnet'
    Invoke-Button 'Separar diálogo en una ventana'
    $magnet = Child-Window 'Añadir magnet · RustTorrent'
    if ($settings -eq $magnet) { throw 'Both editors used the same HWND' }
    $windowHandle = $magnet
    Check-Footer 'Cancelar'

    $windowHandle = $manager
    Invoke-Button 'Ajustes'
    $windowHandle = $settings
    $null = Wait-Until 'existing settings draft still present' { Draft-Present }
    if (-not [SmokeWindow]::MoveWindow($settings, 24, 28, 618, 420, $true)) { throw 'Resize failed' }
    Check-Footer 'Guardar'
    $windowHandle = $magnet
    Invoke-Button 'Acoplar diálogo a la biblioteca'
    $windowHandle = $manager
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'manager active after redock' {
        $open = Named 'Abrir torrent'
        return $open -and $open.Current.IsEnabled
    }
    $windowHandle = $settings
    $null = Wait-Until 'draft survived closing the other editor' { Draft-Present }
    [void][SmokeWindow]::PostMessage($settings, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    $null = Wait-Until 'only settings closed' { [SmokeWindow]::FindTitle($app.Id, 'Ajustes · RustTorrent') -eq [IntPtr]::Zero }
    $windowHandle = $manager
    [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(8000)) { throw 'The tested process did not close' }
    $saved = Get-Content -LiteralPath (Join-Path $profileDir 'native-updates.json') -Raw | ConvertFrom-Json
    if ($saved.check -ne $false) { throw 'Closing settings unexpectedly saved the draft' }
    $viewFile = Join-Path $profileDir 'library-view.json'
    if ((Test-Path -LiteralPath $viewFile) -and (Get-Content -LiteralPath $viewFile -Raw | ConvertFrom-Json).notification_transfer_names) {
        throw 'Closing settings enabled name previews without saving'
    }
    if ($LiveUpdates) {
        $app = [Diagnostics.Process]::Start($start)
        $manager = Child-Window 'RustTorrent'
        $windowHandle = $manager
        Invoke-Button 'Ajustes'
        $null = Wait-Until 'settings reopened in the same profile' {
            $child = [SmokeWindow]::FindTitle($app.Id, 'Ajustes · RustTorrent')
            if ($child -ne [IntPtr]::Zero) { $script:windowHandle = $child }
            (Named 'Actualizaciones') -or (Named 'Sección de ajustes')
        }
        if (-not (Named 'Actualizaciones')) { Invoke-Button 'Sección de ajustes' }
        Invoke-Button 'Actualizaciones'
        $null = Wait-Until 'last successful check after restarting with automatic checks off' {
            (Named "Notas guardadas de la versión $($edition.version)") -and (Named $edition.notes[0])
        }
        if (Named 'Ver versión en GitHub') { throw 'Saved version notes exposed a live release link after restart' }
        Invoke-Button 'Cancelar'
        [void][SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero)
        if (-not $app.WaitForExit(8000)) { throw 'The restarted application did not close' }
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
