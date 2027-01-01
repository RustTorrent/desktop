# Group limits on an isolated desktop and four private, tracker-free transfers.
$editorTitle = 'Límites de velocidad · 2 transferencias seleccionadas · RustTorrent'
$limitHelp = 'Deja en blanco para conservar cada límite. Usa 0 para seguir el perfil.'

function Limit-Elements([string]$label, [switch]$Edit) {
    $name = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $label)
    if ($Edit) {
        $role = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ControlTypeProperty,
            [Windows.Automation.ControlType]::Edit)
        $match = [Windows.Automation.AndCondition]::new($name,$role)
    } else {
        $value = [Windows.Automation.PropertyCondition]::new([Windows.Automation.ValuePattern]::ValueProperty, $label)
        $match = [Windows.Automation.OrCondition]::new($name,$value)
    }
    [Windows.Automation.AutomationElement]::FromHandle($windowHandle).FindAll($descendants,$match)
}

function Limit-Field([string]$label) {
    $fields = @(Limit-Elements $label -Edit)
    if ($fields.Count -gt 1) { throw "Duplicate $label editors" }
    if ($fields.Count -eq 1) { $fields[0] }
}

function Limit-Text([string]$label) {
    $field = Limit-Field $label
    if ($field) { $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value }
}

function Wait-LimitText([string]$down, [string]$up, [bool]$canSave) {
    $null = Wait-Until "download '$down', upload '$up', save enabled=$canSave" {
        $save = Named 'Guardar'
        $save -and $save.Current.IsEnabled -eq $canSave -and (Limit-Text 'Bajada') -ceq $down -and
            (Limit-Text 'Subida') -ceq $up
    }
}

function Wait-ProfilePreview([int]$cells) {
    $null = Wait-Until "$cells individual caps inherit the active profile" {
        @(Limit-Elements 'Según perfil').Count -eq $cells -and
            (Named 'Quitar límites').Current.IsEnabled -eq ($cells -lt 4)
    }
}

function Read-LimitSession([string]$stage) {
    Mark-Phase "Checking saved bytes per second and pause state by hash ($stage)"
    [IO.File]::WriteAllText((Join-Path $Work "$stage.request"), '')
    $null = Wait-Until "confirmed saved rates for $stage" { Test-Path -LiteralPath (Join-Path $Work "$stage.checked") }
}

