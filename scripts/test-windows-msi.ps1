param(
    [Parameter(Mandatory)][string]$Package,
    [string]$PreviousPackage,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$CandidateSha256,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$PreviousSha256,
    [switch]$InspectOnly,
    [switch]$TestAccount
)
$ErrorActionPreference = 'Stop'
$packagePath = (Resolve-Path -LiteralPath $Package).Path
$installer = New-Object -ComObject WindowsInstaller.Installer
$manifestPath = if ($TestAccount) { Join-Path $PSScriptRoot 'media-engine.json' } else { Join-Path $PSScriptRoot '../src-tauri/media-engine.json' }
$mediaManifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json

function Read-MsiColumn($database, $sql) {
    $view = $database.OpenView($sql)
    [void]$view.Execute()
    while ($row = $view.Fetch()) { $row.StringData(1) }
    [void]$view.Close()
}

function Require($condition, [string]$message) {
    if (-not $condition) { throw $message }
}

function Get-ShellRegistration([string]$application) {
    $capabilities = 'Software\RustTorrent\Desktop\Capabilities'
    $torrent = 'Software\Classes\RustTorrent.Torrent'
    $magnet = 'Software\Classes\RustTorrent.Magnet'
    $icon = '"{0}",0' -f $application
    # Key -> value name -> data. A null expectation permits translated labels.
    # The two empty strings are required Windows registration markers.
    @{
        'Software\RegisteredApplications' = @{ RustTorrent = $capabilities }
        $capabilities = @{ ApplicationName = 'RustTorrent'; ApplicationDescription = $null }
        "$capabilities\FileAssociations" = @{ '.torrent' = 'RustTorrent.Torrent' }
        "$capabilities\URLAssociations" = @{ magnet = 'RustTorrent.Magnet' }
        'Software\Classes\.torrent\OpenWithProgids' = @{ 'RustTorrent.Torrent' = '' }
        $torrent = @{ '' = $null }
        "$torrent\Application" = @{ ApplicationName = 'RustTorrent' }
        "$torrent\DefaultIcon" = @{ '' = $icon }
        "$torrent\shell\open\command" = @{ '' = ('"{0}" "%1"' -f $application) }
        $magnet = @{ '' = 'URL:Magnet'; 'URL Protocol' = '' }
        "$magnet\DefaultIcon" = @{ '' = $icon }
        "$magnet\shell\open\command" = @{ '' = ('"{0}" --magnet "%1"' -f $application) }
    }
}

function Assert-RegistrationValue($key, $name, $expected, $actual) {
    $matchesValue = if ($null -eq $expected) { -not [string]::IsNullOrWhiteSpace($actual) } else { $actual -ceq $expected }
    Require ($actual -is [string] -and $matchesValue) "Missing or incorrect registration under HKCU\$key (value '$name')."
}

function Assert-MsiAssociations($database) {
    # Owned values are removed by their components. No separate operation
    # should delete keys belonging to another handler during installation.
    $tables = @(Read-MsiColumn $database 'SELECT `Name` FROM `_Tables`')
    if ($tables -contains 'RemoveRegistry') {
        Require (@(Read-MsiColumn $database 'SELECT `RemoveRegistry` FROM `RemoveRegistry`').Count -eq 0) 'Unexpected registry deletion on install.'
    }
    $pending = Get-ShellRegistration '[INSTALLDIR]rusttorrent.exe'
    $view = $database.OpenView('SELECT `Key`, `Name`, `Value` FROM `Registry`')
    [void]$view.Execute()
    try {
        while ($row = $view.Fetch()) {
            $key = $row.StringData(1)
            $name = [string]$row.StringData(2)
            Require ($key -notmatch '(^|\\)UserChoice(Latest)?(\\|$)|^Software\\Classes\\magnet(\\|$)') "The MSI overrides a user association at $key."
            if ($key -match '^Software\\Classes\\\.torrent(\\|$)') {
                Require ($key -eq 'Software\Classes\.torrent\OpenWithProgids') 'The MSI must only offer RustTorrent as an Open With candidate.'
            }
            if (-not $pending.ContainsKey($key)) { continue }
            Require ($pending[$key].ContainsKey($name)) "Unexpected or duplicate registration at $key (value '$name')."
            Assert-RegistrationValue $key $name $pending[$key][$name] ([string]$row.StringData(3))
            $pending[$key].Remove($name)
        }
    } finally { [void]$view.Close() }
    foreach ($key in $pending.Keys) {
        foreach ($name in $pending[$key].Keys) { throw "Missing MSI registration at $key (value '$name')." }
    }
}

function Assert-UpgradePolicy($database, [version]$version) {
    # The wizard distinguishes an older installation from a same-version
    # reinstall. Only the major-upgrade rule may remove an installed product.
    $minInclusive = 0x100
    $maxInclusive = 0x200
    $detectOnly = 0x002
    $pending = @{
        RT_OLDER_VERSION       = @('', "$version", $detectOnly)
        WIX_UPGRADE_DETECTED   = @('', "$version", $maxInclusive)
        WIX_DOWNGRADE_DETECTED = @("$version", '', $detectOnly)
    }
    $view = $database.OpenView('SELECT `ActionProperty`, `VersionMin`, `VersionMax`, `Language`, `Attributes` FROM `Upgrade`')
    [void]$view.Execute()
    try {
        while ($row = $view.Fetch()) {
            $action = $row.StringData(1)
            Require ($pending.ContainsKey($action)) "Unexpected or duplicate upgrade rule: $action."
            $minimum, $maximum, $expected = $pending[$action]
            $flags = $row.IntegerData(5) -band $detectOnly
            # Inclusive flags on an unbounded side have no effect.
            if ($minimum) { $flags = $flags -bor ($row.IntegerData(5) -band $minInclusive) }
            if ($maximum) { $flags = $flags -bor ($row.IntegerData(5) -band $maxInclusive) }
            Require ($row.StringData(2) -eq $minimum -and $row.StringData(3) -eq $maximum -and
                !$row.StringData(4) -and $flags -eq $expected) "Incorrect version bounds, language or detection mode for $action in $version."
            $pending.Remove($action)
        }
    } finally { [void]$view.Close() }
    Require ($pending.Count -eq 0) "Missing upgrade rules: $($pending.Keys -join ', ')."
}

