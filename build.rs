//! Embeds the program icon and version information into the Windows .exe.
//! If the Windows resource compiler isn't available the build still succeeds
//! (the window icon is set at runtime anyway).

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The one version, MAJOR.MINOR.PATCH, kept in VERSION next to Cargo.toml.
    let version_file = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("VERSION");
    println!("cargo:rerun-if-changed={}", version_file.display());
    let version = std::fs::read_to_string(&version_file)
        .unwrap_or_else(|e| panic!("reading VERSION ({}): {e}", version_file.display()))
        .trim()
        .to_string();
    let mut parts = version.split('.').map(|p| p.parse::<u64>());
    let (major, minor, patch) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c)), None) => (a, b, c),
        _ => panic!("VERSION must be MAJOR.MINOR.PATCH, found {version:?}"),
    };
    println!("cargo:rustc-env=LANCC_VERSION={version}");

    // PyroWave: when third_party\bin\lancc_pyrowave.dll was built (third_party\build-pyrowave.ps1) it is
    // embedded in the program; without it everything builds and runs, just without PyroWave.
    println!("cargo::rustc-check-cfg=cfg(pyrowave_embedded)");
    let bin_dir = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("third_party").join("bin");
    let _ = std::fs::create_dir_all(&bin_dir); // (so cargo can watch the folder even when the DLL isn't built yet)
    println!("cargo:rerun-if-changed={}", bin_dir.display());
    let dll = bin_dir.join("lancc_pyrowave.dll");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && dll.exists() {
        println!("cargo:rustc-cfg=pyrowave_embedded");
        println!("cargo:rustc-env=LANCC_PYROWAVE_DLL={}", dll.display());
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let ico = Path::new(&out).join("app.ico");
    if let Err(e) = write_ico(&ico, &[16, 24, 32, 48, 64, 128, 256]) {
        println!("cargo:warning=couldn't create icon: {e}");
        return;
    }
    let packed = (major << 48) | (minor << 32) | (patch << 16);
    let file_version = format!("{version}.0");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().unwrap())
        .set("ProductName", "LAN Command Chat")
        .set("FileDescription", &format!("LAN Command Chat {version}"))
        .set("CompanyName", "LAN Command Chat")
        .set("LegalCopyright", "LAN Command Chat")
        .set("FileVersion", &file_version)
        .set("ProductVersion", &version)
        .set("OriginalFilename", &format!("LAN-Command-Chat-{version}.exe"))
        .set_version_info(winresource::VersionInfo::FILEVERSION, packed)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
    if let Err(e) = res.compile() {
        println!("cargo:warning=icon not embedded (Windows resource compiler unavailable): {e}");
    }
}

include!("build_icon.rs");
