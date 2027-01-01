# UI worker for smoke_windows_removal_replacement.py on an isolated desktop.
param([string]$Application, [string]$Work, [switch]$Fresh)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')
$app = $null
$windowHandle = [IntPtr]::Zero
$code = 1

try {
    $fixture = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $Work 'removal.json') | ConvertFrom-Json
    $item = $fixture.inventory[0]
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($start)
    $windowHandle = Wait-Until 'private library window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    [void][SmokeWindow]::MoveWindow($windowHandle, 20, 20, 1100, 740, $true)
    Invoke-Control $item.name { Transfer-Row $item.name } 30
    [void](Wait-Until 'selected paused transfer' {
        $row = Transfer-Row $item.name
        $row -and $row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -eq
            [Windows.Automation.ToggleState]::On -and (Named 'Quitar' -Actionable).Current.IsEnabled
    })
    Invoke-Button 'Quitar'
    $delete = 'Eliminar también los archivos del disco'
    [void](Wait-Until 'complete single-file review with keep selected' {
        $keep = Named 'Quitar de la biblioteca y conservar archivos' -Actionable
        $keep -and $keep.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected -and
            (Named $delete -Actionable).Current.IsEnabled -and (Named $item.usage)
    })
    Invoke-Button $delete
    [void](Wait-Until 'enabled destructive action' {
        (Named 'Los archivos se eliminarán de forma permanente.') -and
            (Named 'Eliminar archivos' -Actionable).Current.IsEnabled
    })
    # Keep this exact review open while Python swaps the file or verifies the restart.
    $phase = if ($Fresh) { 'restart' } else { 'review' }
    [IO.File]::WriteAllText((Join-Path $Work "$phase.ready"), '')
    [void](Wait-Until "$phase filesystem checkpoint" { Test-Path -LiteralPath (Join-Path $Work "$phase.checked") })
    Invoke-Button 'Eliminar archivos'
    if ($Fresh) {
        [void](Wait-Until 'freshly reviewed transfer removed' {
            -not (Named 'Cancelar') -and -not (Transfer-Row $item.name) -and
                (Transfer-Row $fixture.names[1]) -and -not (Named 'Detalles técnicos')
        })
    } else {
        $details = Wait-Until 'the stale removal was rejected and the row was restored' {
            if ((Named 'No se pudo quitar la transferencia.') -and (Transfer-Row $item.name)) {
                Named 'Detalles técnicos' -Actionable
            }
        }
        $pattern = $null
        if ($details.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$pattern)) {
            $pattern.Expand()
        } else {
            Invoke-Button 'Detalles técnicos'
        }
        [void](Wait-Until 'the cause was a changed file review' {
            Controls | Where-Object { (Label $_) -like '*La vista previa de los archivos ha cambiado.*' } |
                Select-Object -First 1
        })
    }
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) {
        throw 'The private library did not close normally'
    }
    $code = 0
} catch {
    $report = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { $report += [Environment]::NewLine + ((Controls | ForEach-Object { Label $_ }) -join ' | ') } catch {}
    }
    $report | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); [void]$app.WaitForExit(10000) }
}
exit $code
