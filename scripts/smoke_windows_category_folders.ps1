# Native worker for smoke_windows_category_folders.py on its isolated desktop.
param([string]$Application, [string]$Work, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$profileDir = Join-Path $Work 'profile'
$defaultRoot = Join-Path $profileDir 'downloads'
$coast = Join-Path $defaultRoot 'Litoral'
$expedition = Join-Path $Work 'Expediciones'
$app = $null
$windowHandle = [IntPtr]::Zero
$phase = 'startup'

function Phase($next) {
    $script:phase = $next
    [IO.File]::WriteAllText((Join-Path $Work 'phase'), $next)
}

function Start-Client([string]$item) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    if ($item) { $start.Arguments = '"' + (Join-Path $Work ($item + '.torrent')) + '"' }
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    [Diagnostics.Process]::Start($start)
}

function Open-Library {
    $script:app = Start-Client
    $script:windowHandle = Wait-Until 'private native library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 48, 40, 1070, 760, $true)
    $null = Wait-Until 'category sidebar' { Named 'Nueva categoría' }
}

function Close-Library {
    [void][SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'Clean library exit failed' }
    $app.Dispose()
    $script:app = $null
}

function Open-Import([string]$item, [switch]$Existing) {
    $handoff = Start-Client $item
    try {
        if (-not $handoff.WaitForExit(10000) -or $handoff.ExitCode -ne 0) { throw 'File handoff failed' }
    } finally { $handoff.Dispose() }
    if ($Existing) {
        $null = Wait-Until "existing transfer for $item" {
            (Named 'La transferencia ya está en la biblioteca') -and (Named 'Ver transferencia')
        } 25
    } else {
        $null = Wait-Until "file selection for $item" { (Named "Seleccionar ${item}.txt") -and (Named 'Añadir') } 25
    }
}

function Click-Enabled($label) {
    # The sidebar behind the modal can have the same category name.
    Invoke-Control $label {
        (Controls) | Where-Object { $_.Current.IsEnabled -and $_.Current.IsKeyboardFocusable -and
            (Label $_) -ceq $label } | Select-Object -First 1
    }
}

function Has-Description($label, $expected) {
    (Get-UiDescription $windowHandle $label) -eq $expected
}

function Select-LibraryFilter($name) {
    Click-Enabled $name
    # The next file arrives by IPC. Wait until the UI has actually selected
    # this scope before handing another .torrent to the running instance.
    $null = Wait-Until "active library filter $name" {
        $filter = Named $name -Actionable
        $filter -and $filter.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
            [Windows.Automation.ToggleState]::On
    }
}

function Verify-Destination($expected) {
    $null = Wait-Until ('destination ' + [IO.Path]::GetFileName($expected)) {
        Has-Description 'Cambiar carpeta de destino' $expected
    }
}

function Choose-ImportCategory($category, [switch]$SaveMenu) {
    Invoke-Button 'Categoría de la descarga'
    if ($SaveMenu) { Save-Choices }
    Click-Enabled $category
    $null = Wait-Until "applied category $category and dismissed its menu" {
        (Has-Description 'Categoría de la descarga' $category) -and -not (Named 'Sin categoría')
    }
}

function Select-CategoryFolder {
    Invoke-Button 'Elegir carpeta…'
    $title = 'Elegir carpeta de descargas'
    $picker = Wait-Until 'native folder dialog' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $title)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 25
    $null = Wait-Until 'select Litoral in the disposable downloads directory' {
        $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
        $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, 'Litoral')
        $folder = $dialog.FindFirst($descendants, $condition)
        if (-not $folder) { return $false }
        $folder.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
        return $true
    }
    [void][SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]1, [IntPtr]::Zero)
    $null = Wait-Until 'commit the selected category folder' {
        if ([SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero) { return $true }
        $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
        foreach ($node in $dialog.FindAll($descendants, $all)) {
            if ($node.Current.AutomationId -eq '1001' -and
                ([string](Label $node)).EndsWith($coast, [StringComparison]::OrdinalIgnoreCase)) {
                [void][SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]1, [IntPtr]::Zero)
                break
            }
        }
        return $false
    }
}

function Enter-CategoryName {
    $name = Wait-Until 'editable category name' {
        (Controls) | Where-Object { $_.Current.Name -ceq 'Nombre de la categoría' -and
            $_.Current.ControlType -eq [Windows.Automation.ControlType]::Edit } | Select-Object -First 1
    }
    $name.SetFocus()
    $key = 0x87 # F24 supplies a physical key without producing its own text.
    $bits = ([SmokeWindow]::MapVirtualKey($key, 0) -shl 16) -bor 1
    [void][SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]$key, [IntPtr]$bits)
    foreach ($char in 'Litoral'.ToCharArray()) {
        [void][SmokeWindow]::PostMessage($windowHandle, 0x102, [IntPtr]([int]$char), [IntPtr]$bits)
    }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]$key, [IntPtr]($bits -bor 0xc0000000))
    $null = Wait-Until 'complete category name' {
        (Named 'Crear categoría').Current.IsEnabled -and
            $name.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq 'Litoral'
    }
}