function Save-Limits([string]$suffix, [switch]$Menu) {
    if (-not $Capture) { return }
    if ($Menu) {
        # AccessKit can expose the popup while PrintWindow still returns the
        # previous transfer row. Require ink across both halves of the command.
        $outer = [SmokeWindow+Rect]::new()
        if (-not [SmokeWindow]::GetWindowRect($windowHandle,[ref]$outer)) { throw 'Missing menu window' }
        $image = Wait-Until 'painted group limits menu entry' {
            $bounds = (Named 'Límites de velocidad…').Current.BoundingRectangle
            if (-not $bounds -or $bounds.IsEmpty) { return }
            $area = [Drawing.Rectangle]::new([int]$bounds.Left - $outer.Left,[int]$bounds.Top - $outer.Top,
                [int]($bounds.Width / 2),[int]$bounds.Height)
            $frame = Get-WindowBitmap -IncludeCaption
            try {
                $fill = $frame.GetPixel($area.Left + 2, $area.Top + 2)
                $left = Get-TextBaseline $frame $area $fill
                $area.Offset($area.Width,0)
                $right = Get-TextBaseline $frame $area $fill
                if ([Math]::Abs($left - $right) -le 1) { return $frame }
            } catch {
                if ($_.Exception.Message -notlike 'No readable text*') { $frame.Dispose(); throw }
            }
            $frame.Dispose()
        }
    } else { $image = Get-WindowBitmap -IncludeCaption }
    try { $image.Save((Join-Path $Work "limits$suffix.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $image.Dispose() }
}

function Open-GroupLimits([switch]$Keyboard) {
    Select-Group $names[0] $names[3] 17
    $menuVisible = { @(Limit-Elements 'Pausar selección').Count -ge 2 }
    if ($Keyboard) {
        # Focus may precede activation on a private desktop. Check whether
        # the menu already opened before sending another Shift+F10.
        Invoke-Modified 16 -Activate {
            $null = Wait-Until 'selected transfers keyboard menu' {
                if (& $menuVisible) { return $true }
                $row = Transfer-Row $names[3]
                if (-not $row.Current.HasKeyboardFocus) { $row.SetFocus(); return }
                [TrackerText]::Press($windowHandle,0x79)
                Start-Sleep -Milliseconds 250
                & $menuVisible
            }
        }
    } else {
        # The file inspector also contains Delta's title. Click Atlas, whose
        # only occurrence is in the selected transfer list.
        Open-RowContextMenuAtRight $names[0]
        $null = Wait-Until 'selected transfers context menu' $menuVisible
    }
    $suffix = if ($Keyboard) { '-keyboard' } else { '-menu' }
    if (-not (Named 'Límites de velocidad…')) {
        Save-Limits $suffix
        throw 'The group menu has no speed limit command'
    }
    Save-Limits $suffix -Menu
    Invoke-Button 'Límites de velocidad…'
    Wait-LimitText '' '' $false
    $null = Wait-Until 'initial group download focus' { (Limit-Field 'Bajada').Current.HasKeyboardFocus }
}

function Select-LimitDraft([string]$label) {
    (Limit-Field $label).SetFocus()
    $null = Wait-Until "$label receives keyboard focus" { (Limit-Field $label).Current.HasKeyboardFocus }
    Invoke-Modified 17 {
        [SelectionModifier]::ModifierEvent($windowHandle,65,$true)
        [SelectionModifier]::ModifierEvent($windowHandle,65,$false)
        Start-Sleep -Milliseconds 120
    }
}

function Set-LimitDraft([string]$label, [string]$text) {
    Select-LimitDraft $label
    if ($text) { [TrackerText]::Type($windowHandle,$text) }
    else { [TrackerText]::Press($windowHandle,8) }
    $null = Wait-Until "$label text '$text'" { (Limit-Text $label) -ceq $text }
}

function Check-RateInput {
    Set-LimitDraft 'Bajada' '97656'
    # The illegal final 3 would reach 976563. A valid 2 and a subsequent
    # deletion probe the processed edit, not an old UI Automation snapshot.
    foreach ($text in 'x','3','2') { [TrackerText]::Type($windowHandle,$text) }
    Wait-LimitText '976562' '' $true
    [TrackerText]::Type($windowHandle,'1')
    [TrackerText]::Press($windowHandle,8)
    Wait-LimitText '97656' '' $true
    Set-LimitDraft 'Bajada' ''
    Wait-LimitText '' '' $false
    Set-LimitDraft 'Subida' '17'
    # A rejected edit must leave the entire selection intact. The next
    # accepted character replaces both digits rather than appending to them.
    Select-LimitDraft 'Subida'
    [TrackerText]::Type($windowHandle,'x')
    Wait-LimitText '' '17' $true
    [TrackerText]::Type($windowHandle,'3')
    Wait-LimitText '' '3' $true
    Set-LimitDraft 'Subida' ''
    Wait-LimitText '' '' $false
}

function Close-GroupLimits([string]$button, [string]$stage) {
    Invoke-Button $button
    $script:windowHandle = $manager
    $null = Wait-Until 'closed group limits, selection retained' {
        [SmokeWindow]::FindTitle($app.Id, $editorTitle) -eq [IntPtr]::Zero -and
            -not (Limit-Field 'Bajada') -and (Named '2 transferencias seleccionadas')
    }
    foreach ($name in $names[0],$names[3]) {
        $row = Transfer-Row $name
        if ($row.GetCurrentPropertyValue([Windows.Automation.TogglePattern]::ToggleStateProperty) -ne
            [Windows.Automation.ToggleState]::On) { throw "Lost group member $name" }
    }
    if ($stage -eq 'cancelled') {
        $origin = if ($Limits -eq 'light') { $names[3] } else { $names[0] }
        try { $null = Wait-Until "focus returns to $origin after Cancel" { (Transfer-Row $origin).Current.HasKeyboardFocus } 5 }
        catch { $layoutProblems.Add($_.Exception.Message) }
    }
    Read-LimitSession $stage
}

function Preview-Cell([string]$label, [double]$left, [double]$top) {
    foreach ($item in (Limit-Elements $label)) {
        $cell = $item.Current.BoundingRectangle
        if ($cell.Left -ge $left -and $cell.Top -ge $top -and $cell.Bottom -lt $save.Top -and
            $cell.Right -le $up.Right -and $cell.Width -gt 0) { return $cell }
    }
    throw "Missing preview cell '$label' in $view below $top"
}

function Preview-Baseline($cell) {
    $area = [Drawing.Rectangle]::new([int]$cell.Left - $outer.Left, [int]$cell.Top - $outer.Top,
        [int]$cell.Width, [int]$cell.Height)
    Get-TextBaseline $picture $area ($picture.GetPixel($area.Left - 3, [int]($area.Top + $area.Height / 2)))
}

function Measure-GroupLimits([string]$view) {
    Mark-Phase "Checking both fields and the full preview in $view"
    try { Check-LimitsLayout $view }
    catch {
        # Keep exercising persistence and the other windows after a visual
        # regression. Report all measured discrepancies at the end.
        $layoutProblems.Add("$view $($_.Exception.Message)")
        Save-Limits "-$view"
    }
}

function Check-LimitsLayout([string]$view) {
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle,[ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle,[ref]$client)) { throw 'Missing limits window' }
    $down = (Limit-Field 'Bajada').Current.BoundingRectangle
    $up = (Limit-Field 'Subida').Current.BoundingRectangle
    $save = (Named 'Guardar').Current.BoundingRectangle
    $cancel = (Named 'Cancelar').Current.BoundingRectangle
    $reset = (Named 'Quitar límites').Current.BoundingRectangle
    $help = (Named $limitHelp).Current.BoundingRectangle
    foreach ($direction in 'Bajada','Subida') {
        if ((Get-UiDescription $windowHandle $direction -Focusable) -cne 'KiB/s · Sin cambios') {
            throw "Missing blank-value hint or unit on the $direction field"
        }
    }
    $scale = $down.Height / 32
    foreach ($item in $down,$up,$save,$cancel,$reset,$help) {
        if (-not $item -or $item.IsEmpty -or $item.Width -le 0 -or $item.Top -lt $outer.Top -or
            $item.Bottom -gt $outer.Bottom -or $item.Left -lt $outer.Left -or $item.Right -gt $outer.Right) {
            throw "Clipped $view bounds $item"
        }
    }
    if ([Math]::Abs($down.Top - $up.Top) -gt 1 -or [Math]::Abs($down.Width - $up.Width) -gt 1 -or
        [Math]::Abs($down.Height - $up.Height) -gt 1 -or $up.Left - $down.Right -lt 8 * $scale -or
        $help.Top - $down.Bottom -lt 4 * $scale -or $cancel.Left - $reset.Right -lt 6 * $scale -or
        $save.Left - $cancel.Right -lt 6 * $scale) { throw "Inconsistent $view field or footer spacing" }
    foreach ($target in $cancel,$reset,$save) {
        if ([Math]::Abs($target.Height - $down.Height) -gt 1 -or [Math]::Abs($target.Top - $save.Top) -gt 1) {
            throw "Footer button $target does not align with the other $view controls"
        }
    }
    $placement = @($down,$up,$reset,$cancel,$save) -join '|'
    if ($view -eq 'compact') { $script:compactPlacement = $placement }
    if ($view -eq 'edited' -and $placement -cne $script:compactPlacement) {
        throw 'Editing a limit moved a field or a footer action'
    }
    $atlas = @('32813 B/s','997 B/s')
    $delta = @('64 KiB/s','15 KiB/s')
    if ($view -eq 'edited') {
        if ($Limits -eq 'light') { $atlas[0] = $delta[0] = '72 KiB/s' }
        else { $atlas[1] = $delta[1] = '23 KiB/s' }
    }
    $start = $help.Bottom
    $columns = $null
    $rows = foreach ($row in @('2 transferencias','Bajada','Subida'),
                             @($names[0],$atlas[0],$atlas[1]), @($names[3],$delta[0],$delta[1]),
                             @('Perfil normal','Sin límite','Sin límite')) {
        $name = Preview-Cell $row[0] $down.Left $start
        $download = Preview-Cell $row[1] $name.Right $start
        $upload = Preview-Cell $row[2] $download.Right $start
        $x = @($name.Left,$download.Left,$upload.Left)
        if ($columns -and ($columns -join ',') -ne ($x -join ',')) { throw "Misaligned preview cells in $view $row" }
        $columns = $x
        $start = $name.Bottom
        ,@($name,$download,$upload)
    }
    if ($save.Top - $start -lt 8 * $scale) { throw 'The profile summary touches the action footer' }
    $picture = Get-WindowBitmap -IncludeCaption
    try {
        if ($Capture) {
            $file = if ($view -eq 'attached') { 'limits.png' } else { "limits-$view.png" }
            $picture.Save((Join-Path $Work $file), [Drawing.Imaging.ImageFormat]::Png)
        }
        $lines = foreach ($cells in $rows) {
            $ys = @($cells | ForEach-Object { Preview-Baseline $_ })
            $range = $ys | Measure-Object -Minimum -Maximum
            if ($range.Maximum - $range.Minimum -gt 1) { throw "Uneven $view preview baselines $ys" }
            ,$ys
        }
        $fieldLines = foreach ($field in $down,$up) {
            # Sample inside the fill, clear of the focus ring and text caret.
            $area = [Drawing.Rectangle]::new([int]$field.Left - $outer.Left, [int]$field.Top - $outer.Top,
                [int]$field.Width, [int]$field.Height)
            $area.Inflate(-5,-4)
            $fill = $picture.GetPixel($area.Left + 1,[int]($area.Top + $area.Height / 2))
            $edge = $area.Right - [int](42 * $scale)
            $text = [Drawing.Rectangle]::FromLTRB($area.Left,$area.Top,$edge,$area.Bottom)
            $unit = [Drawing.Rectangle]::FromLTRB($edge,$area.Top,$area.Right,$area.Bottom)
            Get-TextBaseline $picture $text $fill
            Get-TextBaseline $picture $unit $fill
        }
        $range = $fieldLines | Measure-Object -Minimum -Maximum
        if ($range.Maximum - $range.Minimum -gt 1) {
            $layoutProblems.Add("$view rate field and unit baselines differ ($fieldLines)")
        }
        [ordered]@{view=$view; width=$client.Right; height=$client.Bottom; fieldHeight=$down.Height
            gap=$up.Left - $down.Right; footerGap=$save.Top - $start; baselines=$lines; fieldBaselines=$fieldLines
            columns=@($columns | ForEach-Object { $_ - $outer.Left })} |
            ConvertTo-Json -Depth 4 -Compress | Add-Content -LiteralPath (Join-Path $Work 'limits-layout.jsonl') -Encoding UTF8
    } finally { $picture.Dispose() }
}

function Check-FailedGroupSave {
    Mark-Phase 'Refusing one staged session replacement in the private fixture'
    $outer = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle,[ref]$outer)) { throw 'Missing compact editor' }
    $actions = [ordered]@{}
    foreach ($name in 'Quitar límites','Cancelar','Guardar') {
        $actions[$name] = (Named $name).Current.BoundingRectangle
    }
    $help = (Named $limitHelp).Current.BoundingRectangle
    $picture = Get-WindowBitmap -IncludeCaption
    try { $helpLine = Preview-Baseline $help } finally { $picture.Dispose() }
    $session = Join-Path $Work 'profile/session/session.json'
    $blocker = "$session.tmp"
    $before = [Convert]::ToBase64String([IO.File]::ReadAllBytes($session))
    # New-Item must fail if the application already has a staged file. Remove
    # only this new, empty directory before submitting the same draft again.
    $null = New-Item -ItemType Directory -Path $blocker -ErrorAction Stop
    try {
        Invoke-Button 'Guardar'
        $errorLabel = Wait-Until 'an actionable speed limit save failure' { Named 'No se pudieron guardar los límites' }
        if ($Limits -eq 'light') { Wait-LimitText '72' '' $true } else { Wait-LimitText '' '23' $true }
        Read-LimitSession 'failed'
        if ([Convert]::ToBase64String([IO.File]::ReadAllBytes($session)) -cne $before) {
            throw 'Failed save altered session.json'
        }
        Save-Limits '-retry'
        foreach ($name in $actions.Keys) {
            $new = (Named $name).Current.BoundingRectangle
            if ($new -ne $actions[$name]) {
                $layoutProblems.Add("The save failure moved $name from $($actions[$name]) to $new")
            }
        }
        $notice = $errorLabel.Current.BoundingRectangle
        $picture = Get-WindowBitmap -IncludeCaption
        try {
            if ($notice.IsEmpty -or $notice.Top -lt $help.Top - 1 -or $notice.Bottom -gt $help.Bottom + 1 -or
                $notice.Right -gt $outer.Right -or $notice.Left -lt $outer.Left) {
                $layoutProblems.Add("Save error $notice must replace the help at $help")
            } else {
                $errorLine = Preview-Baseline $notice
                if ([Math]::Abs($errorLine - $helpLine) -gt 1) {
                    $layoutProblems.Add("Missing painted error on the help baseline ($errorLine vs $helpLine)")
                }
                [ordered]@{view='retry'; helpBaseline=$helpLine; errorBaseline=$errorLine;
                    actions=@($actions.Values | ForEach-Object { $_.ToString() })} |
                    ConvertTo-Json -Compress | Add-Content -LiteralPath (Join-Path $Work 'limits-layout.jsonl') -Encoding UTF8
            }
        } finally { $picture.Dispose() }
    } finally { [IO.Directory]::Delete($blocker) }
    Mark-Phase 'Retrying the original draft without touching either input'
}

