# The same bitmap supplies the evidence and the coordinates tested below.
function Button-PaintBounds($frame, [Drawing.Rectangle]$rect) {
    $fill = $frame.GetPixel($rect.Left + 7, $rect.Top + 5).ToArgb()
    $xLine = $rect.Left + 7
    $yLine = $rect.Top + 5
    $xs = @($rect.Left..($rect.Right - 1) | Where-Object { $frame.GetPixel($_, $yLine).ToArgb() -eq $fill })
    $ys = @($rect.Top..($rect.Bottom - 1) | Where-Object { $frame.GetPixel($xLine, $_).ToArgb() -eq $fill })
    if ($xs.Count -lt 40 -or $ys.Count -lt 22) { throw "No painted button inside $rect" }
    @($xs[0], $ys[0], ($xs[-1] + 1), ($ys[-1] + 1))
}

function Text-Metrics($frame, [Drawing.Rectangle]$rect, [switch]$CheckColor) {
    $back = $frame.GetPixel($rect.Left - 1, [int]($rect.Top + $rect.Height / 2))
    $base = Get-TextBaseline $frame $rect $back
    $oxide = 0
    if ($CheckColor) {
        for ($y = $rect.Top; $y -lt $rect.Bottom; $y++) {
            for ($x = $rect.Left; $x -lt $rect.Right; $x++) {
                $p = $frame.GetPixel($x, $y)
                if ($p.R - $p.G -ge 20 -and $p.R - $p.B -ge 24) { $oxide++ }
            }
        }
    }
    @{ left = $rect.Left; top = $rect.Top; right = $rect.Right; bottom = $rect.Bottom; baseline = $base; oxide = $oxide }
}

function First-LetterX($frame, [Drawing.Rectangle]$rect, [switch]$Radio) {
    # A focused radio can paint its outline outside the UI Automation target.
    $back = $frame.GetPixel([Math]::Max(0, $rect.Left - 6), [int]($rect.Top + $rect.Height / 2))
    # Exclude the radio circle. Limit the scan vertically to the face of the
    # text so a keyboard outline cannot be mistaken for its first letter.
    $left = $rect.Left
    if ($Radio) { $left += [int][Math]::Floor($rect.Height * 0.9) }
    for ($x = $left; $x -lt [Math]::Min($rect.Right, $left + 36); $x++) {
        $visible = 0
        for ($y = $rect.Top + 2; $y -lt $rect.Bottom - 2; $y++) {
            $p = $frame.GetPixel($x, $y)
            if ([Math]::Abs($p.R - $back.R) -ge 48 -or [Math]::Abs($p.G - $back.G) -ge 48 -or
                [Math]::Abs($p.B - $back.B) -ge 48) { $visible++ }
        }
        if ($visible -ge 2) { return $x }
    }
    throw "No legible first letter in $rect"
}

