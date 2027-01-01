# UI Automation worker on the disposable desktop created by the Python fixture.
param([string]$Application, [string]$Work, [string]$SourcePath, [string]$FileSource,
      [string]$WrongSource, [switch]$Baseline, [switch]$Capture)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$picker = [IntPtr]::Zero
$pickerTitle = 'Elegir la carpeta con la copia'
$fileCommand = 'Recuperar desde un archivo…'

function Wait-Pieces([int]$count, [int]$kib) {
    $null = Wait-Until "$count of 6 verified pieces in the selected file" {
        $names = @((Controls) | ForEach-Object { Label $_ })
        $names -ccontains "$count de 6 piezas verificadas" -and
            $names -ccontains "$kib,0 KiB de 384,0 KiB"
    } 30
}

function Verify-Disk([string]$phase) {
    [IO.File]::WriteAllText((Join-Path $Work $phase), '')
    $null = Wait-Until "disk and peer verification after $phase" {
        Test-Path -LiteralPath (Join-Path $Work ($phase + '-checked'))
    }
}

function Open-CopyPicker([switch]$File) {
    $script:pickerTitle = if ($File) { 'Elegir la copia de Resumen.txt' } else { 'Elegir la carpeta con la copia' }
    if ($File) { Invoke-Button $fileCommand } else { Invoke-Button 'Recuperar desde otra carpeta…' }
    $script:picker = Wait-Until "native picker titled $pickerTitle" {
        $handle = [SmokeWindow]::FindTitle($app.Id, $pickerTitle)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 25
}

function Send-DialogCommand([int]$id) {
    # Some versions of the shell expose IDOK/IDCANCEL without an Invoke
    # pattern. Address the standard dialog command to this exact private HWND.
    if ([SmokeWindow]::FindTitle($app.Id, $pickerTitle) -ne $picker -or
        -not [SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]$id, [IntPtr]::Zero)) {
        throw "Could not activate native picker command $id"
    }
}

function In-SourceFolder($dialog) {
    foreach ($node in $dialog.FindAll($descendants, $all)) {
        if ($node.Current.AutomationId -eq '1001' -and
            ([string](Label $node)).EndsWith($SourcePath, [StringComparison]::OrdinalIgnoreCase)) {
            return $true
        }
    }
    return $false
}

function Pick-Copy {
    Open-CopyPicker
    $null = Wait-Until 'select the exact disposable source folder' {
        $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
        if (In-SourceFolder $dialog) { return $true }
        $byName = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::NameProperty, [IO.Path]::GetFileName($SourcePath))
        $item = $dialog.FindFirst($descendants, $byName)
        if (-not $item) { return $false }
        # The client opens the chooser in the download's parent. Select the
        # sibling fixture by its Shell item, keeping interaction on this HWND.
        $item.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
        return $true
    }
    Send-DialogCommand 1
    $null = Wait-Until 'confirm the source directory in the native chooser' {
        if ([SmokeWindow]::FindTitle($app.Id, $pickerTitle) -eq [IntPtr]::Zero) { return $true }
        $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
        if (-not (In-SourceFolder $dialog)) { return $false }
        # Some Windows versions first navigate into the folder. Only confirm
        # the current directory after its native address matches the fixture.
        [SmokeWindow]::PostMessage($picker, 0x0111, [IntPtr]1, [IntPtr]::Zero)
    }
    $null = Wait-Until 'folder picker closed' { [SmokeWindow]::FindTitle($app.Id, $pickerTitle) -eq [IntPtr]::Zero }
}

function Pick-File([string]$path) {
    Open-CopyPicker -File
    Set-SmokePickerName $picker $path
    Send-DialogCommand 1
    $null = Wait-Until 'native backup file picker closed' { [SmokeWindow]::FindTitle($app.Id, $pickerTitle) -eq [IntPtr]::Zero }
}