function Get-DowngradeGuard($database, [switch]$CheckWizard) {
    # An Upgrade row can detect a newer product without actually blocking setup.
    $message = Read-MsiColumn $database 'SELECT `Description` FROM `LaunchCondition` WHERE `Condition` = ''NOT WIX_DOWNGRADE_DETECTED'''
    Require (-not [string]::IsNullOrWhiteSpace($message)) 'Missing the localized downgrade refusal.'
    $before = @{ InstallExecuteSequence = 'InstallInitialize' }
    if ($CheckWizard) { $before.InstallUISequence = 'RustTorrentSetup' }
    foreach ($sequence in $before.Keys) {
        $query = 'SELECT `Sequence` FROM `{0}` WHERE `Action` = ''{1}'''
        $detect = [int](Read-MsiColumn $database ($query -f $sequence, 'FindRelatedProducts'))
        $guard = [int](Read-MsiColumn $database ($query -f $sequence, 'LaunchConditions'))
        $start = [int](Read-MsiColumn $database ($query -f $sequence, $before[$sequence]))
        Require ($detect -gt 0 -and $detect -lt $guard -and $guard -lt $start) "Late or missing downgrade check in $sequence."
        foreach ($action in 'FindRelatedProducts','LaunchConditions') {
            $condition = Read-MsiColumn $database ('SELECT `Condition` FROM `{0}` WHERE `Action` = ''{1}''' -f $sequence, $action)
            Require (!$condition) "$action must also run during a downgrade in $sequence."
        }
    }
    return $message
}

function Get-RepairMode($database) {
    Require (!(Read-MsiColumn $database 'SELECT `Value` FROM `Property` WHERE `Property` = ''REINSTALLMODE''')) 'A global repair mode also affects ordinary installations.'
    $view = $database.OpenView('SELECT `Event`, `Argument`, `Condition`, `Ordering` FROM `ControlEvent` WHERE `Dialog_` = ''VerifyReadyDlg'' AND `Control_` = ''Repair''')
    [void]$view.Execute()
    $steps = @{}
    try {
        while ($row = $view.Fetch()) {
            $event = $row.StringData(1)
            if ($event -notin 'ReinstallMode','Reinstall','EndDialog') { continue }
            # Windows Installer also has a separate insufficient-rollback-space path.
            if ($event -eq 'EndDialog' -and $row.StringData(3) -ne 'OutOfDiskSpace <> 1') { continue }
            Require (!$steps.ContainsKey($event) -and $row.StringData(3) -ceq 'OutOfDiskSpace <> 1') "Missing disk guard or duplicate $event in Repair."
            $steps[$event] = @{ Argument = $row.StringData(2); Order = $row.IntegerData(4) }
        }
    } finally { [void]$view.Close() }
    Require ($steps.Count -eq 3 -and $steps.ReinstallMode.Argument -eq 'ecmus' -and
        $steps.Reinstall.Argument -eq 'All' -and $steps.EndDialog.Argument -eq 'Return' -and
        $steps.ReinstallMode.Order -lt $steps.Reinstall.Order -and $steps.Reinstall.Order -lt $steps.EndDialog.Order) 'Repair must set the mode, reinstall all features and then confirm.'
    return $steps.ReinstallMode.Argument
}

function Read-MsiClientImage($database, [version]$version) {
    $view = $database.OpenView('SELECT `FileName`, `FileSize`, `Version` FROM `File` WHERE `File` = ''Path''')
    [void]$view.Execute()
    try {
        $row = $view.Fetch()
        Require ($row -and ($row.StringData(1) -split '\|')[-1] -eq 'rusttorrent.exe') 'The MSI Path file must be the client executable.'
        $size = $row.IntegerData(2)
        $fileVersion = $row.StringData(3)
        Require ($size -gt 0 -and $fileVersion -match '^\d+\.\d+\.\d+\.\d+$') 'Missing client size or file version in the MSI.'
        # The synthetic predecessor retains the current binary and changes only ProductVersion.
        Require ($version -eq $fixtureVersion -or $fileVersion -eq "$version.0") "Client version $fileVersion differs from MSI version $version."
        [pscustomobject]@{ Size = $size; Version = [version]$fileVersion }
    } finally { [void]$view.Close() }
}

function Assert-ClientBinary([string]$path, [version]$version, [string]$sha256, $image) {
    $file = Get-Item -LiteralPath $path
    if ($version -ne $fixtureVersion) {
        Require ($file.VersionInfo.ProductVersion -eq $version.ToString()) "The installed executable does not report version $version."
    }
    if ($image) {
        Require ($file.Length -eq $image.Size) 'Installed executable size differs from the MSI file table.'
    }
    if ($sha256) {
        Require ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -eq $sha256) 'Installed executable differs from the expected build.'
    }
}

function Assert-MsiTerms([string]$condition, [string]$operator, [string[]]$expected, [string]$context) {
    # These guards are flat conjunctions or disjunctions. Term order is immaterial.
    $terms = ($condition.Trim() -replace '\s+', ' ') -split " $operator "
    Require (-not (Compare-Object $expected $terms -CaseSensitive)) "Unexpected MSI condition for $context at '$condition'."
}

