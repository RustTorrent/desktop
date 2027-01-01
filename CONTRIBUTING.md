# Contributing to RustTorrent

A useful report starts with one task you can repeat. For example, select two transfers, open the menu with Shift+F10 and check which commands appear. State what you expected and what happened.

Issues and pull requests are public. Use fictional download names and a disposable profile for screenshots. Remove paths, torrent hashes, magnet links, private tracker URLs, peer addresses and account details from anything you share. Report possible vulnerabilities through the [security policy](SECURITY.md).

## Build on Windows x64

Use stable Rust with the x86_64 MSVC toolchain and the Visual Studio C++ build tools with a Windows SDK. Check the minimum Rust version in [the application manifest](src-tauri/Cargo.toml). Run the following command from the repository root in PowerShell.

```powershell
cargo build --locked --release -p rusttorrent
```

Cargo writes the native client to `target\release\rusttorrent.exe`. The build compiles the application. The packaged player also uses a separate libVLC runtime and codec modules.

## Check a transfer change

The Windows workflow uses the following tests. They render in memory and exercise selection, translated columns, focus and menu sizing. They run without a media installation or an existing RustTorrent library.

```powershell
cargo test --locked --release -p rusttorrent --bin rusttorrent -- `
  library_ui::transfer_selection::tests:: `
  library_ui::transfer_columns::tests:: `
  library_ui::transfer_menu::tests::keyboard::opening_the_folder_is_a_fresh_shortcut_on_the_focused_row `
  library_ui::transfer_menu::tests::keyboard::a_single_transfer_can_outgrow_the_remembered_group_menu_width
```

For a change to a context menu, try one transfer and a group. Open the menu by right-click and Shift+F10. Check which transfer receives the action after a search or a change of selection. Press Escape and check where focus returns.

For a layout change, try 680 × 470 and 1120 × 720 windows. Check the final action, translated captions and keyboard focus in both themes. Include the Windows display scale and app zoom with a screenshot.

## Send a change

Work on a branch based on `main`. Keep the change focused and add a regression test where possible. Use a short English commit subject that names the affected feature and starts with a verb, such as `Keep transfer selection after sorting`.

Open a pull request against `main`. Explain how to reproduce the original problem, which checks passed and what still needs testing. Include source changes and small synthetic fixtures only when they help reproduce the behavior. Leave local profiles, logs and packaged installers out of the pull request.