function Open-FileMenu {
    Invoke-Button 'Archivos'
    [void][SmokeWindow]::PostMessage($windowHandle, 0x86, [IntPtr]1, [IntPtr]::Zero)
    [void][SmokeWindow]::PostMessage($windowHandle, 7, [IntPtr]::Zero, [IntPtr]::Zero)
    Invoke-Button 'Resumen.txt'
    $null = Wait-Until 'selection of the exact member in the file list' {
        (Get-UiDescription $windowHandle 'Resumen.txt').StartsWith('Fila seleccionada')
    }
    $null = Wait-Until 'keyboard focus on the selected file' {
        $row = Named 'Resumen.txt'
        if ($row.Current.HasKeyboardFocus) { return $true }
        $row.SetFocus()
    }
    Invoke-Modified 16 {
        $bits = ([SmokeWindow]::MapVirtualKey(121, 0) -shl 16) -bor 1
        if (-not [SmokeWindow]::PostMessage($windowHandle, 0x100, [IntPtr]121, [IntPtr]$bits)) { throw 'F10 key down failed' }
        try { $null = Wait-Until 'context menu of Resumen.txt' { Named 'Ver piezas del archivo' } }
        finally { [void][SmokeWindow]::PostMessage($windowHandle, 0x101, [IntPtr]121, [IntPtr]($bits -bor 0xc0000000)) }
    }
}