function Check-Completed($names) {
    Select-LibraryFilter 'Completadas'
    $count = if ($names.Count -eq 1) { '1 transferencia' } else { "$($names.Count) transferencias" }
    $null = Wait-Until "verified files in the Completed filter ($count)" { Has-Description 'Completadas' $count } 30
    foreach ($name in $names) { $null = Wait-Until "completed file $name" { Named ("${name}.txt") } 25 }
}

function Save-Choices {
    $options = @(Wait-Until 'all native category menu choices are visible' {
        $items = @((Controls) | Where-Object { $_.Current.IsEnabled -and $_.Current.IsKeyboardFocusable -and
            (Label $_) -cin @('Sin categoría', 'Archivo', 'Litoral') })
        if ($items.Count -eq 3) { $items }
    })
    $bounds = (Named 'Añadir torrent').Current.BoundingRectangle
    foreach ($control in @((Named 'Cerrar diálogo'), (Named 'Añadir'), (Named 'Cancelar')) + $options) {
        $bounds.Union($control.Current.BoundingRectangle)
    }
    $margin = [Math]::Round((Named 'Añadir').Current.BoundingRectangle.Height * 0.52)
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'No client coordinates' }
    $rect = [Drawing.Rectangle]::FromLTRB(
        [int]$bounds.Left - $origin.X - $margin, [int]$bounds.Top - $origin.Y - $margin,
        [int]$bounds.Right - $origin.X + $margin, [int]$bounds.Bottom - $origin.Y + $margin)
    $image = Get-WindowBitmap
    try {
        $cut = $image.Clone($rect, $image.PixelFormat)
        try { $cut.Save((Join-Path $Work 'categories.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $cut.Dispose() }
    } finally { $image.Dispose() }
}

$result = 1
try {
    Open-Library
    Phase 'create category with a native folder selection'
    Invoke-Button 'Nueva categoría'
    Enter-CategoryName
    Select-CategoryFolder
    Verify-Destination $coast
    Invoke-Button 'Crear categoría'
    Select-LibraryFilter 'Litoral'

    Phase 'open torrent while the active category folder is disconnected'
    $downloads = (Resolve-Path -LiteralPath $defaultRoot).Path
    $present = (Resolve-Path -LiteralPath $coast).Path
    if ([IO.Path]::GetDirectoryName($present) -ne $downloads -or
        [IO.Path]::GetDirectoryName($downloads) -ne (Resolve-Path -LiteralPath $profileDir).Path -or
        [IO.Path]::GetDirectoryName($profileDir) -ne (Resolve-Path -LiteralPath $Work).Path) {
        throw 'Fixture directory is outside the disposable profile'
    }
    $offline = Join-Path $downloads 'Litoral.offline'
    [IO.Directory]::Move($present, $offline)
    Open-Import 'Cuaderno de mareas'
    Verify-Destination $coast
    $null = Wait-Until 'unavailable destination blocks confirmation' {
        (Named 'Reintentar') -and -not (Named 'Añadir').Current.IsEnabled
    }
    if ([IO.Directory]::Exists($coast)) { throw 'Importer recreated the missing category root' }
    [IO.Directory]::Move($offline, $present)
    Invoke-Button 'Reintentar'
    $null = Wait-Until 'same destination available after retry' { (Named 'Añadir').Current.IsEnabled }
    Verify-Destination $coast
    Invoke-Button 'Añadir'
    Check-Completed @('Cuaderno de mareas')
    Select-LibraryFilter 'Litoral'

    Phase 'preserve one-off folder through category changes'
    Open-Import 'Registro de boyas'
    Verify-Destination $coast
    Invoke-Button 'Opciones de destino'
    Invoke-Button $expedition
    Verify-Destination $expedition
    Choose-ImportCategory 'Archivo'
    Verify-Destination $expedition
    Choose-ImportCategory 'Litoral' -SaveMenu:$Capture
    Verify-Destination $expedition
    Invoke-Button 'Opciones de destino'
    Invoke-Button 'Usar carpeta de la categoría'
    Verify-Destination $coast
    Invoke-Button 'Opciones de destino'
    Invoke-Button $expedition
    Verify-Destination $expedition
    Invoke-Button 'Añadir'
    Check-Completed @('Cuaderno de mareas', 'Registro de boyas')

    Phase 'cancel a draft before adding any files'
    Open-Import 'Perfil de costa'
    Verify-Destination $defaultRoot
    Choose-ImportCategory 'Litoral'
    Verify-Destination $coast
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'cancelled import closed' { -not (Named 'Añadir') }
    Phase 'duplicate import with a different category'
    Select-LibraryFilter 'Archivo'
    Open-Import 'Cuaderno de mareas' -Existing
    if (Named 'Añadir') { throw 'A duplicate offered a new destination or category' }
    Invoke-Button 'Ver transferencia'
    $null = Wait-Until 'original transfer visible from the other category' {
        (Named 'Cuaderno de mareas.txt') -and -not (Named 'Ver transferencia')
    }
    Close-Library

    Phase 'both completed files remain assigned after restart'
    Open-Library
    Check-Completed @('Cuaderno de mareas', 'Registro de boyas')
    Select-LibraryFilter 'Litoral'
    $null = Wait-Until 'both files in the same category' {
        (Named 'Cuaderno de mareas.txt') -and (Named 'Registro de boyas.txt')
    }
    Close-Library
    $result = 0
} catch {
    $details = $phase + [Environment]::NewLine + ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