function Assert-StartupPolicy($database, [int]$installFiles) {
    $initial = Read-MsiColumn $database 'SELECT `Value` FROM `Property` WHERE `Property` = ''RtStartAtLogon'''
    $checked = Read-MsiColumn $database 'SELECT `Value` FROM `CheckBox` WHERE `Property` = ''RtStartAtLogon'''
    $attributes = Read-MsiColumn $database 'SELECT `Attributes` FROM `Control` WHERE `Dialog_` = ''RustTorrentSetup'' AND `Control` = ''StartAtLogon'' AND `Type` = ''CheckBox'' AND `Property` = ''RtStartAtLogon'''
    Require ($initial -eq '1' -and $checked -eq $initial -and ([int]$attributes -band 3) -eq 3) 'First setup must offer a visible, enabled and checked startup preference.'
    $hide = Read-MsiColumn $database 'SELECT `Condition` FROM `ControlCondition` WHERE `Dialog_` = ''RustTorrentSetup'' AND `Control_` = ''StartAtLogon'' AND `Action` = ''Hide'''
    Assert-MsiTerms $hide OR @('WIX_UPGRADE_DETECTED', 'RT_REGISTERED_STARTUP', 'RT_SKIP_STARTUP') 'startup checkbox visibility'

    # Publish the opt-out only on a successful confirmation, before leaving the dialog.
    $view = $database.OpenView('SELECT `Event`, `Argument`, `Condition`, `Ordering` FROM `ControlEvent` WHERE `Dialog_` = ''RustTorrentSetup'' AND `Control_` = ''Install''')
    [void]$view.Execute()
    $usage = $skip = $finish = $disk = $null
    try {
        while ($row = $view.Fetch()) {
            if ($row.StringData(1) -ceq '[RT_SKIP_STARTUP]') {
                Require (!$skip -and $row.StringData(2) -eq '1') 'The Install button must publish exactly one startup opt-out.'
                $skip = $row
            } elseif ($row.StringData(1) -ceq '[RT_SKIP_USAGE]') {
                Require (!$usage -and $row.StringData(2) -eq '1') 'Only one opt-out can be submitted for usage reporting.'
                $usage = $row
            } elseif ($row.StringData(1) -ceq 'SpawnDialog' -and $row.StringData(2) -ceq 'OutOfDiskDlg') {
                Require (!$disk -and $row.StringData(3) -ceq 'OutOfDiskSpace = 1') 'Setup must explain insufficient space.'
                $disk = $row
            } elseif ($row.StringData(1) -ceq 'EndDialog' -and $row.StringData(2) -ceq 'Return') {
                Require (!$finish) 'The Install button has more than one confirmation event.'
                $finish = $row
            }
        }
        Require ($skip -and $finish -and $skip.IntegerData(4) -gt 0 -and $skip.IntegerData(4) -lt $finish.IntegerData(4)) 'Setup must apply the startup opt-out before confirmation.'
        $gate = $finish.StringData(3).Trim() -replace '\s+', ' '
        Require ($disk -and $disk.IntegerData(4) -lt $skip.IntegerData(4)) 'Check disk space before applying the startup preference.'
        if ($newVersion -ge [version]'0.201.0') {
            Require ($usage -and $usage.IntegerData(4) -gt $disk.IntegerData(4) -and $usage.IntegerData(4) -lt $finish.IntegerData(4)) 'Apply the usage choice only after validating setup.'
            Require (($usage.StringData(3).Trim() -replace '\s+', ' ') -ceq "NOT RtShareUsage AND $gate") 'The usage choice must be independent of startup.'
        }
        Assert-MsiTerms $gate AND @('(WIXUI_DONTVALIDATEPATH OR WIXUI_INSTALLDIR_VALID = "1")','NOT OutOfDiskSpace = 1') 'setup confirmation'
        Require ($gate -and ($skip.StringData(3).Trim() -replace '\s+', ' ') -ceq "NOT RtStartAtLogon AND $gate") 'Unchecking startup must set RT_SKIP_STARTUP on confirmation.'
    } finally { [void]$view.Close() }

    $secure = (Read-MsiColumn $database 'SELECT `Value` FROM `Property` WHERE `Property` = ''SecureCustomProperties''') -split ';'
    foreach ($name in 'RT_SKIP_STARTUP', 'RT_REGISTERED_STARTUP', 'RT_PREVIOUS_INSTALLDIR', 'WIX_UPGRADE_DETECTED') {
        Require ($secure -ccontains $name) "Missing startup policy property $name in SecureCustomProperties."
    }
    $search = 'SELECT `Key` FROM `RegLocator`, `AppSearch` WHERE `AppSearch`.`Signature_` = `RegLocator`.`Signature_` AND `Root` = 1'
    $run = Read-MsiColumn $database ($search + ' AND `Property` = ''RT_REGISTERED_STARTUP'' AND `Name` = ''RustTorrent''')
    Require ($run -eq 'Software\Microsoft\Windows\CurrentVersion\Run') 'Startup detection must read the user Run entry.'
    Require (-not (Read-MsiColumn $database 'SELECT `Key` FROM `Registry`' | Where-Object { $_ -eq $run })) 'A direct MSI Run entry would bypass the startup preference.'
    foreach ($property in 'INSTALLDIR', 'RT_PREVIOUS_INSTALLDIR') {
        $location = Read-MsiColumn $database ($search + (' AND `Property` = ''{0}'' AND `Name` = ''InstallDir''' -f $property))
        Require ($location -eq 'Software\RustTorrent\Desktop\UserInstall') "The upgrade must recover $property from the current user installation."
    }

    $guards = @{
        InstallStartup = @('NOT Installed', 'NOT REMOVE', 'NOT WIX_UPGRADE_DETECTED', 'NOT RT_SKIP_STARTUP', 'NOT RT_REGISTERED_STARTUP')
        MigrateStartup = @('NOT Installed', 'NOT REMOVE', 'WIX_UPGRADE_DETECTED', 'RT_PREVIOUS_INSTALLDIR', 'RT_REGISTERED_STARTUP')
    }
    $commands = @{
        InstallStartup = '--restore-startup-registration'
        MigrateStartup = '--migrate-startup-registration "[RT_PREVIOUS_INSTALLDIR]rusttorrent.exe"'
    }
    $finalize = [int](Read-MsiColumn $database 'SELECT `Sequence` FROM `InstallExecuteSequence` WHERE `Action` = ''InstallFinalize''')
    $view = $database.OpenView('SELECT `InstallExecuteSequence`.`Action`, `Condition`, `Sequence`, `Source`, `Target`, `Type` FROM `InstallExecuteSequence`, `CustomAction` WHERE `InstallExecuteSequence`.`Action` = `CustomAction`.`Action`')
    [void]$view.Execute()
    try {
        while ($row = $view.Fetch()) {
            $action = $row.StringData(1)
            if (!$guards.ContainsKey($action)) { continue }
            Assert-MsiTerms $row.StringData(2) AND $guards[$action] $action
            Require ($installFiles -lt $row.IntegerData(3) -and $row.IntegerData(3) -lt $finalize) "$action must follow InstallFiles and precede InstallFinalize."
            # InScript + Commit, without NoImpersonate. Run the installed EXE as the current user.
            Require (($row.IntegerData(6) -band 0xF3F) -eq 0x612 -and $row.StringData(4) -ceq 'Path' -and $row.StringData(5) -ceq $commands[$action]) "Incorrect client command or execution mode for $action."
            $guards.Remove($action)
        }
    } finally { [void]$view.Close() }
    Require ($guards.Count -eq 0) "Missing startup actions: $($guards.Keys -join ', ')."
}

function Assert-UsagePolicy($database) {
    $initial = Read-MsiColumn $database 'SELECT `Value` FROM `Property` WHERE `Property` = ''RtShareUsage'''
    $checked = Read-MsiColumn $database 'SELECT `Value` FROM `CheckBox` WHERE `Property` = ''RtShareUsage'''
    $control = Read-MsiColumn $database 'SELECT `Attributes` FROM `Control` WHERE `Dialog_` = ''RustTorrentSetup'' AND `Control` = ''ShareUsage'' AND `Property` = ''RtShareUsage'''
    Require ($initial -ceq '1' -and $checked -ceq $initial -and ([int]$control -band 3) -eq 3) 'New profiles must see an independent, checked reporting choice.'
    foreach ($id in 'ShareUsage', 'ShareUsageHelp') {
        $condition = Read-MsiColumn $database ('SELECT `Condition` FROM `ControlCondition` WHERE `Dialog_` = ''RustTorrentSetup'' AND `Control_` = ''{0}'' AND `Action` = ''Hide''' -f $id)
        Assert-MsiTerms $condition OR @('WIX_UPGRADE_DETECTED', 'RT_EXISTING_PROFILE', 'RT_SKIP_USAGE') "$id visibility"
    }
    $secure = (Read-MsiColumn $database 'SELECT `Value` FROM `Property` WHERE `Property` = ''SecureCustomProperties''') -split ';'
    Require ($secure -ccontains 'RT_SKIP_USAGE' -and $secure -ccontains 'RT_PREVIOUS_USAGE') 'Missing secure usage properties.'
    $value = Read-MsiColumn $database 'SELECT `Value` FROM `Registry` WHERE `Root` = 1 AND `Key` = ''Software\RustTorrent\Desktop\UserInstall'' AND `Name` = ''InitialUsage'''
    Require ($value -ceq '[RtInitialUsage]') 'Initial reporting must be a per-user value.'
    $default = Read-MsiColumn $database 'SELECT `Value` FROM `Property` WHERE `Property` = ''RtInitialUsage'''
    $action = Read-MsiColumn $database 'SELECT `Action` FROM `CustomAction` WHERE `Type` = 51 AND `Source` = ''RtInitialUsage'' AND `Target` = ''disabled'''
    $condition = Read-MsiColumn $database ('SELECT `Condition` FROM `InstallExecuteSequence` WHERE `Action` = ''{0}''' -f $action)
    Require ($default -ceq 'enabled' -and $condition -ceq 'RT_SKIP_USAGE OR (RT_PREVIOUS_USAGE AND NOT RT_PREVIOUS_USAGE = "enabled")') 'A repair or upgrade must preserve an initial opt-out.'
}

