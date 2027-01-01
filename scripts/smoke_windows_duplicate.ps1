# Native .torrent and magnet shell handoff on a private Windows desktop.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$ReviewChanges)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'case.json') | ConvertFrom-Json
$title = 'La transferencia ya está en la biblioteca'
$show = 'Ver transferencia'
$merge = 'Añadir trackers'
$app = $null
$windowHandle = [IntPtr]::Zero

function Start-Client([string]$argument) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $start.Arguments = $argument
    [Diagnostics.Process]::Start($start)
}

function Endpoint([string]$hostName) {
    (Controls) | Where-Object {
        $_.Current.ControlType -eq [Windows.Automation.ControlType]::CheckBox -and
        $_.Current.Name.Contains($hostName)
    } | Select-Object -First 1
}

function Check-Privacy {
    foreach ($node in (Controls)) {
        $value = $node.GetCurrentPropertyValue([Windows.Automation.ValuePattern]::ValueProperty, $true)
        foreach ($field in $node.Current.Name, $node.Current.HelpText, $node.Current.ItemStatus, $value) {
            if ($field -is [string] -and $field -match 'fixture-|/(survey|export|alternate|station)/|[?]key=|Unrelated copy') {
                throw 'Duplicate review exposed a tracker credential or an untrusted transfer name'
            }
        }
    }
}

function Send-Import([string]$argument) {
    $handoff = Start-Client $argument
    try {
        if (-not $handoff.WaitForExit(12000) -or $handoff.ExitCode -ne 0) { throw 'Shell handoff failed' }
    } finally { $handoff.Dispose() }
}

function Review([string]$argument, [string]$name, [int]$newTrackers) {
    Send-Import $argument
    $null = Wait-Until "duplicate review for $name" {
        (Named $title) -and (Named $show) -and (Named $name)
    }
    if ([bool](Named $merge) -ne ($newTrackers -gt 0)) { throw "Unexpected tracker action for $name" }
    if ($name -ceq $case.private -and -not (Named 'Torrent privado. Puedes editar sus trackers desde la transferencia.')) {
        throw 'The private transfer review must explain where its trackers can be edited'
    }
    Check-Privacy
    $location = if ($name -ceq $case.private) { $case.privateFolder } else { $case.publicFolder }
    Check-Context $location 1 4
    if ($name -ceq $case.private) {
        $null = Wait-Until 'private review keeps the failed move separate from the live source' {
            (Get-UiDescription $windowHandle 'Destino pendiente de revisión' -Focusable) -ceq $case.pending
        }
    } elseif (Named 'Destino pendiente de revisión') {
        throw 'The public transfer inherited the pending private location'
    }
    if ($newTrackers -gt 0) {
        $expected = if ($newTrackers -eq 1) { '1 tracker nuevo' } else { "$newTrackers trackers nuevos" }
        if (-not (Named $expected) -or -not (Endpoint 'localhost') -or
            [bool](Endpoint '127.0.0.1') -ne ($newTrackers -gt 1)) {
            throw 'The review does not offer the expected distinct tracker origins'
        }
    }
}

function Check-Context([string]$location, [int]$selected, [int]$bytes) {
    $summary = "$selected de 2 archivos seleccionados  ·  $bytes B de $bytes B verificados"
    $null = Wait-Until "original location and $selected selected files ($bytes verified bytes)" {
        (Get-UiDescription $windowHandle 'Ubicación actual' -Focusable) -ceq $location -and (Named $summary)
    }
}

function Checkpoint([string]$stage) {
    [IO.File]::WriteAllText((Join-Path $Work $stage), '')
    $null = Wait-Until "persisted state after $stage" { Test-Path -LiteralPath (Join-Path $Work ($stage + '-checked')) }
}

function Save-Review([string]$file = 'duplicate.png') {
    # Capture the whole dedicated review HWND, including its native caption.
    $rect = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$rect)) { throw 'Window no longer available' }
    $image = [Drawing.Bitmap]::new($rect.Right - $rect.Left, $rect.Bottom - $rect.Top)
    try {
        $graphics = [Drawing.Graphics]::FromImage($image)
        try {
            $dc = $graphics.GetHdc()
            try {
                if (-not [SmokeWindow]::PrintWindow($windowHandle, $dc, 2)) { throw 'Review frame unavailable' }
            } finally { $graphics.ReleaseHdc($dc) }
        } finally { $graphics.Dispose() }
        $image.Save((Join-Path $Work $file), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $image.Dispose() }
}

function Check-DetachedFooter {
    $rect = [SmokeWindow+Rect]::new()
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::GetClientRect($windowHandle, [ref]$rect) -or
        -not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing editor bounds' }
    $actionHeight = (Named $show).Current.BoundingRectangle.Height
    $summary = Named '1 de 2 archivos seleccionados  ·  4 B de 4 B verificados'
    $name = (Named $case.name).Current.BoundingRectangle
    if (-not $summary -or [Math]::Abs($name.Left - $summary.Current.BoundingRectangle.Left) -gt 2) {
        throw 'The transfer name and its file summary must start at the same text edge'
    }
    foreach ($label in @($show, $merge, 'Cancelar')) {
        $button = (Named $label).Current.BoundingRectangle
        if ($button.Width -le 0 -or $button.Height -le 0 -or [Math]::Abs($button.Height - $actionHeight) -gt 1 -or
            $button.Left -lt $origin.X -or $button.Top -lt $origin.Y -or
            $button.Right -gt ($origin.X + $rect.Right + 1) -or $button.Bottom -gt ($origin.Y + $rect.Bottom + 1)) {
            throw 'An action is clipped or has a different height in the native review window'
        }
    }
}

