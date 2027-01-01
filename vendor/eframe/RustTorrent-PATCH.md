# Windows accessibility for secondary windows

This directory contains eframe 0.32.3 from crates.io. The original archive has SHA-256 `14d1c15e7bd136b309bd3487e6ffe5f668b354cd9768636a836dd738ac90eb0b`. [Upstream source](https://github.com/emilk/egui/tree/af96e0373c18477b77236e2bfc89735af007b1c2/crates/eframe) · [MIT](LICENSE-MIT) · [Apache 2.0](LICENSE-APACHE)

The wgpu backend in this release registers AccessKit for the main window on Windows. The patch in `src/native/wgpu_integration.rs` passes the same event proxy to each secondary window. It creates the window hidden, registers the adapter, then applies the requested visibility. Windows UI Automation can query the control tree and interact directly with the detached player.
