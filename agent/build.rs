fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    windows_resources();
}

/// Give the Windows executable its icon, version information (taken from
/// Cargo.toml) and an application manifest that opts in to Common Controls v6,
/// so the tray menu uses the current Windows visual style.
#[cfg(windows)]
fn windows_resources() {
    const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
</assembly>"#;

    println!("cargo:rerun-if-changed=icons/icon.ico");
    let mut res = tauri_winres::WindowsResource::new();
    res.set_icon("icons/icon.ico")
        .set("ProductName", "PrintBridge")
        .set("FileDescription", "PrintBridge Agent")
        .set_manifest(MANIFEST);
    if let Err(e) = res.compile() {
        panic!("failed to embed Windows resources: {}", e);
    }
}