function Check-GroupLimits {
    $layoutProblems = [Collections.Generic.List[string]]::new()
    $manager = $windowHandle
    Mark-Phase 'Selecting the first and last transfers with different individual limits'
    Open-GroupLimits -Keyboard:($Limits -eq 'light')
    Measure-GroupLimits 'attached'
    Check-RateInput
    Invoke-Button 'Quitar límites'
    Wait-LimitText '0' '0' $true
    Wait-ProfilePreview 4
    Save-Limits '-cancel'
    Close-GroupLimits 'Cancelar' 'cancelled'

    Mark-Phase 'Opening the same group in its own native window'
    Open-GroupLimits -Keyboard:($Limits -ne 'light')
    Invoke-Button 'Separar diálogo en una ventana'
    $script:windowHandle = Wait-Until 'detached group limits' {
        $editor = [SmokeWindow]::FindTitle($app.Id,$editorTitle)
        if ($editor -ne [IntPtr]::Zero -and $editor -ne $manager) { $editor }
    }
    Wait-LimitText '' '' $false
    Measure-GroupLimits 'detached'
    $min = [SmokeWindow]::MinimumTrackSize($windowHandle)
    if (-not [SmokeWindow]::MoveWindow($windowHandle,36,32,$min.X,$min.Y,$true)) { throw 'Minimum group window resize failed' }
    $null = Wait-Until 'reflowed controls' {
        $frame = [SmokeWindow+Rect]::new()
        [SmokeWindow]::GetWindowRect($windowHandle,[ref]$frame) -and
            $frame.Right - $frame.Left -eq $min.X -and (Named 'Guardar').Current.BoundingRectangle.Right -lt $frame.Right
    }
    Measure-GroupLimits 'compact'
    if ($Limits -eq 'light') {
        Set-LimitDraft 'Bajada' '72'
        Wait-LimitText '72' '' $true
    } else {
        Set-LimitDraft 'Subida' '23'
        Wait-LimitText '' '23' $true
    }
    Measure-GroupLimits 'edited'
    if ($RetrySave) { Check-FailedGroupSave }
    Close-GroupLimits 'Guardar' 'saved'

    Close-TestLibrary
    Open-TestLibrary
    $manager = $windowHandle
    Read-LimitSession 'reopened'
    Open-GroupLimits -Keyboard
    if ($Limits -eq 'light') { Set-LimitDraft 'Subida' '0'; Wait-LimitText '' '0' $true }
    else { Set-LimitDraft 'Bajada' '0'; Wait-LimitText '0' '' $true }
    Wait-ProfilePreview 2
    Save-Limits '-profile'
    Close-GroupLimits 'Guardar' 'profile'
    Open-GroupLimits
    Invoke-Button 'Quitar límites'
    Wait-LimitText '0' '0' $true
    Wait-ProfilePreview 4
    Close-GroupLimits 'Guardar' 'reset'
    Close-TestLibrary
    Open-TestLibrary
    Read-LimitSession 'restarted'
    if ($layoutProblems.Count) { throw ($layoutProblems -join [Environment]::NewLine) }
}
