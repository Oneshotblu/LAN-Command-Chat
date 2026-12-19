//! Packs the program into the setup: the release .exe is compressed and embedded, together
//! with the user guide, the icon, the version information and a manifest that runs the setup
//! *without* asking for administrator rights (it installs for the current user only).
//!
//! The program is taken from `LANCC_SETUP_PAYLOAD` (set by build-release.ps1), or else from the
//! usual release folders. Without it the setup still builds, but only reports that it's empty.

use std::path::{Path, PathBuf};

include!("../build_icon.rs");

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let app = manifest_dir.parent().unwrap().to_path_buf();
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=setup.manifest");
    println!("cargo:rerun-if-env-changed=LANCC_SETUP_PAYLOAD");
    println!("cargo:rerun-if-env-changed=LANCC_SETUP_APK");

    // The one version, MAJOR.MINOR.PATCH, kept in ../VERSION (the app's).
    let version_file = app.join("VERSION");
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

    // The program, compressed.
    let candidates: Vec<PathBuf> = std::env::var("LANCC_SETUP_PAYLOAD")
        .ok()
        .map(PathBuf::from)
        .into_iter()
        .chain([app.join("target/pkg/release/lan_command_chat.exe"), app.join("target/release/lan_command_chat.exe")])
        .collect();
    let payload = candidates.iter().find(|p| p.is_file());
    let packed = match payload {
        Some(p) => {
            println!("cargo:rerun-if-changed={}", p.display());
            let data = std::fs::read(p).expect("reading the program");
            miniz_oxide::deflate::compress_to_vec(&data, 9)
        }
        None => {
            println!("cargo:warning=no program found to put in the setup (set LANCC_SETUP_PAYLOAD)");
            Vec::new()
        }
    };
    std::fs::write(out.join("payload.deflate"), packed).unwrap();

    // The Android app, compressed (empty when the release was built without it).
    let apk_candidates: Vec<PathBuf> = std::env::var("LANCC_SETUP_APK")
        .ok()
        .map(PathBuf::from)
        .into_iter()
        .chain([
            app.join("dist").join(format!("LAN-Command-Chat-{version}.apk")),
            app.join("android/target/release/apk/LAN-Command-Chat.apk"),
        ])
        .collect();
    let apk = apk_candidates.iter().find(|p| p.is_file());
    let packed_apk = match apk {
        Some(p) => {
            println!("cargo:rerun-if-changed={}", p.display());
            let data = std::fs::read(p).expect("reading the Android app");
            miniz_oxide::deflate::compress_to_vec(&data, 9)
        }
        None => {
            println!("cargo:warning=no Android app found to put in the setup (set LANCC_SETUP_APK)");
            Vec::new()
        }
    };
    std::fs::write(out.join("apk.deflate"), packed_apk).unwrap();

    let guide = app.join("USER-GUIDE.md");
    println!("cargo:rerun-if-changed={}", guide.display());
    std::fs::write(out.join("USER-GUIDE.md"), std::fs::read(&guide).unwrap_or_default()).unwrap();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ico = out.join("setup.ico");
    if let Err(e) = write_ico(&ico, &[16, 24, 32, 48, 64, 128, 256]) {
        println!("cargo:warning=couldn't create icon: {e}");
        return;
    }
    let packed_ver = (major << 48) | (minor << 32) | (patch << 16);
    let manifest = std::fs::read_to_string(manifest_dir.join("setup.manifest")).unwrap();
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().unwrap())
        .set_manifest(&manifest)
        .set("ProductName", "LAN Command Chat")
        .set("FileDescription", &format!("LAN Command Chat {version} Setup"))
        .set("CompanyName", "LAN Command Chat")
        .set("LegalCopyright", "LAN Command Chat")
        .set("FileVersion", &format!("{version}.0"))
        .set("ProductVersion", &version)
        .set("OriginalFilename", &format!("LAN-Command-Chat-Setup-{version}.exe"))
        .set_version_info(winresource::VersionInfo::FILEVERSION, packed_ver)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed_ver);
    if let Err(e) = res.compile() {
        println!("cargo:warning=icon/manifest not embedded (Windows resource compiler unavailable): {e}");
    }
    let _ = Path::new("");
}