function Read-RemovalFrame([string]$view, [string]$state, $entries, $issues) {
    $deleting = $state -eq 'delete'
    $primary = if ($deleting) { SelectionLabel 'Eliminar archivos' } else { SelectionLabel 'Quitar' }
    $keep = SelectionLabel 'Quitar de la biblioteca y conservar archivos'
    $delete = SelectionLabel 'Eliminar también los archivos del disco'
    $cancel = SelectionLabel 'Cancelar'
    $retainHelp = SelectionLabel 'Los archivos permanecerán en su carpeta actual.'
    $deleteHelp = SelectionLabel 'Los archivos se eliminarán de forma permanente.'
    $scope = if ($deleting) { $deleteHelp } else { $retainHelp }
    $stale = if ($deleting) { $retainHelp } else { $deleteHelp }
    $total = if ($entries.Count -eq 1) { $entries[0].usage } else { $removal.total }
    [void](Wait-Until "$view $state inventory and radio selection" {
        $pattern = [Windows.Automation.SelectionItemPattern]::Pattern
        $safe = Named $keep -Actionable
        $danger = Named $delete -Actionable
        $safe -and $danger -and $danger.Current.IsEnabled -and (Named $cancel -Actionable) -and
            $safe.GetCurrentPattern($pattern).Current.IsSelected -ne $deleting -and
            $danger.GetCurrentPattern($pattern).Current.IsSelected -eq $deleting -and (Named $total)
    })
    Start-Sleep -Milliseconds 350
    if ($state -eq 'keep') {
        foreach ($radio in $keep, $delete) {
            $help = if ($radio -ceq $keep) { $retainHelp } else { $deleteHelp }
            if ((Get-UiDescription $windowHandle $radio) -cne $help) {
                $issues.Add("$view does not describe the result of '$radio' to Windows UI Automation")
            }
        }
    }
    $origin = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$origin)) { throw "Closed $view" }
    $byText = [Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
    foreach ($node in (Controls)) {
        $label = Label $node
        if ($label) { $byText[$label] = $node }
    }
    $radio = if ($deleting) { $delete } else { $keep }
    $roles = [ordered]@{ cancel = $cancel; confirm = $primary; radio = $radio; scope = $scope; total = $total }
    foreach ($entry in $entries) {
        $roles["name $($entry.name)"] = $entry.name
        $roles["folder $($entry.name)"] = $entry.folder
        if ($entries.Count -gt 1) { $roles["size $($entry.name)"] = $entry.usage }
    }
    $frame = Get-WindowBitmap -IncludeCaption
    $parts = [ordered]@{}
    $metrics = [ordered]@{}
    $anchors = @{}
    try {
        if ($Capture) { $frame.Save((Join-Path $Work "layout-$view-$state.png"), [Drawing.Imaging.ImageFormat]::Png) }
        if ($byText.ContainsKey($stale)) {
            $issues.Add("$view $state exposes the message for the other action")
        }
        foreach ($role in $roles.Keys) {
            $node = $byText[$roles[$role]]
            if (-not $node) { $issues.Add("$view $state lacks $role ($($roles[$role]))"); continue }
            $b = $node.Current.BoundingRectangle
            $rect = [Drawing.Rectangle]::FromLTRB([int][Math]::Floor($b.Left) - $origin.Left,
                [int][Math]::Floor($b.Top) - $origin.Top, [int][Math]::Ceiling($b.Right) - $origin.Left,
                [int][Math]::Ceiling($b.Bottom) - $origin.Top)
            if ($rect.Width -le 0 -or $rect.Height -le 0 -or $rect.Left -lt 1 -or $rect.Right -gt $frame.Width -or
                $rect.Top -lt 1 -or $rect.Bottom -gt $frame.Height) { throw "Clipped $role in $view $state ($rect)" }
            if ($role -in 'confirm', 'cancel') {
                $parts[$role] = @($rect.Left, $rect.Top, $rect.Right, $rect.Bottom)
                $parts["$role fill"] = @(Button-PaintBounds $frame $rect)
            } elseif ($role -eq 'radio') {
                $anchors.radio = First-LetterX $frame $rect -Radio
            } else {
                $text = Text-Metrics $frame $rect -CheckColor:($role -eq 'scope')
                $metrics[$role] = $text
                # The warning and the neutral explanation have different lengths.
                $parts[$role] = if ($role -eq 'scope') { @($text.left, $text.baseline) }
                                else { @($text.left, $text.top, $text.right, $text.bottom, $text.baseline) }
                if ($role -eq 'scope' -and ($text.oxide -ge 8) -ne $deleting) {
                    $issues.Add("$view $state paints the wrong emphasis for its explanation ($($text.oxide) oxide pixels)")
                }
                if ($role -eq 'scope') { $anchors.scope = First-LetterX $frame $rect }
            }
        }
        if ($anchors.ContainsKey('scope') -and [Math]::Abs($anchors.scope - $anchors.radio) -gt 2) {
            $issues.Add("$view $state paints the explanation at x=$($anchors.scope) and the selected option at x=$($anchors.radio)")
        }
        if ($parts.cancel[2] -ge $parts.confirm[0] -or [Math]::Abs($parts.cancel[1] - $parts.confirm[1]) -gt 1) {
            $issues.Add("$view $state footer actions overlap or sit at different heights")
        }
        $record = @{ view = $view; state = $state; language = $RemovalLayout; theme = $removal.theme
            geometry = $parts; text = $metrics; firstLetter = $anchors }
        ($record | ConvertTo-Json -Depth 6 -Compress) | Add-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'layout.jsonl')
    } finally { $frame.Dispose() }
    return $parts
}

function Check-RemovalChoices([string]$view, $entries, $issues) {
    Mark-Phase "measure $view in $RemovalLayout ($($removal.theme))"
    $initial = Read-RemovalFrame $view 'keep' $entries $issues
    foreach ($state in 'delete', 'restored') {
        $radio = if ($state -eq 'delete') { 'Eliminar también los archivos del disco' }
                 else { 'Quitar de la biblioteca y conservar archivos' }
        Invoke-Button (SelectionLabel $radio)
        $now = Read-RemovalFrame $view $state $entries $issues
        foreach ($part in $initial.Keys) {
            if (-not $now.Contains($part)) { continue }
            for ($i = 0; $i -lt $initial[$part].Count; $i++) {
                if ([Math]::Abs($now[$part][$i] - $initial[$part][$i]) -gt 1) {
                    $issues.Add("$view $state moved $part from [$($initial[$part] -join ',')] to [$($now[$part] -join ',')]")
                    break
                }
            }
        }
    }
}

function Check-RemovalLayout {
    $issues = [Collections.Generic.List[string]]::new()
    $manager = $windowHandle
    foreach ($count in 1, 2) {
        if ($count -eq 1) {
            $kind = 'single'
            $entries = @($removal.inventory[0])
            Start-Range $entries[0].name
            Invoke-Button (SelectionLabel 'Quitar')
            $title = "$(SelectionLabel 'Quitar transferencia') · $($entries[0].name) · RustTorrent"
        } else {
            $kind = 'group'
            $entries = @($removal.inventory)
            Select-Group $names[0] $names[3] 17
            Invoke-Button (SelectionLabel 'Quitar transferencias…')
            $title = "$(SelectionLabel 'Quitar transferencias') · RustTorrent"
        }
        Check-RemovalChoices "$kind-attached" $entries $issues
        Detach-Removal 350 $title
        Check-RemovalChoices "$kind-detached" $entries $issues
        Invoke-Button (SelectionLabel 'Cancelar')
        $script:windowHandle = $manager
        [void](Wait-Until 'confirmation closed' { [SmokeWindow]::FindTitle($app.Id, $title) -eq [IntPtr]::Zero })
    }
    if ($issues.Count) { throw ($issues -join [Environment]::NewLine) }
}
