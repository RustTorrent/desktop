# Runs on the storage smoke's isolated desktop. All paths belong to its temporary profile.
function Test-ImportRecheck {
    $refresh = 'Volver a comprobar el espacio'
    $search = 'Buscar en los archivos'
    $visibleFile = 'Seleccionar Catalogo/Archivo.mkv'
    $summary = '2 de 3 archivos seleccionados'
    $manager = $windowHandle
    $reserve = Join-Path $Work 'reserve.bin'
    $payload = Join-Path $Destination 'Catalogo/Archivo.mkv'
    $required = [long][IO.File]::ReadAllText((Join-Path $Work 'capacity-demand.txt'))
    $volume = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($Work))
    $reservation = [IO.FileInfo]::new($reserve).Length

    function Wait-Capacity([string]$state, [string]$description, [scriptblock]$sample) {
        try { Wait-Until $description $sample 8 }
        catch {
            if ($_.Exception.Message -ceq "Timeout waiting for $description") {
                $freeNow = $volume.AvailableFreeSpace
                $outside = switch ($state) {
                    'short' { $freeNow -ge $required }
                    'reuse' { $freeNow -ge $required -or $freeNow -lt $required - $reservation }
                    'fits'  { $freeNow -lt $required }
                }
                if ($outside) {
                    $reason = "Expected $state while checking '$description', but Windows reports $freeNow free bytes for $required required"
                    [IO.File]::WriteAllText((Join-Path $Work 'volume-changed.txt'), $reason)
                }
            }
            throw
        }
    }

    function Check-Draft {
        $field = Named $search
        $query = $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
        $file = Named $visibleFile
        $checked = $file.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
        if ($query -cne 'archivo' -or -not (Named $summary) -or
            $checked -ne [Windows.Automation.ToggleState]::On) {
            throw 'The chosen file, reduced selection or typed search changed during the recheck'
        }
    }

    function Check-Layout($stage, $assessment, $primary, [long]$elapsed = 0, $command = $refresh) {
        # UI Automation can expose the native child before its first size
        # adjustment and before the compositor paints the measured footer.
        Start-Sleep -Milliseconds 400
        if ($Capture) {
            $bitmap = Get-WindowBitmap -IncludeCaption
            try { $bitmap.Save((Join-Path $Work "recheck-$stage.png"), [Drawing.Imaging.ImageFormat]::Png) }
            finally { $bitmap.Dispose() }
        }
        $footer = (Named 'Cancelar' -Actionable).Current.BoundingRectangle
        $submit = (Named $primary -Actionable).Current.BoundingRectangle
        $origin = [SmokeWindow+Point]::new()
        $client = [SmokeWindow+Rect]::new()
        [void][SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)
        [void][SmokeWindow]::GetClientRect($windowHandle, [ref]$client)
        $captions = @($search, $visibleFile, 'Cambiar carpeta de destino', $assessment, $command)
        $bounds = [ordered]@{}
        foreach ($caption in $captions) {
            $node = Named $caption
            if (-not $node) { throw "Missing '$caption' in $stage" }
            $rect = $node.Current.BoundingRectangle
            if ($node.Current.IsOffscreen -or $rect.IsEmpty -or $rect.Height -lt 12 -or
                $rect.Top -lt $origin.Y -or $rect.Bottom -gt $footer.Top -or
                $rect.Left -lt $origin.X -or $rect.Right -gt $origin.X + $client.Right + 1) {
                throw "Clipped '$caption' in $stage ($rect; footer $footer; client $($client.Right)x$($client.Bottom))"
            }
            $bounds[$caption] = @($rect.Left, $rect.Top, $rect.Right, $rect.Bottom)
        }
        if ($submit.Bottom -gt $origin.Y + $client.Bottom -or [Math]::Abs($submit.Bottom - $footer.Bottom) -gt 1) {
            throw "The import action is outside the footer in $stage"
        }
        if ($Capture) {
            [ordered]@{stage=$stage; elapsedMs=$elapsed; width=$client.Right; height=$client.Bottom; bounds=$bounds} |
                ConvertTo-Json -Depth 4 -Compress | Add-Content (Join-Path $Work 'recheck-layout.jsonl') -Encoding utf8
        }
    }

    function Find-Assessment([string]$pattern) {
        foreach ($item in (Controls)) {
            $label = Label $item
            if ($label -like $pattern) { return $label }
        }
    }

    $null = Wait-Capacity 'short' 'the initial selection offers an explicitly paused import' {
        (Find-Assessment 'Faltan * en la unidad de destino.') -and
            (Named 'Añadir en pausa' -Actionable).Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
            -not (Named 'Añadir' -Actionable)
    }
    Invoke-Button 'Expandir Catalogo'
    Invoke-Button 'Seleccionar Catalogo/Zeta.txt'
    $null = Wait-Until 'two selected files before checking' { Named $summary }
    Enter-SearchText $search 'archivo'
    $null = Wait-Until 'matching selected video and explicit recheck' {
        (Named $visibleFile) -and (Named $refresh -Actionable).Current.IsEnabled
    }
    Check-Draft
    $short = Find-Assessment 'Faltan * en la unidad de destino.'
    Check-Layout 'attached' $short 'Añadir en pausa'
    Invoke-Button 'Separar diálogo en una ventana'
    $windowHandle = Wait-Until 'detached import' {
        $h = [SmokeWindow]::FindTitle($app.Id, 'Añadir torrent · Estudio de archivo · RustTorrent')
        if ($h -ne [IntPtr]::Zero) { $h }
    }
    $script:windowHandle = $windowHandle
    $null = Wait-Until 'detached shortage' { Named $refresh -Actionable }
    Check-Layout 'detached' (Find-Assessment 'Faltan * en la unidad de destino.') 'Añadir en pausa'
    $minimum = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 50, 50, $minimum.X, $minimum.Y, $true)) {
        throw 'Could not set the minimum native window size'
    }
    Start-Sleep -Milliseconds 300
    $short = Find-Assessment 'Faltan * en la unidad de destino.'
    Check-Layout 'minimum' $short 'Añadir en pausa'
    Check-Draft

    # The volume changed after the visible assessment. The paused
    # import must revalidate the actual target before it persists anything.
    $root = [IO.Path]::GetFullPath($Work)
    $downloads = [IO.Path]::GetFullPath((Join-Path $root 'profile/downloads'))
    $target = (Resolve-Path -LiteralPath $Destination).ProviderPath
    $parked = [IO.Path]::GetFullPath((Join-Path $root 'saved-fixture-folder'))
    if ([IO.Path]::GetDirectoryName($target) -ine $downloads -or [IO.Path]::GetFileName($target) -notmatch '^[0-9a-f]{40}$' -or
        [IO.Path]::GetDirectoryName($parked) -ine $root -or (Test-Path -LiteralPath $parked)) { throw 'Unexpected isolated fixture paths' }
    $sentinel = 'RustTorrent import smoke sentinel'
    [IO.Directory]::Move($target, $parked)
    [IO.File]::WriteAllText($target, $sentinel)
    Invoke-Button 'Añadir en pausa'
    $null = Wait-Until 'the open draft reports the replaced destination' {
        (Find-Assessment 'No se puede usar esta carpeta.*') -and (Named 'Reintentar' -Actionable).Current.IsEnabled
    } 8
    Check-Draft
    Check-Layout 'unavailable' (Find-Assessment 'No se puede usar esta carpeta.*') 'Añadir' 0 'Reintentar'
    if ([IO.File]::ReadAllText($target) -cne $sentinel) { throw 'The paused import changed the unrelated file' }
    [IO.File]::Delete($target)
    [IO.Directory]::Move($parked, $target)
    Invoke-Button 'Reintentar'
    $null = Wait-Capacity 'short' 'retrying the restored folder recovers the same short selection' {
        (Find-Assessment 'Faltan * en la unidad de destino.') -and
            (Named 'Añadir en pausa' -Actionable).Current.ControlType -eq [Windows.Automation.ControlType]::Button
    }
    Check-Draft

    # Re-select the visible result to start a fresh measurement of our draft
    # after resizing, with a full automatic interval available for the test.
    Invoke-Button $visibleFile
    $null = Wait-Until 'one remaining file in the draft' { Named '1 de 3 archivos seleccionados' }
    $sampleAge = [Diagnostics.Stopwatch]::StartNew()
    Invoke-Button $visibleFile
    $null = Wait-Capacity 'short' 'the restored selection reports its measured shortfall' {
        (Named $summary) -and (Find-Assessment 'Faltan * en la unidad de destino.')
    }
    if (-not [IO.File]::Exists($reserve) -or [IO.File]::Exists($payload)) { throw 'Invalid private recheck fixture' }
    [IO.File]::Move($reserve, $payload)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $control = (Named $refresh -Actionable).Current.BoundingRectangle
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing import client origin' }
    Click-ImportPoint ([int](($control.Left + $control.Right) / 2 - $origin.X)) ([int](($control.Top + $control.Bottom) / 2 - $origin.Y))
    $reuse = Wait-Capacity 'reuse' 'existing data offers verification after a manual check' {
        if ((Named 'Comprobar y añadir' -Actionable).Current.IsEnabled) {
            Find-Assessment 'La selección supera *'
        }
    }
    $elapsed = $clock.ElapsedMilliseconds
    if ($sampleAge.Elapsed.TotalSeconds -ge 27) { throw 'The first recovery exceeded the manual-refresh test window' }
    Check-Draft
    Check-Layout 'reuse' $reuse 'Comprobar y añadir' $elapsed
    [IO.File]::Delete($payload)
    $null = Wait-Capacity 'fits' 'Windows reports the released bytes on the test volume' {
        $volume.AvailableFreeSpace -ge $required
    }
    $clock.Restart()
    Invoke-Button $refresh
    $fits = Wait-Capacity 'fits' 'released disk space enables an ordinary add before the next automatic refresh' {
        if ((Named 'Añadir' -Actionable).Current.IsEnabled -and -not (Named 'Comprobar y añadir' -Actionable)) {
            Find-Assessment '* libres en el destino'
        }
    }
    $elapsed = $clock.ElapsedMilliseconds
    Check-Draft
    Check-Layout 'fits' $fits 'Añadir' $elapsed
    [IO.File]::WriteAllText((Join-Path $Work 'reserve-again'), '')
    $null = Wait-Until 'the second bounded private reservation is in place' { Test-Path -LiteralPath (Join-Path $Work 'space-reserved') }
    $clock.Restart()
    Invoke-Button $refresh
    $short = Wait-Capacity 'short' 'normal Add is replaced by the explicit paused choice after capacity drops' {
        if ((Named 'Añadir en pausa' -Actionable).Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
            -not (Named 'Añadir' -Actionable)) { Find-Assessment 'Faltan * en la unidad de destino.' }
    }
    $elapsed = $clock.ElapsedMilliseconds
    Check-Draft
    Check-Layout 'short-again' $short 'Añadir en pausa' $elapsed

    Invoke-Button 'Cancelar'
    $null = Wait-Until 'the import was cancelled' {
        [SmokeWindow]::FindTitle($app.Id, 'Añadir torrent · Estudio de archivo · RustTorrent') -eq [IntPtr]::Zero
    }
    [IO.File]::Delete($reserve)
    $script:windowHandle = $manager
}