function Read-InstallLayout($database) {
    $dirs = @{}
    $view = $database.OpenView('SELECT `Directory`, `Directory_Parent`, `DefaultDir` FROM `Directory`')
    [void]$view.Execute()
    while ($row = $view.Fetch()) {
        $dirs[$row.StringData(1)] = @($row.StringData(2), (($row.StringData(3) -split ':')[0] -split '\|')[-1])
    }
    [void]$view.Close()
    # Resolve only the directories under the application. Menu and desktop shortcuts
    # have independent MSI roots and do not hold application files.
    $targetDirs = @{ INSTALLDIR = '' }
    do {
        $count = $targetDirs.Count
        foreach ($id in $dirs.Keys) {
            $parent, $name = $dirs[$id]
            if ($targetDirs.ContainsKey($id) -or -not $targetDirs.ContainsKey($parent)) { continue }
            $target = $targetDirs[$parent]
            if ($name -ne '.') { $target = ("$target/$name").TrimStart('/') }
            $targetDirs[$id] = $target
        }
    } while ($targetDirs.Count -ne $count)
    $components = @{}
    $view = $database.OpenView('SELECT `Component`, `Directory_` FROM `Component`')
    [void]$view.Execute()
    while ($row = $view.Fetch()) { $components[$row.StringData(1)] = $row.StringData(2) }
    [void]$view.Close()
    $view = $database.OpenView('SELECT `FileName`, `Component_` FROM `File`')
    [void]$view.Execute()
    $files = while ($row = $view.Fetch()) {
        $name = ($row.StringData(1) -split '\|')[-1]
        $folder = $components[$row.StringData(2)]
        Require ($targetDirs.ContainsKey($folder)) "External or circular installation path for $name."
        ($targetDirs[$folder] + '/' + $name).TrimStart('/')
    }
    [void]$view.Close()
    $outside = foreach ($id in $dirs.Keys) { if (-not $targetDirs.ContainsKey($id)) { $dirs[$id][1] } }
    [pscustomobject]@{ Files = @($files); Directories = @($targetDirs.Values | Where-Object { $_ }); ExternalDirectories = @($outside) }
}

