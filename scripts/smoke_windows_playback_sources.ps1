# Two loopback peers have different answers for the piece behind a paused seek.
param([string]$Application, [string]$Work, [switch]$Capture, [switch]$Opening)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_transport.ps1')
. (Join-Path $PSScriptRoot 'smoke_windows_player_storage.ps1')
$case = Get-Content -LiteralPath (Join-Path $Work 'case.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$labels = $case.labels
$waiting = $labels.waiting
$unavailable = $labels.unavailable
$offered = $labels.offered
$action = $labels.action
$captureFrames = $Capture
$app = $null
$windowHandle = [IntPtr]::Zero
$result = 1

function Get-SceneFingerprint($image, [Drawing.Rectangle]$hint) {
    $rect = [Drawing.Rectangle]::new(0, 0, $image.Width, $image.Height)
    $format = [Drawing.Imaging.PixelFormat]::Format32bppArgb
    $data = $image.LockBits($rect, [Drawing.Imaging.ImageLockMode]::ReadOnly, $format)
    try {
        $pixels = [byte[]]::new($data.Stride * $rect.Height)
        [Runtime.InteropServices.Marshal]::Copy($data.Scan0, $pixels, 0, $pixels.Length)
        $hash = [Security.Cryptography.SHA256]::Create()
        try {
            $complete = [Convert]::ToBase64String($hash.ComputeHash($pixels))
            # Only the text on this line changes. The top and bottom edges of the
            # notice, both control bars and the paused chart must stay pixel-identical.
            for ($y = $hint.Top; $y -lt $hint.Bottom; $y++) {
                [Array]::Clear($pixels, $y * $data.Stride + 4 * $hint.Left, 4 * $hint.Width)
            }
            return @{complete=$complete; outside=[Convert]::ToBase64String($hash.ComputeHash($pixels))}
        } finally { $hash.Dispose() }
    } finally { $image.UnlockBits($data) }
}

function Check-Notice($detail, $captureName) {
    $null = Wait-Until 'the recovery action and timeline settle after the player changes size or scene' {
        $button = (Named $action).Current.BoundingRectangle
        $timeline = (Named $labels.position).Current.BoundingRectangle
        $button -and $timeline -and $button.Bottom -le $timeline.Top - 4
    }
    $bounds = @{}
    foreach ($label in $waiting, $detail, $labels.seek, $action, $labels.viewTrackers, $labels.position) {
        $node = Named $label
        if (-not $node) { throw "Missing '$label' in the player" }
        $bounds[$label] = $node.Current.BoundingRectangle
        if ($bounds[$label].IsEmpty) { throw "No visible bounds for '$label'" }
    }
    $back = (Controls) | Where-Object { $_.Current.Name -match $labels.backPattern } | Select-Object -First 1
    if (-not $back) { throw 'The source notice displaced the return-to-scene action' }
    $b = $back.Current.BoundingRectangle
    $title = $bounds[$waiting]
    $hint = $bounds[$detail]
    $target = $bounds[$labels.seek]
    $button = $bounds[$action]
    $trackers = $bounds[$labels.viewTrackers]
    if ($title.Bottom -gt $hint.Top + 1 -or $hint.Bottom -gt $target.Top + 1 -or
        $target.Bottom -ge $button.Top -or [Math]::Abs($button.Top - $b.Top) -gt 1 -or
        $button.Right + 4 -gt $trackers.Left -or $trackers.Right + 4 -gt $b.Left -or
        [Math]::Abs($button.Top - $trackers.Top) -gt 1 -or $button.Bottom -gt $bounds[$labels.position].Top - 4) {
        throw "Notice, recovery actions or timeline overlap: $title / $hint / $target / $button / $b"
    }
    Save-StorageFrame $captureName
    if ($captureName -like '*-compact.png') {
        $origin = [SmokeWindow+Point]::new()
        if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Cannot locate the waiting player' }
        $top = [int][Math]::Floor($hint.Top - $origin.Y)
        $bottom = [int][Math]::Ceiling($hint.Bottom - $origin.Y)
        $left = [int][Math]::Floor($hint.Left - $origin.X)
        $right = [int][Math]::Ceiling($hint.Right - $origin.X)
        $area = [Drawing.Rectangle]::FromLTRB($left, $top, $right, $bottom)
        # Glyph antialiasing can paint one physical pixel past the UIA layout box.
        $area.Inflate(1, 1)
        if ($captureName -eq 'waiting-compact.png') {
            $image = Get-WindowBitmap
            $script:waitingHint = $area
            try {
                $script:withoutSource = Get-SceneFingerprint $image $waitingHint
                if ($Capture) { $image.Save((Join-Path $Work $captureName), [Drawing.Imaging.ImageFormat]::Png) }
            } finally { $image.Dispose() }
        } else {
            if (-not $waitingHint.Contains($area)) { throw 'The shorter source explanation moved outside the original text line' }
            $null = Wait-Until "the announcement changes only the text in $waitingHint on the paused picture" {
                $image = Get-WindowBitmap
                try {
                    $withSource = Get-SceneFingerprint $image $waitingHint
                    if ($withoutSource.complete -eq $withSource.complete -or $withoutSource.outside -ne $withSource.outside) { return $false }
                    if ($Capture) { $image.Save((Join-Path $Work $captureName), [Drawing.Imaging.ImageFormat]::Png) }
                    return $true
                } finally { $image.Dispose() }
            }
        }
    }
}

function Peer-Rows {
    $rows = @{}
    $prefix = [regex]::Escape($labels.address + ' 127.0.0.1:')
    foreach ($node in (Controls)) {
        if ($node.Current.Name -match "^$prefix(\d+),") { $rows[[int]$matches[1]] = $node.Current.Name }
    }
    return $rows
}

function Normal-FilterRestored {
    $field = Named $labels.peerSearch
    if (-not $field) { return $false }
    $value = $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value
    $rows = Peer-Rows
    $value -eq [string]$case.elsewherePort -and $rows.Count -eq 1 -and $rows.ContainsKey([int]$case.elsewherePort)
}

function Piece-RowsMatch([string]$offerState, [switch]$Only) {
    if (-not (Named $pieceTitle) -or -not (Named $labels.only) -or -not (Named $labels.sortPiece)) { return $false }
    $rows = Peer-Rows
    if ($Only -and -not $offerState) { return $rows.Count -eq 0 }
    $offer = $rows[[int]$case.port]
    if (-not $offer -or -not $offer.Contains("$($labels.pieceColumn) $offerState")) { return $false }
    if ($Only) { return $rows.Count -eq 1 }
    $other = $rows[[int]$case.elsewherePort]
    $other -and $rows.Count -eq 2 -and $other.Contains("$($labels.pieceColumn) $($labels.no)")
}

function Wait-TrackerInspector {
    $null = Wait-Until 'the manager displays the tracker address and editor for this film' {
        (Named 'Cuaderno de rodaje') -and (Named $labels.editTrackers) -and
            ((Controls) | Where-Object { (Label $_) -like "*127.0.0.1:$($case.trackerPort)*" } | Select-Object -First 1)
    } 25
}

function Test-OpeningNoticeCentered {
    $surface = (Named $labels.surface).Current.BoundingRectangle
    $title = (Named $waiting).Current.BoundingRectangle
    $button = (Named $labels.viewTrackers).Current.BoundingRectangle
    if (-not $surface -or -not $title -or -not $button -or $surface.IsEmpty -or $button.IsEmpty) { return $false }
    $center = $surface.Top + $surface.Height / 2
    $title.Left -gt $surface.Left + $surface.Width / 5 -and $title.Top -lt $center -and $button.Bottom -gt $center
}

function Check-ReadStatistics([long]$offset, [string]$captureName) {
    $piece = 1 + [long][Math]::Floor(([long]$case.fileOffset + $offset) / [double]$case.pieceBytes)
    $null = Wait-Until "playback statistics show file byte $offset and torrent piece $piece above the recovery notice" {
        $rows = @(Controls)
        $names = @($rows | ForEach-Object { [string](Label $_) })
        $read = [array]::IndexOf($names, $labels.read)
        $number = [array]::IndexOf($names, $labels.playbackPiece)
        if ($read -lt 0 -or $number -lt 0 -or $read + 1 -ge $rows.Count -or $number + 1 -ge $rows.Count) { return $false }
        if ($names[$read + 1] -cne "$offset B" -or $names[$number + 1] -cne [string]$piece) { return $false }
        $byteBounds = $rows[$read + 1].Current.BoundingRectangle
        $pieceBounds = $rows[$number + 1].Current.BoundingRectangle
        $notice = (Named $waiting).Current.BoundingRectangle
        $close = (Named $labels.closeStats).Current.BoundingRectangle
        $close -and $notice -and -not $pieceBounds.IsEmpty -and -not $byteBounds.IsEmpty -and
            $byteBounds.Top -gt $close.Bottom -and $byteBounds.Bottom -le $pieceBounds.Top + 1 -and $pieceBounds.Bottom -lt $notice.Top
    } 5
    Save-StorageFrame $captureName
}

try {
    $launch = [Diagnostics.ProcessStartInfo]::new()
    $launch.FileName = $Application
    $launch.WorkingDirectory = Split-Path -LiteralPath $Application
    $launch.UseShellExecute = $false
    $launch.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = Join-Path $Work 'profile'
    $app = [Diagnostics.Process]::Start($launch)
    $windowHandle = Wait-Until 'native library window' {
        $handle = [SmokeWindow]::Find($app.Id)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 30
    $manager = $windowHandle
    if (-not [SmokeWindow]::MoveWindow($manager, 34, 30, 984, 665, $true)) { throw 'Cannot size the test library' }
    Invoke-Button $labels.all
    Invoke-Button 'Cuaderno de rodaje' 30
    Invoke-Button $labels.pieces
    $null = Wait-Until 'verified partial film' { Named $labels.verified } 30
    if ($Opening) {
        Invoke-Button $labels.files
        Enter-SearchText $labels.fileSearch 'rod'
        Play-FileRow $storageFilm -playLabel $labels.play
        $null = Wait-Until 'opening read is waiting for its first piece with no peers connected' {
            (Named $labels.noPeers) -and (Named $labels.viewTrackers) -and (Named $action)
        } 30
        $null = Wait-Until 'the opening message and actions are centred on the empty video area' { Test-OpeningNoticeCentered }
        Save-StorageFrame 'opening-no-peers.png'
        Invoke-Button $labels.picture
        Invoke-Button $labels.stats
        $null = Wait-Until 'opening statistics leaves the read actions beneath the panel' {
            $close = (Named $labels.closeStats).Current.BoundingRectangle
            $title = (Named $waiting).Current.BoundingRectangle
            $surface = (Named $labels.surface).Current.BoundingRectangle
            $close -and $title -and $surface -and $title.Top -gt $surface.Top + $surface.Height / 2 -and $title.Top -gt $close.Bottom
        }
        $detail = Get-UiDescription $windowHandle $waiting
        if ($detail -notmatch $labels.bytePattern) { throw "Missing opening byte in '$detail'" }
        Check-ReadStatistics ([long]$matches[1]) 'opening-statistics.png'
        Invoke-Button $labels.closeStats
        $null = Wait-Until 'closing statistics restores the opening message to the centre' { Test-OpeningNoticeCentered }
        Invoke-Button $labels.viewTrackers
        $player = Storage-PlayerWindow $manager
        $windowHandle = $manager
        Wait-TrackerInspector
        Save-StorageFrame 'opening-trackers.png'
        $windowHandle = $player
        $null = Wait-Until 'the same player still waits for data after showing the trackers' { Named $labels.noPeers }
        [void][SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
        if (-not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'The opening test did not exit cleanly' }
        $result = 0
        return
    }
    Invoke-Button $labels.peers
    $null = Wait-Until 'both loopback peer identities are connected' { (Peer-Rows).Count -eq 2 } 30
    Enter-SearchText $labels.peerSearch ([string]$case.elsewherePort)
    $null = Wait-Until 'the normal peer search selects only the unrelated peer' { Normal-FilterRestored }
    Invoke-Button $labels.files
    Enter-SearchText $labels.fileSearch 'rod'
    $null = Wait-Until 'only the nested film is visible' { (Named $storageFilm) -and -not (Named $storageSibling) }
    Play-FileRow $storageFilm -playLabel $labels.play
    $null = Wait-Until 'red opening' { (Playback-Time $labels.clockPattern) -ge 2 -and (Frame-Colour) -eq 'red' } 30
    Invoke-Button $labels.pauseSpace
    $null = Wait-Until 'healthy paused frame' { (Named $labels.playSpace) -and (Frame-Colour) -eq 'red' }
    if (Named $action) { throw 'Healthy playback shows a peer warning' }
    Seek-Timeline 48 -label $labels.position
    $offset = Wait-Until 'one peer has not yet supplied its inventory for this seek' {
        if ((Playback-Time $labels.clockPattern) -eq 48 -and (Named $labels.unknown) -and (Named $action).Current.IsEnabled) {
            $description = Get-UiDescription $windowHandle $waiting
            if ($description -match $labels.bytePattern) { return $matches[1] }
        }
    } 30
    $piece = 1 + [int][Math]::Floor(([int64]$case.fileOffset + [int64]$offset) / [double]$case.pieceBytes)
    $pieceTitle = $labels.pieceTitle.Replace('{0}', [string]$piece)
    Check-Notice $labels.unknown 'waiting-normal.png'
    Open-StorageVideoMenu $labels.surface $labels.stats $labels.showFile
    Invoke-Button $labels.stats
    Check-ReadStatistics $offset 'waiting-statistics.png'
    Invoke-Button $labels.closeStats
    Invoke-Button $labels.viewTrackers
    $player = Storage-PlayerWindow $manager
    $windowHandle = $manager
    Wait-TrackerInspector
    $windowHandle = $player
    $null = Wait-Until 'inspecting trackers preserves the pending paused seek' {
        (Playback-Time $labels.clockPattern) -eq 48 -and (Named $labels.playSpace) -and (Named $action)
    }
    Invoke-Button $action
    $windowHandle = $manager
    Set-StorageWindowActive
    $null = Wait-Until 'the exact file and piece show both peer identities, despite the normal filter' {
        (Named 'Cuaderno de rodaje') -and (Named ([IO.Path]::GetFileName($storageFilm))) -and
            (Piece-RowsMatch $labels.noData)
    } 25
    Save-StorageFrame 'peer-inspector.png'
    Invoke-Button $labels.only
    $null = Wait-Until 'unknown and unrelated peers are both excluded' { Piece-RowsMatch '' -Only }
    Invoke-Button $labels.backToPeers
    $null = Wait-Until 'returning restores the normal query and its actual matching row' { Normal-FilterRestored }
    $null = Wait-Until 'the normal inspector reports coverage across all missing pieces' { Named $labels.coverage }
    Invoke-Button $labels.completed
    $null = Wait-Until 'a library filter hides the unfinished transfer' { -not (Named $labels.peerSearch) }
    $windowHandle = $player
    Set-CompactPlayerSize
    [IO.File]::WriteAllText((Join-Path $Work 'send-inventory'), '')
    $null = Wait-Until 'the same pending scene in the detached player' {
        (Playback-Time $labels.clockPattern) -eq 48 -and (Named $labels.playSpace) -and (Named $unavailable)
    }
    Check-Notice $unavailable 'waiting-compact.png'
    Invoke-Button $action
    $windowHandle = $manager
    $null = Wait-Until 'the detached player reveals the filtered transfer and this exact piece' {
        (Named 'Cuaderno de rodaje') -and (Piece-RowsMatch $labels.no)
    }
    Invoke-Button $labels.only
    $null = Wait-Until 'the live filter starts empty before the wire announcement' { Piece-RowsMatch '' -Only }
    [IO.File]::WriteAllText((Join-Path $Work 'pending-byte'), $offset)
    $null = Wait-Until 'only the peer that sent HAVE for this exact piece appears' { Piece-RowsMatch $labels.yes -Only } 25
    Save-StorageFrame 'announcing-peer.png'
    $windowHandle = $player
    $null = Wait-Until 'one peer advertises the missing piece before delivering data' {
        (Playback-Time $labels.clockPattern) -eq 48 -and (Named $offered) -and -not (Named $unavailable) -and (Frame-Colour) -ne 'blue'
    } 25
    Check-Notice $offered 'offered-compact.png'
    Open-StorageVideoMenu $labels.surface $labels.stats $labels.showFile
    Invoke-Button $labels.stats
    Check-ReadStatistics $offset 'waiting-statistics-compact.png'
    Invoke-Button $labels.closeStats
    [IO.File]::WriteAllText((Join-Path $Work 'allow-data'), '')
    $null = Wait-Until 'verified blue scene, still paused, after data delivery' {
        (Playback-Time $labels.clockPattern) -eq 48 -and (Named $labels.playSpace) -and
            (Frame-Colour) -eq 'blue' -and -not (Named $waiting) -and -not (Named $action)
    } 35
    Open-StorageVideoMenu $labels.surface $labels.stats $labels.showFile
    Invoke-Button $labels.stats
    $null = Wait-Until 'the displayed scene no longer reports the verified piece as a pending read' {
        if (-not (Named $labels.closeStats)) { return $false }
        $names = @((Controls) | ForEach-Object { [string](Label $_) })
        $number = [array]::IndexOf($names, $labels.playbackPiece)
        ($names -cnotcontains "$offset B") -and ($number -lt 0 -or $names[$number + 1] -cne [string]$piece)
    }
    Save-StorageFrame 'recovered-statistics-compact.png'
    Invoke-Button $labels.closeStats
    $windowHandle = $manager
    $null = Wait-Until 'the pinned piece is now verified on this machine' { (Named $pieceTitle) -and (Named $labels.localPiece) }
    Save-StorageFrame 'piece-verified.png'
    Invoke-Button $labels.backToPeers
    $null = Wait-Until 'returning from the verified piece restores the ordinary inspector' { Named $labels.peerSearch }
    [void][SmokeWindow]::PostMessage($manager, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'Test library did not exit cleanly' }
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { Save-StorageFrame 'failure.png'; $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ') } catch {}
        try {
            if (Named $labels.picture) {
                Invoke-Button $labels.picture
                Invoke-Button $labels.stats
                $null = Wait-Until 'playback diagnostics on failure' { Named $labels.closeStats } 4
                $details += [Environment]::NewLine + (((Controls) | ForEach-Object { Label $_ }) -join ' | ')
                $first = (Controls) | Where-Object { (Label $_) -like $labels.waitingSeconds } | Select-Object -First 1
                if ($first) { $details += [Environment]::NewLine + (Get-UiDescription $windowHandle (Label $first)) }
            }
        } catch {}
    }
    $details | Set-Content -LiteralPath (Join-Path $Work 'error.txt') -Encoding UTF8
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