function Save-Report {
    if ($Capture) {
        $image = Get-WindowBitmap
        try { $image.Save((Join-Path $Work 'recovery.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
}

function Confirm-RecoveryAndResume {
    $changed = 'Archivos con cambios (1)'
    $copied = if ($FileSource) { 'Copiado desde el archivo: 64,0 KiB' } else { 'Copiado desde la carpeta: 64,0 KiB' }
    $expected = if ($FileSource) { '5 de 6 piezas verificadas' } else { '6 de 30 piezas verificadas' }
    $null = Wait-Until 'one piece recovered locally, transfer still paused' {
        (Named 'Recuperación completada') -and (Named $copied) -and
            (Named $expected) -and (Named $changed) -and (Named 'Reanudar').Current.IsEnabled
    }
    Invoke-Button $changed
    $member = 'Ver piezas de Resumen.txt'
    $null = Wait-Until 'only the selected file gained one verified piece from the copy' {
        $row = Named $member
        if (-not $row) { return }
        $description = $row.Current.HelpText
        if (-not $description) { $description = Get-UiDescription $windowHandle $member }
        $description -ceq '0 bytes sin verificar · 65536 bytes recuperados'
    }
    Invoke-Button $member
    Wait-Pieces 5 320
    $null = Wait-Until 'first global piece of the recovered member' { Named 'Pieza 7' }
    # The donor cannot repair this fifth member piece (piece 11 in the UI).
    foreach ($number in 8..11) {
        Invoke-Button 'Tramo siguiente'
        $null = Wait-Until "inspect piece $number" { Named "Pieza $number" }
    }
    $null = Wait-Until 'unmatched piece and contiguous four-piece prefix' {
        (Named 'Pendiente') -and (Named 'Se pueden leer 256,0 KiB desde el inicio del archivo.')
    }
    Verify-Disk 'copied'
    Save-Report
    if ($FileSource) {
        Pick-File $FileSource
        $noNew = 'El archivo no aportó piezas nuevas.'
    } else {
        Pick-Copy
        $noNew = 'La carpeta no aportó piezas nuevas.'
    }
    $null = Wait-Until 'second recovery found no new pieces' {
        (Named 'Recuperación completada') -and (Named $noNew) -and
            -not (Named $changed) -and (Named 'Reanudar').Current.IsEnabled
    } 35
    Wait-Pieces 5 320
    Verify-Disk 'no-new-pieces'
    [IO.File]::WriteAllText((Join-Path $Work 'resume'), '')
    Invoke-Button 'Reanudar'
    $null = Wait-Until 'last piece repaired through loopback' { Test-Path -LiteralPath (Join-Path $Work 'repaired') } 40
    Wait-Pieces 6 384
}

$result = 1
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'private library' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    if ($FileSource -and -not [SmokeWindow]::MoveWindow($windowHandle, 24, 24, 1104, 720, $true)) {
        throw 'The recovery test window could not be positioned on the private desktop'
    }
    Invoke-Button 'Atlas de costa' 30
    if ($FileSource) {
        . (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
        if (-not $Baseline) { . (Join-Path $PSScriptRoot 'smoke_windows_file_picker.ps1') }
        Open-FileMenu
        if ($Baseline) {
            if (Named $fileCommand) { throw 'The previous version already offers single-file recovery in the file menu' }
        } else {
            Open-CopyPicker -File
            Send-DialogCommand 2
            $null = Wait-Until 'cancelled the file picker opened for the selected row' {
                [SmokeWindow]::FindTitle($app.Id, $pickerTitle) -eq [IntPtr]::Zero
            }
            Verify-Disk 'cancelled'
            Open-FileMenu
        }
        Invoke-Button 'Ver piezas del archivo'
    } else {
        Invoke-Button 'Piezas'
        Invoke-Button 'Elegir archivo'
        Invoke-Button 'Resumen.txt'
    }
    Wait-Pieces 4 256
    if ($Baseline) {
        if (Named $fileCommand) { throw 'The previous version already offers single-file recovery in Pieces' }
        Pick-Copy
        $null = Wait-Until 'folder recovery could not match the renamed member' { Named 'La carpeta no aportó piezas nuevas.' } 35
        Wait-Pieces 4 256
        Verify-Disk 'no-match'
        Save-Report
    } elseif ($FileSource) {
        Pick-File $WrongSource
        $null = Wait-Until 'unrelated backup did not change the piece map' { Named 'El archivo no aportó piezas nuevas.' } 35
        Wait-Pieces 4 256
        Verify-Disk 'no-match'
        Pick-File $FileSource
    } else {
        Open-CopyPicker
        Send-DialogCommand 2
        $null = Wait-Until 'cancelled native folder picker' {
            [SmokeWindow]::FindTitle($app.Id, $pickerTitle) -eq [IntPtr]::Zero
        }
        Wait-Pieces 4 256
        Verify-Disk 'cancelled'
        Invoke-Button 'Elegir archivo'
        Invoke-Button 'Torrent completo'
        $null = Wait-Until 'whole torrent before folder recovery' { Named '5 de 30 piezas verificadas' }
        Pick-Copy
    }
    if (-not $Baseline) { Confirm-RecoveryAndResume }
    if ($FileSource -and -not $Baseline) {
        Invoke-Button 'Elegir archivo'
        Invoke-Button 'Torrent completo'
        $null = Wait-Until 'recovery for the whole torrent' { Named '13 de 30 piezas verificadas' }
        if (Named $fileCommand) { throw 'The whole torrent offered to import a copy for an unspecified member' }
        Invoke-Button 'Elegir archivo'
        Invoke-Button 'Mapas/Reserva.txt'
        $null = Wait-Until 'recovery is unavailable for the omitted member' {
            $button = Named $fileCommand
            $button -and -not $button.Current.IsEnabled
        }
        Open-FileMenu
        Invoke-Button 'Ver piezas del archivo'
        Wait-Pieces 6 384
        $null = Wait-Until 'context navigation returned to the repaired member' { Named 'Resumen.txt' }
    }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(12000) -or $app.ExitCode -ne 0) {
        throw 'RustTorrent did not exit normally after the repair'
    }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { Save-Report } catch {}
        try { $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        if ([SmokeWindow]::FindTitle($app.Id, $pickerTitle) -ne [IntPtr]::Zero) {
            try {
                $dialog = [Windows.Automation.AutomationElement]::FromHandle($picker)
                $details += [Environment]::NewLine + (($dialog.FindAll($descendants, $all) | ForEach-Object {
                    "$($_.Current.AutomationId) $(Label $_)"
                }) -join ' | ')
            } catch {}
        }
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
