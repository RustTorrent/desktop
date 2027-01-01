# Select an episode through its native row menu in both Windows file pickers.
param([string]$Application, [string]$Work, [ValidateSet('CancelImport','Import','Edit','Reopen')][string]$Phase, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$case = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'episode.json') | ConvertFrom-Json
$search = 'Buscar en los archivos'
$app = $null
$windowHandle = [IntPtr]::Zero

function Picker-Step([string]$name) { [IO.File]::WriteAllText((Join-Path $Work 'picker-step'), "$Phase / $name") }

function Search-Picker([string]$query) {
    if (Named 'Borrar búsqueda') { Invoke-Button 'Borrar búsqueda' }
    $field = Wait-Until 'empty search field before entering a file filter' {
        $node = Named $search
        if ($node.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq '') { $node }
    }
    $field.SetFocus()
    $null = Wait-Until 'the file search owns keyboard input' { (Named $search).Current.HasKeyboardFocus }
    [TrackerText]::Type($windowHandle, $query)
    $null = Wait-Until "the search contains '$query'" {
        (Named $search).GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq $query
    }
}

function Save-PickerFrame([string]$name, [int[]]$visible, [int[]]$included) {
    if (-not $Capture) { return }
    Start-Sleep -Milliseconds 180
    $null = Wait-Until "the painted frame matches the selected checkboxes for $name" {
        $bounds = [SmokeWindow+Rect]::new()
        [void][SmokeWindow]::GetWindowRect($windowHandle, [ref]$bounds)
        $scale = (Named $search).Current.BoundingRectangle.Height / 32
        $rows = if ($visible) { @(Controls) }
        $image = Get-WindowBitmap -IncludeCaption
        try {
            foreach ($index in $visible) {
                $row = $rows | Where-Object { $_.Current.Name -ceq "Seleccionar $($case.paths[$index])" } | Select-Object -First 1
                if (-not $row) { return $false }
                $rect = $row.Current.BoundingRectangle
                $x = [int]($rect.Left - $bounds.Left + 16 * $scale)
                $y = [int](($rect.Top + $rect.Bottom)/2 - $bounds.Top)
                if ((Test-PaintedPickerCheckbox $image $x $y $scale) -ne ($included -contains $index)) { return $false }
            }
            $image.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
            return $true
        } finally { $image.Dispose() }
    }
}

function Confirm-Selection([int[]]$wanted) {
    $count = "$($wanted.Count) de $($case.paths.Count) archivos seleccionados"
    $size = $case.totals.PSObject.Properties[[string]$wanted.Count].Value
    $null = Wait-Until 'the transfer selection shows its own total size beside the file count' {
        $summary = (Named $count).Current.BoundingRectangle
        if (-not $summary -or $summary.IsEmpty) { return $false }
        (Controls) | Where-Object {
            $box = $_.Current.BoundingRectangle
            $_.Current.Name -ceq $size -and $box.Left -ge $summary.Right -and
                [Math]::Abs(($box.Top + $box.Bottom - $summary.Top - $summary.Bottom) / 2) -le 2
        } | Select-Object -First 1
    }
    # The picker virtualizes its rows. Keep each group small enough to read
    # its native checkbox, including the URL that sorts below the first page.
    foreach ($group in @(
        @{ query = '*.url'; indices = @(3) },
        @{ query = 'entrevista'; indices = @(7) },
        @{ query = 's01e'; indices = @(0, 1, 2, 4, 5, 6) }
    )) {
        Picker-Step "verify $($group.query)"
        Search-Picker $group.query
        $null = Wait-Until "matching checkboxes for '$($group.query)' reflect the selected manifest paths" {
            if (-not (Named $count)) { return $false }
            $rows = @(Controls)
            foreach ($i in $group.indices) {
                $name = "Seleccionar $($case.paths[$i])"
                $check = $rows | Where-Object { $_.Current.Name -ceq $name } | Select-Object -First 1
                if (-not $check -or $check.Current.ControlType -ne [Windows.Automation.ControlType]::CheckBox) { return $false }
                $state = $check.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
                if (($state -eq [Windows.Automation.ToggleState]::On) -ne ($wanted -contains $i)) { return $false }
            }
            return $true
        }
    }
}

