<img src="src-tauri/icons/128x128.png" alt="" width="56" height="56">

# RustTorrent

RustTorrent is a native Windows torrent client written in Rust. Choose the files you want, set a destination and start watching a video while it downloads. The built-in player reads verified pieces from disk and gives priority to the part you’re watching.

[Download for Windows x64](https://rusttorrent.com/download/) · [Website](https://rusttorrent.com/) · [Features](https://rusttorrent.com/features/) · [Build from source](#build-from-source) · [What’s new](CHANGELOG.md)

![RustTorrent on Windows. Right-click a transfer to open the download folder, choose files or change trackers.](docs/screenshots/windows-library.png)

## Install on Windows

RustTorrent installs for your Windows account and includes the player and codecs. A single MSI supports English, Spanish and French. Windows Installer selects the setup language automatically and falls back to English for other languages.

For a new profile, setup offers two independent choices. You can start RustTorrent with Windows and [share usage statistics](#usage-statistics). Both start checked. Clear **Share usage statistics** to opt out before the first launch. An upgrade keeps the profile’s existing choices.

1. [Download RustTorrent for Windows x64](https://rusttorrent.com/download/). The download button gets the MSI directly from GitHub.
2. **Windows may show an unknown publisher.** The MSI has no Windows publisher certificate. Under **Check the installer** on the download page, select the MSI to compare its size and SHA-256 in your browser. The file stays on your computer.

   For a manual check, get `SHA256SUMS.txt` from the [same GitHub release](https://github.com/RustTorrent/desktop/releases/latest) and run these lines in PowerShell. When prompted, paste the full path of the MSI.

   ```powershell
   $installer = (Read-Host 'Full path of the downloaded MSI').Trim('"')
   Get-FileHash -LiteralPath $installer -Algorithm SHA256 | Format-List Hash, Path
   ```

   Compare the hash with the line for that exact filename in `SHA256SUMS.txt`. Stop if the file is missing or the hashes differ. To check the [update signature](#verify-the-update-signature) as well, follow the steps below before running the installer.
3. Run the installer. By default, RustTorrent starts when you sign in to Windows and stays in the system tray when you close the window. Clear the startup checkbox during setup to disable both. You can change each option later in **Settings → Windows**.

### Updates

The library title shows the version you are running. RustTorrent can download an update while you work. To let it install automatically, pause transfers, close the player and finish any edits. Leave the installed app in the Windows notification area for 30 seconds. Restoring the window while it waits cancels the countdown.

Just before installation, RustTorrent checks the latest release again. If the offer has changed, it discards the superseded package and checks for the current one. If the service is unreachable, the verified download waits. You can also choose **Install** in **Settings → Updates**.

If the connection drops, RustTorrent can resume the MSI in the same session when the server confirms the file identity and byte range. Otherwise a full response replaces the partial file. An invalid range stops the download. RustTorrent verifies the entire installer before handing it to Windows.

After several interrupted attempts, an automatic download checks the release again in 5 minutes, then 15 minutes, then hourly. Cancelling the download stops retries for that version in the current session. A signature failure never triggers a network retry.

If **Install** is unavailable, save or discard open edits and close the player. You can still download the update while you work.

RustTorrent checks for updates at startup and every 24 hours by default. To check now or change these preferences, open **Settings → Updates**. RustTorrent reads the [release notes](https://rusttorrent.com/versions/windows.json) from the website. Starting with 0.199.0, it checks [updates.rusttorrent.com/latest.json](https://updates.rusttorrent.com/latest.json) for the installer URL and signature. The [previous address](https://rusttorrent.com/updates/latest.json) remains active so 0.198.0 can update in place.

Installers come from [GitHub Releases](https://github.com/RustTorrent/desktop/releases). Before installation, the updater verifies the package against the [embedded public key](src-tauri/update.pub) and checks the signed version and installer type. This signature is separate from Windows Authenticode.

For a silent per-user deployment, pass the optional MSI properties `RT_SKIP_STARTUP=1` and `RT_SKIP_USAGE=1` to disable startup and first-run reporting independently. Saved profile choices still apply.

### Verify the update signature

A checksum alone cannot authenticate the publisher. To verify the installer against the public key in a trusted checkout, download `latest.json` from the **same release** as the MSI. Keep both original filenames and save them in the same folder. From the repository root, run these commands in a Python 3.11 or newer virtual environment.

```powershell
python -m pip install PyNaCl
$installer = (Read-Host 'Full path of the downloaded MSI').Trim('"')
$manifest = Join-Path ([IO.Path]::GetDirectoryName($installer)) 'latest.json'
python scripts/verify_windows_release.py "$installer" "$manifest"
```

Check that the script reports the expected version. If verification fails, do not run the installer.

### Preference backups

When you save changes in **Settings**, RustTorrent keeps up to two local copies of each existing preference file for language, library view, playback and updates. The default folder is `%LOCALAPPDATA%\app.rusttorrent.desktop\preference-backups`. Copies exclude paths, downloads, torrents, viewing history, usage consent, startup settings and file associations.

At startup, RustTorrent can repair a corrupt preference file using the newest valid copy from the same profile. Only copies up to 30 days old qualify. Older copies can remain on disk. Recovery preserves the original beside the repaired file with a `.damaged` extension and leaves deleted files alone.

Review **Settings** after recovery. Each repair affects only the preferences in that file.

| Recovered preferences | What changes after repair |
| --- | --- |
| Updates | Automatic checks and installation turn off. |
| Library view | Desktop notifications, transfer names in alerts, closing to the tray and reuse of the last folder turn off. |
| Playback | Autoplay turns off. The player asks whether to resume. |

## Start a transfer

1. Drag a `.torrent` file into the library or select **Magnet** and paste a link. For a new magnet, choose **View files** to retrieve its file list.
2. Check the destination, free space and selected files. Choose **Add** to download or **Add and play** to start a video or audio track.
3. If playback pauses, right-click the picture and choose **Playback statistics**. The player needs consecutive pieces at the current position. Even a nearly complete download can be missing the next scene.

Press **F1** for a guided tour of the library or player.

Windows can turn off your display while you watch a film without touching the mouse. RustTorrent asks Windows to keep the screen on while a local video advances. Pause or minimize the player to release the request. To check it, right-click the picture and look for **Prevent sleep** in **Playback statistics**. You can turn it off under **Settings → Playback → Keep the screen on**.

### Resume a scene when a peer stops responding

If the picture stops, right-click it and choose **Playback statistics**. **View peers** shows which connected peers have the piece the player needs.

If a peer disconnects halfway through a piece, another peer can finish it as soon as one is available. For example, if RustTorrent has already written 16 KiB of a 32 KiB piece, it asks for the remaining 16 KiB. This works for selected files during the current download session.

If the first peer stays connected but stops sending data, RustTorrent can switch a blocked video request to a new peer after two seconds without progress. Time spent waiting for a local speed limit or disk write does not count.

The player waits for the complete piece to pass verification. If a piece assembled from multiple peers fails, RustTorrent requests a fresh copy from one source. [See which blocks each peer sends](https://rusttorrent.com/player/#peer-recovery)

### Start a video with a late index

A video may need a table near the end of the file before it can show its first frame. When you open an incomplete MP4, M4A, M4B, M4V or MOV in RustTorrent, the player checks the verified header as it arrives. If it can locate the end of the media data, it can request pieces there while reading the start. The piece the player is waiting for still comes first.

Files with the index at the front keep their usual read order. A seek gives the new scene priority. Closing the player drops the hint without changing your file choices or download priorities. Actual start time depends on the file layout and which pieces your peers can send. [See the request order](https://rusttorrent.com/player/#opening-index)

### Find a file across all transfers

Press **Ctrl+Shift+F** or choose **Search all files** beside the transfer search. Leave the field empty to browse. To find videos from a folder called Coast, type `coast *.mkv *.mp4`. A filename like `notes.mkv.txt` stays out of the results.

Each result shows the file, its transfer name, the folder if present and the size. Click a result or use **↓** and **Enter** to see it in **Files**. Press **Esc** to close the search without changing the selection.

The search includes skipped files and transfers hidden by a category or filter. It reads the local file lists already available to RustTorrent. Opening a result leaves the download and its file priorities alone. [Search examples](https://rusttorrent.com/features/#search-files)

### Share ratio and automatic pause

Hover over a library row to see **Transfer totals**. Under **View → Sort by**, choose **Received**, **Sent** or **Ratio**. The ratio divides bytes sent by bytes received from peers. A dash means no data has arrived from peers. A ratio of **0.00** means you have received data and sent none.

Each transfer counts peer traffic from version 0.206.0 onward, including retries. Verifying files on disk adds nothing. RustTorrent tries to save changes every 30 seconds and on exit. Removing a transfer clears its counters, even if you keep the files.

Choose **Settings → Downloads → Auto pause** and select **Save** to set a rule for new transfers. When you open a torrent or a magnet, the **Auto pause** selector in **Add torrent** shows the proposed rule. Changing it there affects only that transfer. The next import starts with your saved preference. Opening a duplicate keeps its existing rule.

**Add paused** controls when a download starts. **Auto pause** controls when it stops sharing. You can use both. For example, add a torrent paused, choose **On completion** and resume it later. Once its selected files are complete, the transfer pauses and you can still play those files.

To change an existing transfer or a group, right-click the selection, choose **Speed limits… → Auto pause** and select **Save**.

- New profiles start with **Off**. **On completion** pauses each transfer once its selected files finish downloading.
- **Ratio** offers 0.50, 1.00, 1.50, 2.00, 3.00 and 5.00. If you received 2 GiB from peers, **Ratio 1.50** pauses the completed transfer after you send 3 GiB. RustTorrent checks exact byte counts about once a second. Uploads can continue between checks. A ratio target needs a positive received count.
- For a group, **Keep current** preserves each transfer’s target. Leave a speed field blank to keep each exact rate. **Clear limits** resets both rates to the active profile and turns off automatic pausing.

An automatic pause clears the target. Choose **Resume** to keep sharing, even after restarting RustTorrent. If you pause the transfer yourself before reaching the target, it keeps the rule for when you resume.

### Check traffic for this session

Click the chart beside the transfer speeds or press **Ctrl+I** in the library. **Session activity** shows up to 1, 5 or 15 minutes of traffic. The download and upload graphs share the same timeline. Each has its own peak and shows the current global limit. Detach the panel to watch both while you work in the library.

Point at a graph to read both speeds at the same instant. With the graph focused, use **←** or **→** to move one second, add **Shift** to move ten seconds, or press **End** to return to live readings. A gap means there was no measurement.

**Received** and **Sent** count file data exchanged with peers since launch, including retries and transfers you have removed. Checking existing files on disk adds nothing. **Ratio** divides bytes sent by bytes received. A dash means nothing has been received yet. The history stays in memory and clears when RustTorrent exits.

| To do this | In RustTorrent |
| --- | --- |
| Open the download folder | Focus one transfer and press **Ctrl+Enter**. |
| Change which files download | Right-click a transfer and choose **Choose files…**. |
| Copy paths without the local download folder | In **Files**, select rows and press **Ctrl+C**. Each file or folder takes one line. |
| Check who has a missing piece | Right-click a transfer and open **Show details → Pieces**. |
| Keep files when removing a torrent | Choose **Remove transfer… → Remove from library and keep files**. |
| Exit when the window is hidden | Right-click the RustTorrent icon by the Windows clock and choose **Quit**. |

## Create a torrent

1. Press **Ctrl+N** in the library or choose **Create torrent** beside **Magnet**. Choose **File…** or **Folder…**.
2. Open **View files…** to check the paths and sizes. Search filters the preview only. To include a subset, put those files in a separate folder and select it as the source.
3. Leave **Piece size** on **Automatic** or select a size from 16 KiB to 16 MiB. Trackers are optional for public torrents. **Private torrent** requires at least one. Enter up to 256 HTTP, HTTPS or UDP addresses, one per line.
4. Choose **Create torrent…** and save outside the source folder and RustTorrent’s download folders. You can cancel while RustTorrent reads the data. If the contents change, choose the source again.

The creator skips hidden and system items, names beginning with a dot and empty directories. Choose regular files without links or junctions. Empty files can accompany files containing data. If the `.torrent` itself exceeds 16 MiB, choose larger pieces or split the contents into several torrents.

**Anyone with the v1 `.torrent` can read the names, relative paths, sizes, piece hashes and full tracker addresses.** Check for personal tracker keys before sharing. The private flag controls peer discovery and provides no encryption.

The `.torrent` omits the absolute source path and file contents.

### Share original files

1. After saving, choose **Share…**. Check the source path, file count, total size and how peers will find you. Saving and opening this review are local. Choose **Back** to leave without connecting.
2. Choose **Start sharing**. RustTorrent checks every piece against the torrent you just created before looking for peers. Peers and trackers can see your IP address. Give the `.torrent` to your recipients and keep the creator open.
3. **Waiting for peers** means the files are ready. Uploading begins when a peer requests data. **Peers** shows connected peers, **Upload** shows the current rate and **Sent** counts bytes uploaded since you started sharing. The active upload limit applies.
4. Choose **Stop sharing**, press **Esc** or close the creator to stop checking or uploading. RustTorrent reads the files in place, leaves the library unchanged and never resumes this upload automatically.

To share a public torrent without trackers, enable **Settings → Connection → Accept incoming connections and use DHT** and restart RustTorrent before creating the torrent. A private torrent uses its tracker.

If the originals change, select the source again and create a new `.torrent`. If the same torrent is already in your library, use that transfer to share it. Stop sharing from the creator before importing the torrent.

## Connections and diagnostics

Peers and trackers can see your IP address. RustTorrent starts outbound connections by default and can upload pieces over those connections. A magnet without trackers may need **Settings → Connection → Accept incoming connections and use DHT**. Restart the app after changing that setting.

### Repeated pauses during playback

RustTorrent watches the first missing piece in the next 512 KiB after a successful read. A second peer with that piece can help when the first one stops responding. A speed limit that delays a request does not count as a network stall. When the player returns from a short read elsewhere in the file, peers can help the original read straight away.

After a long wait, the player measures the next 30 seconds from the last buffer delivery. If the picture advances and then stalls again during that time, the target grows from 2.5 to 5 seconds of playback. File boundaries, available data and the buffer limit can reduce the amount actually held.

### Review a crash report

If RustTorrent detects a crash, the next time you open the library you can review a report. If Windows starts RustTorrent in the tray, the review waits for the library to open. A clean exit before that point keeps one unseen incident for up to seven days from the original failure. Choose **Send report** to share that incident or **Cancel** to discard it. Closing the prompt or pressing Escape also discards it. Usage statistics are a separate preference. A failed submission waits for you to choose whether to retry.

The preview lists the affected version, operating system and architecture, failure type, component, approximate time in the app, a failure code and a random reference. A code may be unavailable for a native exception. Keep the reference if you contact support. It identifies one report and cannot be used to connect to your computer.

RustTorrent excludes file names, paths, peer addresses, torrent links, logs, memory dumps and device identifiers. A local crash marker older than seven days is ignored. Cloudflare processes the connection IP in transit. The private dashboard keeps reports for up to 30 days, outside backups.

### Local diagnostics

To investigate a problem, open **Settings → Diagnostics → Open log folder**. The local `debug.log` records incident categories and times. **Clear logs…** also removes the previous log and any crash report awaiting review on this computer. Choose **Keep logs** to leave them in place. When reporting a problem, include the application version, Windows version and steps to reproduce it. Remove personal paths, peer addresses, magnet links and private tracker URLs from screenshots and reports.

### Usage statistics

On a new Windows profile, RustTorrent counts launches and activity by default. To stop reporting, turn off **Settings → Diagnostics → Share usage statistics** and select **Save**. Upgrading an existing profile keeps your choice. If the profile had no saved preference, reporting stays off.

While enabled, the app checks that `https://metrics.rusttorrent.com` is ready, then sends a request for each launch. It also reports activity at most once per UTC day and once per 15-minute UTC interval, including time in the system tray. The app remembers the last interval locally to avoid counting a restart twice in the same interval.

Each request uses a fixed path for its event. It carries no profile or device identifier, torrent metadata, file paths, clipboard contents or diagnostic logs. Cloudflare processes the connection IP address in transit. The RustTorrent metrics service does not store IP addresses.

The service keeps aggregate counts for 90 days. The dashboard shows daily totals and a 15-minute breakdown for the latest 48 hours. These counts estimate active profiles. One person can use several profiles, and offline activity can go uncounted.

## Build from source

Use a Windows x64 machine with Git, the Rust MSVC toolchain (Rust 1.92 or newer), Visual Studio C++ Build Tools with the Windows SDK, and Python 3.11 or newer. Install CMake and Ninja for native dependencies. A local build needs no release credentials or signing keys.

Run these commands in PowerShell. The first build downloads Rust dependencies and the media runtime. To skip usage reporting, set `$env:RUSTTORRENT_DISABLE_USAGE = "1"` in the same PowerShell session before launching the client.

```powershell
git clone https://github.com/RustTorrent/desktop.git
Set-Location desktop
cargo build --release --locked -p rusttorrent
python scripts/prepare_vlc.py --run-dir target/release
cargo run --release --locked -p rusttorrent
```

The preparation script verifies the VideoLAN downloads against the [media manifest](src-tauri/media-engine.json) and places libVLC and its plugins beside the executable. If you set `CARGO_TARGET_DIR`, pass its `release` subdirectory to `--run-dir` instead. Keep the `media` folder with `rusttorrent.exe` when moving a local build.

Run the workspace tests from the repository root. Rust tests and isolated profiles using `RUSTTORRENT_DATA_DIR` skip usage reporting.

```powershell
cargo test --release --locked --workspace
```

### Build a Windows installer

Install Node.js and npm, then build the release executable as shown above. Generate the WiX component list for the codecs and use the Tauri CLI to build one raw MSI per language.

```powershell
python scripts/prepare_vlc.py
npx --yes --package=@tauri-apps/cli@2.13.0 tauri bundle --ci --bundles msi
```

Combine the three MSIs from the same build into a single installer. PowerShell reads the version from the client’s Cargo manifest and uses the configured target directory.

```powershell
$version = python -c "import tomllib; print(tomllib.load(open('src-tauri/Cargo.toml', 'rb'))['package']['version'])"
if ($LASTEXITCODE -ne 0) { throw 'Could not read the package version.' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$msi = Join-Path $target 'release/bundle/msi'
python scripts/build_multilingual_msi.py `
  --english "$msi/RustTorrent_${version}_x64_en-US.msi" `
  --spanish "$msi/RustTorrent_${version}_x64_es-ES.msi" `
  --french "$msi/RustTorrent_${version}_x64_fr-FR.msi" `
  --output "$msi/RustTorrent-${version}-windows-x64.msi"
```

The script checks the package layouts and embeds the Spanish and French translations in the English MSI. It leaves the three inputs in place and requires a new output filename.

## License

RustTorrent’s own code is available under the [Apache License 2.0](LICENSE). The bundled media libraries and plugins retain their own licenses. See the [VideoLAN source and license information](src-tauri/licenses/libvlc-3/SOURCES.txt).