function Test-Duplicate {
    $file = '"' + $case.file + '"'
    $magnet = '--magnet "' + $case.magnet + '"'
    Review $file $case.name 2
    if ($Capture) { Save-Review 'duplicate-attached.png' }
    Invoke-Button 'Separar diálogo en una ventana'
    $manager = $windowHandle
    $childTitle = $title + ' · ' + $case.name + ' · RustTorrent'
    $child = Wait-Until 'separate duplicate review' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $childTitle)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    }
    Invoke-Control 'select the original for live file changes' { Transfer-Row $case.name }
    Invoke-Button 'Archivos'
    foreach ($amount in 2, 1) {
        Invoke-Button 'Elegir archivos…'
        Invoke-Button 'Seleccionar Notas.txt'
        Invoke-Button 'Guardar'
        $null = Wait-Until 'draft saved without closing the detached duplicate' {
            -not (Named 'Buscar en los archivos') -and (Named 'Elegir archivos…')
        }
        $windowHandle = $child
        Check-Context $case.publicFolder $amount (4 * $amount)
        $windowHandle = $manager
    }
    Invoke-Button 'En curso'
    $null = Wait-Until 'library usable while its editor is detached' {
        (Named 'Abrir torrent') -and -not (Transfer-Row $case.name)
    }
    $windowHandle = $child
    Invoke-Control 'edit a checkbox in the detached review' { Endpoint 'localhost' }
    $null = Wait-Until 'pending selection remains in the detached editor' { Named 'Añadirás 1 de 2' }
    Check-DetachedFooter
    if ($Capture) {
        Save-Review
        if (-not [SmokeWindow]::MoveWindow($child, 45, 45, 390, 385, $true)) { throw 'Could not resize duplicate review' }
        $null = Wait-Until 'compact native duplicate review width applied' {
            $rect = [SmokeWindow+Rect]::new()
            [SmokeWindow]::GetWindowRect($child, [ref]$rect) -and ($rect.Right - $rect.Left) -eq 390
        }
        Check-Context $case.publicFolder 1 4
        Check-DetachedFooter
        Save-Review 'duplicate-compact.png'
    }
    [void][SmokeWindow]::PostMessage($child, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    $null = Wait-Until 'window close cancels only the detached review' {
        [SmokeWindow]::FindTitle($app.Id, $childTitle) -eq [IntPtr]::Zero
    }
    $windowHandle = $manager
    $null = Wait-Until 'library retains its filter and responds after closing the editor' {
        (Named 'Abrir torrent') -and -not (Named $show) -and -not (Transfer-Row $case.name)
    }
    Checkpoint 'cancelled'

    Review $magnet $case.name 2
    Invoke-Button $show
    $null = Wait-Until 'original transfer revealed across filters with its files' {
        -not (Named $show) -and (Transfer-Row $case.name) -and (Named 'Lecturas.csv')
    }
    Checkpoint 'shown'

    Review ('"' + $case.privateFile + '"') $case.private 0
    if ($Capture) { Save-Review 'duplicate-pending.png' }
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'private tracker list left untouched' { -not (Named $show) }
    Review ('--magnet "' + $case.privateMagnet + '"') $case.private 0
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'private magnet dismissed without an exchange' { -not (Named $show) }
    Checkpoint 'private'

    Review $magnet $case.name 2
    Invoke-Control 'uncheck the optional tracker' { Endpoint 'localhost' }
    Invoke-Control 'clear the remaining tracker' { Endpoint '127.0.0.1' }
    $null = Wait-Until 'empty selection cannot change trackers' { -not (Named $merge).Current.IsEnabled }
    Invoke-Control 'select only the survey tracker' { Endpoint '127.0.0.1' }
    $null = Wait-Until 'only the selected tracker remains checked' {
        $property = [Windows.Automation.TogglePattern]::ToggleStateProperty
        (Named 'Añadirás 1 de 2') -and (Named $merge).Current.IsEnabled -and
            (Endpoint 'localhost').GetCurrentPropertyValue($property) -eq [Windows.Automation.ToggleState]::Off -and
            (Endpoint '127.0.0.1').GetCurrentPropertyValue($property) -eq [Windows.Automation.ToggleState]::On
    }
    Invoke-Button $merge
    $null = Wait-Until 'tracker inspector after explicit merge' { -not (Named $show) -and (Named 'Editar trackers…') }
    Checkpoint 'merged'
    Review $file $case.name 1
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'declined tracker stays optional' { -not (Named $show) }
    Review ('--magnet "' + $case.acceptedMagnet + '"') $case.name 0
    Invoke-Button $show
    $null = Wait-Until 'original transfer still selectable' { -not (Named $show) -and (Named 'Lecturas.csv') }
}

try {
    $app = Start-Client ''
    $windowHandle = Wait-Until 'library window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 25
    [void][SmokeWindow]::MoveWindow($windowHandle, 42, 36, 1024, 720, $true)
    $null = Wait-Until 'restored public and private transfers' { (Transfer-Row $case.name) -and (Transfer-Row $case.private) }
    if ($ReviewChanges) {
        . (Join-Path $PSScriptRoot 'smoke_windows_duplicate_changes.ps1')
        Test-LiveReview
    } else {
        Test-Duplicate
    }
    [void][SmokeWindow]::PostMessage($windowHandle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'Library did not close normally' }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch { }
        if ($Capture) { try { Save-Review 'duplicate-failed.png' } catch { } }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    $result = 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