function Select-Episode([int]$target, [string]$command, [switch]$Keyboard, [string]$picture) {
    Picker-Step "open menu for $($case.paths[$target])"
    Search-Picker '*.avi'
    $name = "Seleccionar $($case.paths[$target])"
    $check = Wait-Until 'the video search hides even the subtitles that match the episode' {
        if ((Named "Seleccionar $($case.paths[2])") -and (Named "Seleccionar $($case.paths[5])") -and (Named "Seleccionar $($case.paths[7])") -and
                -not (Named "Seleccionar $($case.paths[6])")) { Named $name }
    }
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    if ($Keyboard) {
        $check.SetFocus()
        $null = Wait-Until 'keyboard focus on the omitted episode' { (Named $name).Current.HasKeyboardFocus }
        Invoke-Modified 16 {
            [TrackerText]::Press($windowHandle, 0x79)
            $null = Wait-Until 'Shift+F10 opens episode selection in the separate editor' { Named $command -Actionable }
        }
    } else {
        Open-RowContextMenuAtRight $name
    }
    $path = $case.paths[$target]
    $action = Wait-Until "enabled row action '$command' for the original path" {
        $node = Named $command -Actionable
        if ($node.Current.IsEnabled -and (Named $path) -and (Get-UiDescription $windowHandle $command) -ceq $path) { $node }
    }
    $frame = [SmokeWindow+Rect]::new()
    [void][SmokeWindow]::GetWindowRect($windowHandle, [ref]$frame)
    $bounds = $action.Current.BoundingRectangle
    if ($bounds.IsEmpty -or $bounds.Height -lt 31 -or $bounds.Left -lt $frame.Left -or $bounds.Right -gt $frame.Right -or
            $bounds.Top -lt $frame.Top -or $bounds.Bottom -gt $frame.Bottom) { throw "Row command clipped: $bounds" }
    if ($Phase -eq 'Import') {
        $play = (Named 'Añadir y reproducir este archivo' -Actionable).Current.BoundingRectangle
        if ($play.IsEmpty -or [Math]::Abs($play.Left - $bounds.Left) -gt 1 -or [Math]::Abs($play.Right - $bounds.Right) -gt 1 -or
                [Math]::Abs($play.Height - $bounds.Height) -gt 1 -or $play.Bottom -gt $bounds.Top) {
            throw 'The video commands overlap or have different control bounds'
        }
    }
    if ($picture) { Save-PickerFrame $picture }
    if ($Keyboard) {
        $null = Wait-Until 'the keyboard can invoke the subtitle action directly' { (Named $command -Actionable).Current.HasKeyboardFocus }
        [TrackerText]::Press($windowHandle, 0x0d)
    } else {
        Invoke-Button $command
    }
    $null = Wait-Until 'the same picker and its video search stay open' {
        $field = Named $search
        $field -and -not (Named $command -Actionable) -and
            $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ceq '*.avi'
    }
}

function Open-FileEditor([switch]$Detached) {
    Picker-Step 'open file editor'
    $script:windowHandle = $manager
    Invoke-Button 'Elegir archivos…'
    $null = Wait-Until 'the file editor opens within the manager' { (Named 'Elegir archivos') -and (Named $search) }
    if ($Detached) {
        Invoke-Button 'Separar diálogo en una ventana'
        $script:windowHandle = Wait-Until 'the standalone native file editor' {
            $handle = [SmokeWindow]::FindTitle($app.Id, "Elegir archivos · $($case.title) · RustTorrent")
            if ($handle -ne [IntPtr]::Zero -and $handle -ne $manager) { $handle }
        }
        [void][SmokeWindow]::MoveWindow($windowHandle, 48, 46, 550, 490, $true)
    }
}

function Close-FileEditor([string]$command) {
    Picker-Step $command
    Invoke-Button $command
    $script:windowHandle = $manager
    $null = Wait-Until 'the library file inspector is active again' {
        [SmokeWindow]::FindTitle($app.Id, "Elegir archivos · $($case.title) · RustTorrent") -eq [IntPtr]::Zero -and
            (Named 'Elegir archivos…').Current.IsEnabled -and -not (Named $search)
    }
}

