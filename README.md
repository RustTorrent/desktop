<img src="src-tauri/icons/128x128.png" alt="" width="56" height="56">

# RustTorrent

RustTorrent is a native Windows torrent client written in Rust. Choose the files you want, set a destination and start watching a video while it downloads. The built-in player reads verified pieces from disk and gives priority to the part you’re watching.

[Download for Windows x64](https://github.com/RustTorrent/desktop/releases/latest) · [Website](https://rusttorrent.com/) · [Features](https://rusttorrent.com/features/) · [Build from source](#build-from-source) · [What’s new](CHANGELOG.md)

![RustTorrent on Windows. Right-click a transfer to open the download folder, choose files or change trackers.](docs/screenshots/windows-library.png)

## Install on Windows

The first Windows x64 package is **0.198.0**. It installs for your Windows account and includes the player and codecs. The setup wizard is in Spanish. The app supports English, Spanish and French.

1. On the [release page](https://github.com/RustTorrent/desktop/releases/tag/v0.198.0), look for `RustTorrent-0.198.0-windows-x64.msi` and `SHA256SUMS.txt` under **Assets**.
2. **This MSI has no Windows publisher certificate.** Windows may show an unknown publisher. To check for download corruption, run this command in PowerShell from the folder containing the MSI.

   ```powershell
   Get-FileHash .\RustTorrent-0.198.0-windows-x64.msi -Algorithm SHA256
   ```

   Compare the hash with the MSI entry in `SHA256SUMS.txt`. Stop if they differ. A checksum alone cannot authenticate the publisher.
3. Open the MSI. On a fresh install, clear **Iniciar con Windows y continuar en la bandeja al cerrar la ventana** if you prefer to start RustTorrent manually and quit when you close the window. You can change these options separately in **Settings → Windows**.

### Updates

Open **Settings → Updates** to check for a new version or change automatic installation. The official Windows build reads the [release catalogue](https://rusttorrent.com/versions/windows.json) and [update manifest](https://rusttorrent.com/updates/latest.json) from rusttorrent.com. Installers come from GitHub Releases. The updater verifies the package against the [embedded public key](src-tauri/update.pub) and checks the signed version and installer type before installation. This signature is separate from Windows Authenticode.

To check a manually downloaded installer using a trusted checkout of this repository, save the matching release’s `latest.json` beside the MSI. Run the following from the checkout with Python 3.11 or later in a virtual environment.

```powershell
python -m pip install PyNaCl
python scripts/verify_windows_release.py .\RustTorrent-0.198.0-windows-x64.msi .\latest.json
```

## Start a transfer

1. Drag a `.torrent` file into the library or select **Magnet** and paste a link. For a new magnet, choose **View files** to retrieve its file list.
2. Check the destination, free space and selected files. Choose **Add** to download or **Add and play** to start a video or audio track.
3. If playback pauses, right-click the picture and choose **Playback statistics**. The player needs consecutive pieces at the current position. Even a nearly complete download can be missing the next scene.

Press **F1** for a guided tour of the library or player.

| To do this | In RustTorrent |
| --- | --- |
| Open the download folder | Focus one transfer and press **Ctrl+Enter**. |
| Change which files download | Right-click a transfer and choose **Choose files…**. |
| Copy paths without the local download folder | In **Files**, select rows and press **Ctrl+C**. Each file or folder takes one line. |
| Check who has a missing piece | Right-click a transfer and open **Show details → Pieces**. |
| Keep files when removing a torrent | Choose **Remove transfer… → Remove from library and keep files**. |
| Exit when the window is hidden | Right-click the RustTorrent icon by the Windows clock and choose **Quit**. |

## Connections and diagnostics

Peers and trackers can see your IP address. RustTorrent starts outbound connections by default and can upload pieces over those connections. A magnet without trackers may need **Settings → Connection → Accept incoming connections and use DHT**. Restart the app after changing that setting.

To investigate a problem, open **Settings → Diagnostics → Open log folder**. The local `debug.log` records incident categories and times. When reporting a problem, include the application version, Windows version and steps to reproduce it. Remove personal paths, peer addresses, magnet links and private tracker URLs from screenshots and reports.

## Build from source

Use a Windows x64 machine with Git, the Rust MSVC toolchain (Rust 1.92 or newer), Visual Studio C++ Build Tools with the Windows SDK, and Python 3.11 or newer. Install CMake and Ninja for native dependencies. A local build needs no release credentials or signing keys.

Run these commands in PowerShell. The first build downloads Rust dependencies and the media runtime.

```powershell
git clone https://github.com/RustTorrent/desktop.git
Set-Location desktop
cargo build --release --locked -p rusttorrent
python scripts/prepare_vlc.py --run-dir target/release
cargo run --release --locked -p rusttorrent
```

The preparation script verifies the VideoLAN downloads against the [media manifest](src-tauri/media-engine.json) and places libVLC and its plugins beside the executable. If you set `CARGO_TARGET_DIR`, pass its `release` subdirectory to `--run-dir` instead. Keep the `media` folder with `rusttorrent.exe` when moving a local build.

Run the workspace tests from the repository root.

```powershell
cargo test --release --locked --workspace
```

### Build a Windows installer

With Node.js and npm installed, run the following after building the release executable. The first command generates the WiX component list for the bundled codecs. The second packages the native application as an MSI.

```powershell
python scripts/prepare_vlc.py
npx --yes --package=@tauri-apps/cli@2.13.0 tauri bundle --ci --bundles msi
```

The default output directory is `target/release/bundle/msi/`. The Rust UI uses egui and eframe. The Tauri CLI is used for packaging.

## License

RustTorrent’s own code is available under the [Apache License 2.0](LICENSE). The bundled media libraries and plugins retain their own licenses. See the [VideoLAN source and license information](src-tauri/licenses/libvlc-3/SOURCES.txt).
