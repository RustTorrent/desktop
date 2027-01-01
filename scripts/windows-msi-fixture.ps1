# A disposable, paused v1 transfer. Nothing in this fixture contacts the network.
function New-UpgradeFixture {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$StateDirectory)

    $ErrorActionPreference = 'Stop'
    $state = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($StateDirectory)
    $directory = [IO.Directory]::CreateDirectory($state)
    if (($directory.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $directory.GetFileSystemInfos().Length) {
        throw 'The MSI fixture needs a fresh profile directory.'
    }

    $name = 'Offline sample.txt'
    $ascii = [Text.Encoding]::ASCII
    $utf8 = [Text.UTF8Encoding]::new($false)
    $payload = $ascii.GetBytes("RustTorrent offline upgrade check.`n")
    # Only the bencoded info dictionary participates in the v1 info hash.
    # The piece digest is twenty raw bytes, not its hexadecimal representation.
    $sha1 = [Security.Cryptography.SHA1]::Create()
    try {
        $header = 'd6:lengthi{0}e4:name{1}:{2}12:piece lengthi16384e6:pieces20:' -f $payload.Length, $name.Length, $name
        [byte[]]$info = $ascii.GetBytes($header) + $sha1.ComputeHash($payload) + $ascii.GetBytes('7:privatei1ee')
        $hash = [BitConverter]::ToString($sha1.ComputeHash($info)).Replace('-', '').ToLowerInvariant()
        [byte[]]$torrent = $ascii.GetBytes('d4:info') + $info + $ascii.GetBytes('e')
    } finally {
        $sha1.Dispose()
    }

    $session = Join-Path $state 'session'
    $folder = Join-Path (Join-Path $state 'downloads') $hash
    [void][IO.Directory]::CreateDirectory($session)
    [void][IO.Directory]::CreateDirectory($folder)
    $index = @{ torrents = @{ '0' = @{
        info_hash = $hash
        output_folder = $folder
        is_paused = $true
        trackers = @()
        use_saved_trackers = $true
    } } } | ConvertTo-Json -Depth 5 -Compress

    $files = @{
        (Join-Path $session 'session.json') = $utf8.GetBytes($index)
        (Join-Path $session "$hash.torrent") = $torrent
        (Join-Path $folder $name) = $payload
        (Join-Path $state 'library-view.json') = $utf8.GetBytes('{"compact":true,"close_to_tray":false}')
    }
    $snapshot = @{}
    foreach ($path in $files.Keys) {
        $stream = [IO.File]::Open($path, 'CreateNew', 'Write', 'None')
        try {
            $stream.Write($files[$path], 0, $files[$path].Length)
        } finally {
            $stream.Dispose()
        }
        $snapshot[$path] = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash
    }
    return $snapshot
}

function Assert-UpgradeFixture {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][hashtable]$Snapshot,
        [string]$Scenario = 'Windows Installer'
    )

    if ($Snapshot.Count -ne 4) { throw 'Incomplete MSI fixture snapshot.' }
    foreach ($path in $Snapshot.Keys) {
        if (-not [IO.File]::Exists($path) -or
            (Get-FileHash -LiteralPath $path -Algorithm SHA256 -ErrorAction Stop).Hash -cne $Snapshot[$path]) {
            throw "$Scenario removed or changed $([IO.Path]::GetFileName($path))."
        }
    }
}