try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    if ($Phase -in 'Import','CancelImport') { $start.Arguments = '"' + (Join-Path $Work 'Season.torrent') + '"' }
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $manager = Wait-Until 'the native RustTorrent manager' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $windowHandle = $manager
    [void][SmokeWindow]::MoveWindow($manager, 30, 30, 1040, 760, $true)
    if ($Phase -eq 'CancelImport') {
        $null = Wait-Until 'initial review for the cancellation check' { Named 'Añadir torrent' }
        Select-Episode 5 'Seleccionar solo este vídeo y 1 subtítulo'
        $null = Wait-Until 'two files selected in the unsaved import' { Named '2 de 8 archivos seleccionados' }
        Invoke-Button 'Cancelar'
        $null = Wait-Until 'the import closes and the test library stays empty' {
            (Named 'Abrir torrent').Current.IsEnabled -and -not (Named $search) -and -not (Named $case.title)
        }
    } elseif ($Phase -eq 'Import') {
        $null = Wait-Until 'all files are initially included in the import' {
            (Named 'Añadir torrent') -and (Named "$($case.paths.Count) de $($case.paths.Count) archivos seleccionados")
        }
        Search-Picker 's01e01.es'
        Invoke-Button "Prioridad normal · $($case.paths[6])"
        Invoke-Button 'Alta'
        Select-Episode 2 'Seleccionar solo este vídeo y 2 subtítulos' -picture 'import-menu'
        Confirm-Selection @(2, 4, 6)
        if (-not (Named "Prioridad alta · $($case.paths[6])")) { throw 'The included subtitle lost its high priority' }
        if ($Capture) { Search-Picker 's01e01' }
        Save-PickerFrame 'import-selection' @(1, 2, 4, 6) @(2, 4, 6)
        Picker-Step 'play the selected episode'
        Invoke-Button 'Añadir y reproducir'
        $null = Wait-Until 'explicit playback decodes the selected green episode' {
            $clock = (Controls) | Where-Object { $_.Current.Name -match '^Ir a un momento \(Ctrl\+G\) · 0:(?!00)\d\d$' } |
                Select-Object -First 1
            if (-not $clock) { return $false }
            $image = Get-WindowBitmap
            try {
                $pixel = $image.GetPixel([int]($image.Width * .30), [int]($image.Height * .49))
                $pixel.G -gt 135 -and $pixel.R -lt 110 -and $pixel.B -lt 110
            } finally { $image.Dispose() }
        } 35
    } else {
        Invoke-Button $case.title
        Invoke-Button 'Archivos'
        Open-FileEditor
        if ($Phase -eq 'Edit') {
            Confirm-Selection @(2, 4, 6)
            if (-not (Named "Prioridad alta · $($case.paths[6])")) { throw 'The saved subtitle priority was lost on restart' }
            Close-FileEditor 'Cancelar'
            Open-FileEditor -Detached
            Select-Episode 5 'Seleccionar solo este vídeo y 1 subtítulo' -Keyboard -picture 'edit-menu'
            [void][SmokeWindow]::MoveWindow($windowHandle, 48, 46, 700, 560, $true)
            Confirm-Selection @(0, 5)
            if (-not (Named "Prioridad alta · $($case.paths[6])")) { throw 'The skipped subtitle lost its draft priority' }
            Save-PickerFrame 'edit-selection' @(0, 1, 2, 4, 5, 6) @(0, 5)
            Close-FileEditor 'Cancelar'
            Open-FileEditor
            Confirm-Selection @(2, 4, 6)
            Select-Episode 5 'Seleccionar solo este vídeo y 1 subtítulo' -Keyboard
            Close-FileEditor 'Guardar'
        } else {
            Confirm-Selection @(0, 5)
            Select-Episode 7 'Seleccionar solo este vídeo' -Keyboard
            Confirm-Selection @(7)
            Close-FileEditor 'Cancelar'
        }
    }
    if (-not [SmokeWindow]::PostMessage($manager, 16, [IntPtr]::Zero, [IntPtr]::Zero) -or
            -not $app.WaitForExit(18000) -or $app.ExitCode -ne 0) { throw "The fixture did not exit normally after $Phase" }
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try {
            Save-PickerFrame "failure-$Phase"
            $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
        } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
    exit 1
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
