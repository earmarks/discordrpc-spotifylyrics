fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let manifest = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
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
</assembly>
"#;
    let manifest_path = out.join("app.manifest");
    std::fs::write(&manifest_path, manifest).unwrap();
    let rc_path = out.join("app.rc");
    let manifest_for_rc = manifest_path.display().to_string().replace('\\', "/");
    std::fs::write(&rc_path, format!("1 24 \"{}\"\n", manifest_for_rc)).unwrap();
    let obj_path = out.join("app_manifest.o");
    let status = std::process::Command::new("windres")
        .args([
            "-i",
            rc_path.to_str().unwrap(),
            "-o",
            obj_path.to_str().unwrap(),
            "--input-format=rc",
            "--output-format=coff",
        ])
        .status()
        .expect("failed to run windres for Windows manifest");
    assert!(status.success(), "windres failed");
    println!("cargo:rustc-link-arg={}", obj_path.display());
}
