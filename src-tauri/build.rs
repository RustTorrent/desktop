fn main() {
    println!("cargo:rerun-if-changed=media-engine.json");
    let media: serde_json::Value = serde_json::from_str(include_str!("media-engine.json"))
        .expect("Manifiesto multimedia no válido");
    let runtime_dir = media["runtime_dir"]
        .as_str()
        .expect("Falta runtime_dir en media-engine.json");
    // Both operating systems install this path relative to the application's resource directory.
    assert!(
        runtime_dir.split('/').all(|segment| !segment.is_empty()
            && segment.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')),
        "runtime_dir debe ser una ruta relativa válida del paquete"
    );
    println!("cargo:rustc-env=RUSTTORRENT_MEDIA_DIR={runtime_dir}");
    let index = media["windows_x64"]["plugin_index_sha256"].as_str().expect("Missing plugin index hash");
    assert_eq!(index.len(), 64);
    let digest: Vec<_> = (0..64).step_by(2).map(|i| {
        u8::from_str_radix(&index[i..i + 2], 16).expect("Invalid SHA-256 in media-engine.json")
    }).collect();
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("plugin-index.sha256"), digest).unwrap();
    println!("cargo:rerun-if-env-changed=RUSTTORRENT_UPDATE_KEY");
    println!("cargo:rerun-if-env-changed=RUSTTORRENT_UPDATE_URL");
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=icons/icon.ico");
        tauri_winres::WindowsResource::new()
            .set_icon("icons/icon.ico")
            .set("ProductName", "RustTorrent")
            .set("FileDescription", "RustTorrent")
            .set("CompanyName", "RustTorrent")
            .set_manifest(r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0"><trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo><application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings><dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness></windowsSettings></application></assembly>"#)
            .compile()
            .expect("No se pudieron compilar los recursos de Windows");
    }
}