function Assert-NativeMediaLayout([string[]]$paths, [string[]]$directories, [bool]$legacy, [bool]$requiresPluginIndex, [bool]$usesFramePreview) {
    $media = if ($legacy) { 'media/libvlc-3/bin' } else { $mediaManifest.runtime_dir + '/bin' }
    $required = @(
        'rusttorrent.exe', "$media/libvlc.dll", "$media/libvlccore.dll",
        "$media/plugins/codec/libavcodec_plugin.dll", "$media/plugins/demux/libmkv_plugin.dll",
        "$media/plugins/demux/libdemux_chromecast_plugin.dll", "$media/plugins/misc/libgnutls_plugin.dll",
        "$media/plugins/services_discovery/libmicrodns_plugin.dll", "$media/plugins/stream_out/libstream_out_chromecast_plugin.dll",
        "$media/plugins/stream_out/libstream_out_standard_plugin.dll", "$media/plugins/stream_out/libstream_out_transcode_plugin.dll",
        "$media/plugins/video_output/libvmem_plugin.dll",
        'licenses/libvlc-3/COPYING.LIB', 'licenses/libvlc-3/COPYING.txt', 'licenses/libvlc-3/AUTHORS.txt',
        'licenses/libvlc-3/THANKS.txt', 'licenses/libvlc-3/SOURCES.txt'
    )
    # Public packages ship these as a pair. Earlier installers only carry the
    # media engine notices, which remain mandatory in both layouts.
    $notices = @('licenses/RustTorrent-LICENSE.txt', 'licenses/RustTorrent-THIRD-PARTY.txt')
    if ($paths -contains $notices[0] -or $paths -contains $notices[1]) { $required += $notices }
    if ($requiresPluginIndex) { $required += "$media/plugins/plugins.dat" }
    if ($legacy) {
        $groups = 'access audio_filter audio_mixer audio_output codec control d3d11 d3d9 demux misc packetizer spu stream_extractor stream_filter text_renderer video_chroma video_filter video_output' -split ' '
    } else {
        $groups = @($mediaManifest.plugins.groups) + @($mediaManifest.windows_x64.plugin_groups)
        $modules = @($mediaManifest.plugins.modules) + @($mediaManifest.windows_x64.plugin_modules)
        if (-not $usesFramePreview) {
            # These two modules first shipped with the 0.74.0 Windows preview.
            $modules = $modules | Where-Object { $_ -notin 'access/libimem', 'stream_out/libstream_out_smem' }
        }
        foreach ($module in $modules) { $required += "$media/plugins/${module}_plugin.dll" }
    }
    foreach ($path in $required) { Require ($paths -contains $path) "Missing required file $path." }
    $mediaPattern = [regex]::Escape($media)
    $pluginGroups = ($groups | ForEach-Object { [regex]::Escape($_) }) -join '|'
    $plugin = "^$mediaPattern/plugins/($pluginGroups)/lib[a-z0-9_+-]+_plugin\.dll$"
    $spatialAudio = "^$mediaPattern/hrtfs/[a-z0-9_-]+\.sofa$"
    $olderBluray = "^$mediaPattern/plugins/access/libbluray-(awt-)?j2se-1\.4\.1\.jar$"
    Require (@($paths -match $spatialAudio).Count -gt 0) 'Spatial audio data is missing.'
    $seenFiles = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $usedDirs = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($path in $paths) {
        Require ($seenFiles.Add($path)) "Duplicate installation path $path."
        Require ($required -contains $path -or $path -match $plugin -or $path -match $spatialAudio -or
            ($legacy -and $path -match $olderBluray)) "Unexpected file outside the client or playback engine inventory: $path."
        $parent = [IO.Path]::GetDirectoryName($path)
        while ($parent -and $usedDirs.Add($parent.Replace('\', '/'))) { $parent = [IO.Path]::GetDirectoryName($parent) }
    }
    foreach ($dir in $directories) { Require ($usedDirs.Contains($dir)) "Directory has no files in the approved inventory: $dir." }
}

function Assert-CabinetInventory($database) {
    $keys = @(Read-MsiColumn $database 'SELECT `File` FROM `File` ORDER BY `Sequence`')
    $view = $database.OpenView('SELECT `Data` FROM `_Streams` WHERE `Name` = ''rusttorrent.cab''')
    [void]$view.Execute()
    try {
        $cabinet = $view.Fetch()
        # MS-CAB 2.2 and 2.4. Read the file index in place, without expanding the payload.
        $header = $cabinet.ReadStream(1, 36, 1)
        Require ($header.Length -eq 36 -and $header.StartsWith('MSCF')) 'Invalid cabinet header.'
        $bytes = [byte[]]$header.ToCharArray()
        $length = [BitConverter]::ToUInt32($bytes, 8)
        $offset = [BitConverter]::ToUInt32($bytes, 16)
        $fileCount = [BitConverter]::ToUInt16($bytes, 28)
        Require ($length -eq $cabinet.DataSize(1) -and $offset -ge 36 -and $offset -le $length) 'Invalid cabinet size or index offset.'
        Require ($fileCount -eq $keys.Count) 'The cabinet file count differs from the MSI inventory.'
        $remaining = $offset - 36
        while ($remaining -gt 0) {
            $chunk = [int][Math]::Min(65536, $remaining)
            [void]$cabinet.ReadStream(1, $chunk, 1)
            $remaining -= $chunk
        }
        # Each CFFILE contains 16 bytes of metadata, followed by its NUL-terminated MSI identifier.
        $indexSize = 17 * $keys.Count + ($keys | Measure-Object -Property Length -Sum).Sum
        $index = $cabinet.ReadStream(1, [int]$indexSize, 1)
        Require ($index.Length -eq $indexSize) 'The cabinet index is incomplete.'
        $position = 0
        foreach ($key in $keys) {
            $name = $index.Substring($position + 16, $key.Length + 1)
            Require ([String]::Equals($name, ($key + [char]0), [StringComparison]::Ordinal)) "The cabinet entry for $key differs from the MSI inventory."
            $position += 17 + $key.Length
        }
    } finally { [void]$view.Close() }
}

function Assert-NativeMediaPackage($database, [bool]$legacy, [bool]$requiresPluginIndex, [bool]$usesFramePreview) {
    $layout = Read-InstallLayout $database
    Assert-NativeMediaLayout $layout.Files $layout.Directories $legacy $requiresPluginIndex $usesFramePreview
    foreach ($name in $layout.ExternalDirectories) {
        Require ($name -notmatch '^(vlc|sdk|include|cache|plugins|symbols)$|webview') "Media directory outside the application: $name."
    }
    # Binary data can also travel outside the File table. Only our embedded cabinet,
    # WiX UI resources, product icon and Windows Installer metadata belong here.
    $allowedStreams = @(
        'rusttorrent.cab', 'Icon.ProductIcon', 'Binary.WixUIWixca',
        'Binary.WixUI_Bmp_Banner', 'Binary.WixUI_Bmp_Dialog', 'Binary.WixUI_Bmp_New',
        'Binary.WixUI_Bmp_Up', 'Binary.WixUI_Ico_Info', 'Binary.WixUI_Ico_Exclam',
        ([char]5 + 'SummaryInformation'), ([char]5 + 'DigitalSignature'), ([char]5 + 'MsiDigitalSignatureEx')
    )
    $cabinets = @(Read-MsiColumn $database 'SELECT `Cabinet` FROM `Media`')
    Require ($cabinets.Count -eq 1 -and $cabinets[0] -eq '#rusttorrent.cab') 'The MSI must contain exactly one embedded installation cabinet.'
    $streams = @(Read-MsiColumn $database 'SELECT `Name` FROM `_Streams`')
    Require ($streams -contains 'rusttorrent.cab') 'The embedded installation cabinet is missing.'
    foreach ($name in $streams) { Require ($allowedStreams -contains $name) "Unexpected embedded installer resource: $name." }
    Assert-CabinetInventory $database
    $storage = @(Read-MsiColumn $database 'SELECT `Name` FROM `_Storages`')
    if ($newVersion -ge [version]'0.200.0' -or $storage.Count) {
        # The only allowed embedded databases are the documented language transforms.
        $languages = '3082,1034,2058,4106,5130,6154,7178,8202,9226,10250,11274,12298,13322,14346,15370,16394,17418,18442,19466,20490,21514,22538,23562,1036,2060,3084,4108,5132,6156,7180,8204,9228,10252,11276,12300,13324,14348,15372'.Split(',')
        Require ($newVersion -ge [version]'0.200.0' -or $newVersion -eq $fixtureVersion) 'Unexpected localized storage.'
        Require ($storage.Count -eq $languages.Count -and -not (Compare-Object -CaseSensitive $languages $storage)) 'Unexpected embedded language transform.'
        Require ($installer.SummaryInformation($packagePath, 0).Property(7) -eq ('x64;1033,' + ($languages -join ','))) 'Unexpected installer language selection.'
    }
    $actions = @(Read-MsiColumn $database 'SELECT `Action` FROM `CustomAction`')
    $targets = @(Read-MsiColumn $database 'SELECT `Target` FROM `CustomAction`')
    Require (-not (($actions + $targets) -match 'webview|DownloadAndInvokeBootstrapper')) 'The MSI includes a WebView installer.'
    Write-Output "The embedded cabinet matches all $($layout.Files.Count) files in the approved installation inventory."
}

$db = $installer.OpenDatabase($packagePath, 0)
$flags = $installer.SummaryInformation($packagePath, 0).Property(15)
Require (($flags -band 8) -ne 0) 'The MSI requires elevation.'
Require (-not (Read-MsiColumn $db 'SELECT `Value` FROM `Property` WHERE `Property` = ''ALLUSERS''')) 'The package sets ALLUSERS.'
Require ((Read-MsiColumn $db 'SELECT `Directory_Parent` FROM `Directory` WHERE `Directory` = ''INSTALLDIR''') -eq 'UserPrograms') 'Unexpected installation directory.'
Require ((Read-MsiColumn $db 'SELECT `Directory_Parent` FROM `Directory` WHERE `Directory` = ''UserPrograms''') -eq 'LocalAppDataFolder') 'The installation directory is outside the user profile.'
$registryRoots = @(Read-MsiColumn $db 'SELECT `Root` FROM `Registry`' | Sort-Object -Unique)
Require ($registryRoots.Count -eq 1 -and $registryRoots[0] -eq '1') 'The MSI writes registry entries outside HKCU.'
Assert-MsiAssociations $db
$families = @(Read-MsiColumn $db 'SELECT `UpgradeCode` FROM `Upgrade`' | Sort-Object -Unique)
Require ($families.Count -eq 1 -and $families[0] -eq '{0E057FE4-899B-50AD-90F5-ACCDEE7D721D}') 'The MSI upgrade family is unexpected or shared with machine-wide installations.'
Require ((Read-MsiColumn $db 'SELECT `Value` FROM `Property` WHERE `Property` = ''UpgradeCode''') -eq $families[0]) 'The product UpgradeCode must match its upgrade rules.'
$newVersion = [version](Read-MsiColumn $db 'SELECT `Value` FROM `Property` WHERE `Property` = ''ProductVersion''')
Assert-UpgradePolicy $db $newVersion
[void](Get-DowngradeGuard $db -CheckWizard)
$repairMode = Get-RepairMode $db
$firstNativeLayout = [version]'0.10.0'
$fixtureVersion = [version]'0.0.1' # CI rebuilds the current sources with this ProductVersion.
$usesNativeLayout = $newVersion -ge $firstNativeLayout -or $newVersion -eq $fixtureVersion
$legacy = $newVersion -lt [version]'0.13.0' -and $newVersion -ne $fixtureVersion
$requiresPluginIndex = $newVersion -ge [version]'0.44.0' -or $newVersion -eq $fixtureVersion
$usesFramePreview = $newVersion -ge [version]'0.74.0' -or $newVersion -eq $fixtureVersion
if ($usesNativeLayout) {
    $clientImage = Read-MsiClientImage $db $newVersion
    Assert-NativeMediaPackage $db $legacy $requiresPluginIndex $usesFramePreview
    # Codec components share directory-based identities across releases. Remove the old
    # components inside the transaction before laying down the reduced runtime.
    $startTransaction = [int](Read-MsiColumn $db 'SELECT `Sequence` FROM `InstallExecuteSequence` WHERE `Action` = ''InstallInitialize''')
    $removePrevious = [int](Read-MsiColumn $db 'SELECT `Sequence` FROM `InstallExecuteSequence` WHERE `Action` = ''RemoveExistingProducts''')
    $installFiles = [int](Read-MsiColumn $db 'SELECT `Sequence` FROM `InstallExecuteSequence` WHERE `Action` = ''InstallFiles''')
    Require ($startTransaction -gt 0 -and $startTransaction -lt $removePrevious -and $removePrevious -lt $installFiles) 'The upgrade must remove previous files inside the transaction before installing the media engine.'
    Assert-StartupPolicy $db $installFiles
    if ($newVersion -ge [version]'0.201.0') { Assert-UsagePolicy $db }
} else {
    Require ((Read-InstallLayout $db).Files -contains 'rusttorrent.exe') 'Missing rusttorrent.exe.'
}
Write-Output "MSI $newVersion passed the per-user installation, association and upgrade-family checks."
if (-not $PreviousPackage) { return }

$oldPath = (Resolve-Path -LiteralPath $PreviousPackage).Path
$oldDb = $installer.OpenDatabase($oldPath, 0)
$oldCode = Read-MsiColumn $oldDb 'SELECT `Value` FROM `Property` WHERE `Property` = ''ProductCode'''
$newCode = Read-MsiColumn $db 'SELECT `Value` FROM `Property` WHERE `Property` = ''ProductCode'''
Require ($oldCode -ne $newCode) 'Both versions have the same ProductCode.'
$oldFamily = Read-MsiColumn $oldDb 'SELECT `Value` FROM `Property` WHERE `Property` = ''UpgradeCode'''
Require ($families -contains $oldFamily) 'The MSI does not recognize the upgrade family of the previous package.'
$oldVersion = [version](Read-MsiColumn $oldDb 'SELECT `Value` FROM `Property` WHERE `Property` = ''ProductVersion''')
Require ($newVersion -gt $oldVersion) 'The current package version must be newer than the previous one.'
$downgradeMessage = Get-DowngradeGuard $oldDb
if ($PreviousSha256) {
    $previousImage = Read-MsiClientImage $oldDb $oldVersion
    Require ($PreviousSha256 -ne $CandidateSha256) 'A real upgrade must compare two distinct builds.'
}
if ($InspectOnly) {
    Write-Output "Versions $oldVersion and $newVersion have distinct product codes and compatible upgrade families."
    return
}
if ($TestAccount) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    Require (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) 'This test requires a standard user account.'
    $fixtureName = ($identity.Name -split '\\')[-1]
    # The child starts with this account's own environment block. The parent
    # checks the hosted-runner flags before it creates the account and folder.
    $fixtureRoot = Join-Path ([Environment]::GetFolderPath('CommonDocuments')) $fixtureName
    Require ($fixtureName -cmatch '^rt-ci-[a-f0-9]{10}$' -and $PSScriptRoot -eq $fixtureRoot -and
        $packagePath -eq (Join-Path $fixtureRoot 'current.msi') -and $oldPath -eq (Join-Path $fixtureRoot 'previous.msi')) 'The MSI fixtures must belong to this disposable account.'
    $userPolicy = [Microsoft.Win32.Registry]::GetValue('HKEY_CURRENT_USER\Software\Policies\Microsoft\Windows\Installer', 'AlwaysInstallElevated', 0)
    Require (-not $userPolicy) 'The test account allows elevated MSI installations.'
    # Never create or edit UserChoice. Compare the disposable account's initial
    # defaults after each operation, including upgrades from the previous MSI.
    $defaults = foreach ($key in @(
        'Software\Classes\.torrent', 'Software\Classes\magnet',
        'Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.torrent\UserChoice',
        'Software\Microsoft\Windows\Shell\Associations\UrlAssociations\magnet\UserChoice'
    )) {
        $names = if ($key.EndsWith('\UserChoice')) { 'ProgId', 'Hash' } else { '' }
        foreach ($name in $names) {
            [pscustomobject]@{
                Key = $key
                Name = $name
                Before = [Microsoft.Win32.Registry]::GetValue("HKEY_CURRENT_USER\$key", $name, $null)
            }
        }
    }
    function Assert-InstalledAssociations([bool]$installed) {
        $registration = Get-ShellRegistration $application
        foreach ($key in $registration.Keys) {
            foreach ($name in $registration[$key].Keys) {
                $actual = [Microsoft.Win32.Registry]::GetValue("HKEY_CURRENT_USER\$key", $name, $null)
                if ($installed) {
                    Assert-RegistrationValue $key $name $registration[$key][$name] $actual
                } else {
                    Require ($null -eq $actual) "Uninstall left a registration under HKCU\$key (value '$name')."
                }
            }
        }
    }
    function Run-Msi($operation, $target, $name, [string[]]$options = @(), [switch]$RejectDowngrade) {
        Write-Output "MSI scenario: $name"
        $log = Join-Path (Split-Path $packagePath) "$name.log"
        $arguments = @($operation, ('"{0}"' -f $target), '/qn', '/norestart', 'ALLUSERS=""', '/l*v', ('"{0}"' -f $log))
        $job = Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList ($arguments + $options) -WindowStyle Hidden -Wait -PassThru
        if ($RejectDowngrade) {
            Require ($target -eq $oldPath -and $job.ExitCode -eq 1603) 'The older installer did not refuse the downgrade.'
            Require (Select-String -LiteralPath $log -SimpleMatch -Quiet -Pattern $downgradeMessage) 'The older installer failed for a reason other than the downgrade guard.'
            Require ($installer.ProductState($newCode) -eq 5 -and $installer.ProductState($oldCode) -eq -1) 'The downgrade changed the registered product.'
        } elseif ($job.ExitCode -ne 0) {
            Get-Content -LiteralPath $log -Tail 35
            throw "$name returned exit code $($job.ExitCode)."
        }
        foreach ($default in $defaults) {
            $value = [Microsoft.Win32.Registry]::GetValue("HKEY_CURRENT_USER\$($default.Key)", $default.Name, $null)
            Require ([object]::Equals($default.Before, $value)) "$name changed the default handler at $($default.Key)."
        }
        Assert-UpgradeFixture -Snapshot $snapshot -Scenario $name
        if ($operation -eq '/x') {
            Assert-InstalledAssociations $false
            Require (-not (Test-Path -LiteralPath $application)) "$name left the executable installed."
        } elseif ($target -eq $oldPath -and !$RejectDowngrade) {
            # The old package can predate the current association contract.
            if ($PreviousSha256) { Assert-ClientBinary $application $oldVersion $PreviousSha256 $previousImage }
        } else {
            Assert-ClientBinary $application $newVersion $CandidateSha256 $clientImage
            $saved = [Microsoft.Win32.Registry]::GetValue('HKEY_CURRENT_USER\Software\RustTorrent\Desktop\UserInstall', 'InstallDir', $null)
            Require ($saved -and $saved.TrimEnd('\') -eq (Split-Path -Parent $application)) "$name lost the installation directory."
            Assert-InstalledAssociations $true
        }
    }
    $accountProfile = Get-ItemPropertyValue -Path ("HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\" + $identity.User.Value) -Name ProfileImagePath
    Require ($env:USERPROFILE -eq $accountProfile) 'The test process inherited another account''s profile.'
    $accountData = [Environment]::GetFolderPath('LocalApplicationData', 'Create')
    Require (-not [string]::IsNullOrWhiteSpace($accountData)) 'Windows could not initialize Local AppData for the disposable test account.'
    $defaultApplication = Join-Path $accountData 'Programs\RustTorrent\rusttorrent.exe'
    $application = $defaultApplication
    $state = Join-Path $accountData 'app.rusttorrent.desktop'
    . (Join-Path $PSScriptRoot 'windows-msi-fixture.ps1')
    $snapshot = New-UpgradeFixture -StateDirectory $state
    $runSubkey = 'Software\Microsoft\Windows\CurrentVersion\Run'
    function Read-Startup { [Microsoft.Win32.Registry]::GetValue("HKEY_CURRENT_USER\$runSubkey", 'RustTorrent', $null) }
    $trayCommand = '"{0}" --startup-tray' -f $application
    function Assert-InitialUsage($expected) {
        if ($newVersion -lt [version]'0.201.0') { return }
        $value = [Microsoft.Win32.Registry]::GetValue('HKEY_CURRENT_USER\Software\RustTorrent\Desktop\UserInstall', 'InitialUsage', $null)
        Require ($value -ceq $expected) 'Unexpected initial reporting preference.'
    }
    Run-Msi '/i' $packagePath 'fresh-default'
    Assert-InitialUsage 'enabled'
    # If no build hash was supplied, compare later installations and repairs
    # with the executable from the first clean installation of this MSI.
    if (-not $CandidateSha256) {
        $CandidateSha256 = (Get-FileHash -LiteralPath $application -Algorithm SHA256).Hash
    }
    Require ((Read-Startup) -eq $trayCommand) 'The default fresh install did not register tray startup.'
    Run-Msi '/x' $newCode 'remove-fresh'
    Require ($null -eq (Read-Startup)) 'Uninstall left the owned startup entry.'
    if ($newVersion -ge [version]'0.201.0') {
        Run-Msi '/i' $packagePath 'usage-opt-out' @('RT_SKIP_USAGE=1')
        Assert-InitialUsage 'disabled'
        Require ((Read-Startup) -eq $trayCommand) 'Usage opt-out changed startup.'
        Run-Msi '/x' $newCode 'remove-usage-opt-out'
    }
    Run-Msi '/i' $packagePath 'fresh-opt-out' @('RT_SKIP_STARTUP=1', 'RT_SKIP_USAGE=1')
    Assert-InitialUsage 'disabled'
    Require ($null -eq (Read-Startup)) 'The installer ignored the startup opt-out.'
    # Exercise the wizard's repair settings against an actual missing client
    # and codec. Only move files from this runner's freshly installed fixture.
    Require ($accountData.StartsWith($accountProfile.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) 'Fixture data must stay inside the test profile.'
    $installRoot = Split-Path -Parent $defaultApplication
    $codec = Join-Path $installRoot ($mediaManifest.runtime_dir + '/bin/plugins/codec/libavcodec_plugin.dll')
    $missing = @{}
    foreach ($path in $application, $codec) {
        $file = Get-Item -LiteralPath $path
        Require ($file -is [IO.FileInfo] -and $file.FullName.StartsWith($installRoot + '\', [StringComparison]::OrdinalIgnoreCase)) 'Unexpected repair fixture path.'
        $item = $file
        do {
            Require (!($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) 'The repair fixture must not contain links.'
            if ($item.FullName -eq $accountProfile) { break }
            $item = Get-Item -LiteralPath (Split-Path -Parent $item.FullName)
        } while ($item)
        $missing[$file.FullName] = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
        [IO.File]::Move($file.FullName, (Join-Path $accountData ('fixture-' + $file.Name)))
        Require (!(Test-Path -LiteralPath $path)) 'The damaged fixture still contains the original file.'
    }
    Run-Msi '/i' $packagePath 'repair-opt-out' @("REINSTALLMODE=$repairMode", 'REINSTALL=ALL')
    foreach ($path in $missing.Keys) {
        Require ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -eq $missing[$path]) 'Repair did not restore the original file.'
    }
    Assert-InitialUsage 'disabled'
    Require ($null -eq (Read-Startup)) 'Repair re-enabled startup.'
    Run-Msi '/x' $newCode 'remove-opt-out'
    # In a version-to-version QA run, make the old installation choose a
    # nondefault location. The upgrade receives no directory override.
    $installOptions = @()
    if ($PreviousSha256) {
        $custom = Join-Path $accountData 'Programs\Torrent tools\RustTorrent'
        $installOptions = @(('INSTALLDIR="{0}"' -f $custom))
        $application = Join-Path $custom 'rusttorrent.exe'
        $trayCommand = '"{0}" --startup-tray' -f $application
    }
    Run-Msi '/i' $oldPath 'install' $installOptions
    Require ($installer.ProductState($oldCode) -eq 5 -and (Test-Path -LiteralPath $application)) 'The previous version was not installed in the user profile.'
    $runKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($runSubkey)
    try {
        $runKey.SetValue('RustTorrent', ('"{0}"' -f $application), [Microsoft.Win32.RegistryValueKind]::String)
    } finally { $runKey.Dispose() }
    Run-Msi '/i' $packagePath 'upgrade'
    Require ((Read-Startup) -eq $trayCommand) 'The existing startup registration was not migrated.'
    Require ($installer.ProductState($newCode) -eq 5 -and $installer.ProductState($oldCode) -eq -1) 'The upgrade did not replace the previous version.'
    Run-Msi '/i' $oldPath 'reject-downgrade' -RejectDowngrade
    Require ((Read-Startup) -eq $trayCommand) 'A rejected downgrade changed startup.'
    if ($usesNativeLayout) {
        $installRoot = Split-Path -Parent $application
        $installed = Get-ChildItem -LiteralPath $installRoot -Force -Recurse
        $filePaths = @($installed | Where-Object { -not $_.PSIsContainer } | ForEach-Object { $_.FullName.Substring($installRoot.Length + 1).Replace('\', '/') })
        $dirPaths = @($installed | Where-Object PSIsContainer | ForEach-Object { $_.FullName.Substring($installRoot.Length + 1).Replace('\', '/') })
        Assert-NativeMediaLayout $filePaths $dirPaths $legacy $requiresPluginIndex $usesFramePreview
        $expected = Read-InstallLayout $db
        $difference = @(Compare-Object -ReferenceObject $expected.Files -DifferenceObject $filePaths)
        Require ($difference.Count -eq 0) 'The files installed after the upgrade differ from the current MSI.'
    }
    Run-Msi '/x' $newCode 'uninstall'
    Require ($null -eq (Read-Startup)) 'Uninstall left the migrated startup entry.'
    $application = $defaultApplication
    Run-Msi '/i' $oldPath 'install-previous-opt-out'
    $runKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($runSubkey, $true)
    if ($null -ne $runKey) {
        try { $runKey.DeleteValue('RustTorrent', $false) } finally { $runKey.Dispose() }
    }
    Run-Msi '/i' $packagePath 'upgrade-opt-out'
    Require ($null -eq (Read-Startup)) 'Upgrading a previous opt-out re-enabled startup.'
    Run-Msi '/i' $oldPath 'reject-downgrade-opt-out' -RejectDowngrade
    Require ($null -eq (Read-Startup)) 'A rejected downgrade re-enabled startup.'
    Run-Msi '/x' $newCode 'uninstall-previous-opt-out'
    Write-Output "Verified $oldVersion to $newVersion under a standard account. The paused session, files and preferences survived every operation."
    return
}

# The account and its Windows Installer registration live only on a disposable hosted runner.
Require ($env:GITHUB_ACTIONS -eq 'true' -and $env:RUNNER_ENVIRONMENT -eq 'github-hosted') 'The installation test requires a GitHub-hosted runner.'
$id = [Guid]::NewGuid().ToString('N').Substring(0, 10)
$account = "rt-ci-$id"
$work = Join-Path ([Environment]::GetFolderPath('CommonDocuments')) $account
$password = ConvertTo-SecureString (([Guid]::NewGuid().ToString('N')) + 'aA9!') -AsPlainText -Force
[void](New-Item -ItemType Directory -Path $work)
$installerPolicy = [Microsoft.Win32.Registry]::LocalMachine.CreateSubKey('SOFTWARE\Policies\Microsoft\Windows\Installer')
$desktopPolicy = $false
try {
    # On a fresh Windows Server, an absent policy blocks unassigned per-user
    # packages. Exercise the desktop configuration on this disposable VM only.
    Require (-not $installerPolicy.GetValue('AlwaysInstallElevated', 0)) 'The runner allows elevated MSI installations.'
    $configured = $installerPolicy.GetValue('DisableMSI')
    if ($null -eq $configured) {
        $installerPolicy.SetValue('DisableMSI', 0, [Microsoft.Win32.RegistryValueKind]::DWord)
        $desktopPolicy = $true
    } else {
        Require ($configured -eq 0) 'This runner has an explicit policy that blocks per-user installations.'
    }
    $user = New-LocalUser -Name $account -Password $password
    $users = Get-LocalGroup -SID 'S-1-5-32-545'
    if (-not (Get-LocalGroupMember -Group $users | Where-Object SID -eq $user.SID)) {
        Add-LocalGroupMember -Group $users -Member $user
    }
    $acl = Get-Acl -LiteralPath $work
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($user.SID, 'Modify', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))
    Set-Acl -LiteralPath $work -AclObject $acl
    Copy-Item -LiteralPath $oldPath -Destination (Join-Path $work 'previous.msi')
    Copy-Item -LiteralPath $packagePath -Destination (Join-Path $work 'current.msi')
    Copy-Item -LiteralPath $PSCommandPath -Destination (Join-Path $work 'check.ps1')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'windows-msi-fixture.ps1') -Destination $work
    Copy-Item -LiteralPath $manifestPath -Destination (Join-Path $work 'media-engine.json')
    # Leave the environment block unset so Windows builds it from the test account's
    # profile. Start-Process with redirection would inherit the runner's AppData.
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
    $start.Arguments = '-NoProfile -ExecutionPolicy RemoteSigned -File "{0}\check.ps1" -Package "{0}\current.msi" -PreviousPackage "{0}\previous.msi" -TestAccount' -f $work
    if ($CandidateSha256) { $start.Arguments += " -CandidateSha256 $CandidateSha256" }
    if ($PreviousSha256) { $start.Arguments += " -PreviousSha256 $PreviousSha256" }
    $start.WorkingDirectory = $work
    $start.UserName = $account
    $start.Domain = $env:COMPUTERNAME
    $start.Password = $password
    $start.LoadUserProfile = $true
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $child = [Diagnostics.Process]::Start($start)
    try {
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        $child.WaitForExit()
        Write-Output $stdout.GetAwaiter().GetResult()
        if ($child.ExitCode -ne 0) {
            Write-Output $stderr.GetAwaiter().GetResult()
            throw "The standard-user MSI test failed with exit code $($child.ExitCode)."
        }
    } finally { $child.Dispose() }
} finally {
    try {
        if ($desktopPolicy) { $installerPolicy.DeleteValue('DisableMSI') }
    } finally {
        $installerPolicy.Dispose()
        if ($user) { Remove-LocalUser -SID $user.SID }
    }
}
