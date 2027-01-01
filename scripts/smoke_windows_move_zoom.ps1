# Exercise egui's zoom keys on the disposable library window. Windows' display DPI stays unchanged.
. (Join-Path $PSScriptRoot 'smoke_windows_transfer_rows.ps1')

function Test-MoveZoom([string]$summaryText) {
    $searchName = 'Buscar en los archivos'
    $baseHeight = (Named $searchName).Current.BoundingRectangle.Height
    $window = Move-ReviewRect
    $width = $window.Right - $window.Left
    $height = $window.Bottom - $window.Top
    # Preserve logical space for the entire attached editor even at double size.
    [void][SmokeWindow]::MoveWindow($windowHandle, 0, 0, [Math]::Max(1600, $width), [Math]::Max(960, $height), $true)
    try {
        # The preceding sort command leaves keyboard focus on the selector. Measure its
        # resting fill at each zoom level, clear of the outline and pointer highlight.
        (Named $searchName).SetFocus()
        [void][SmokeWindow]::PostMessage($windowHandle, 0x0200, [IntPtr]::Zero, [IntPtr]0x00020002)
        $null = Wait-Until 'focus in the empty inventory search' {
            (Named $searchName).Current.HasKeyboardFocus -and (Named $summaryText)
        }
        for ($step = 1; $step -le 10; $step++) {
            $expectedHeight = $baseHeight * (1 + $step / 10.0)
            Invoke-Modified 17 {
                [SelectionModifier]::ModifierEvent($windowHandle, 0x6b, $true) # Ctrl + keypad plus
                try {
                    $null = Wait-Until "the search field scales to $expectedHeight physical pixels" {
                        [Math]::Abs((Named $searchName).Current.BoundingRectangle.Height - $expectedHeight) -le 1
                    }
                } finally { [SelectionModifier]::ModifierEvent($windowHandle, 0x6b, $false) }
            }
            if ($step -in 2, 5, 10) {
                Confirm-MoveTextBaseline $summaryText -captureName "zoom-$(100 + 10 * $step)"
            }
        }
    } finally {
        Invoke-Modified 17 {
            [SelectionModifier]::ModifierEvent($windowHandle, 0x30, $true) # Ctrl + 0
            try {
                $null = Wait-Until 'original scale after resetting application zoom' {
                    [Math]::Abs((Named $searchName).Current.BoundingRectangle.Height - $baseHeight) -le 1
                }
            } finally { [SelectionModifier]::ModifierEvent($windowHandle, 0x30, $false) }
        }
        [void][SmokeWindow]::MoveWindow($windowHandle, $window.Left, $window.Top, $width, $height, $true)
    }
}
