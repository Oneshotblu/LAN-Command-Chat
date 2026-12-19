//! LAN Command Chat core library.
//!
//! Everything that is not drawing lives here so it can be tested without a window:
//! - [`crypto`]    device identity, Noise handshake parameters and safety codes
//! - [`protocol`]  wire formats (discovery announcements, message headers, acks)
//! - [`discovery`] UDP broadcast discovery of other PCs on the LAN
//! - [`transport`] encrypted TCP messaging (send / receive / progress / delivery acks)
//! - [`store`]     SQLite settings, trusted devices and searchable history
//! - [`imaging`]   screenshot compression and decoding
//! - [`markdown`]  the small formatting language used in messages
//! - [`netcheck`]  firewall / network-permission diagnosis with plain-language advice
//! - [`platform`]  Windows helpers (screen capture, launch at startup, shell open)
//! - [`install`]   the built-in per-user installer / uninstaller
//! - [`homebot`]   the local home bot (typed commands answered by Home Assistant on the LAN)
//! - [`pyrowave`]  GPU wavelet video for the remote desktop (optional, Windows with Vulkan)
//! - [`audio`]     the shared PC's sound for the remote desktop (loopback capture and playback)
//! - [`wol`]       Wake-on-LAN (turning an offline PC on from the network)

#[cfg(target_os = "android")]
pub mod android;
pub mod admin_input;
pub mod admin_shell;
pub mod apkshare;
pub mod audio;
pub mod crypto;
pub mod discovery;
pub mod frames;
pub mod highlight;
pub mod hostbar;
pub mod homebot;
pub mod imaging;
pub mod install;
pub mod markdown;
pub mod netcheck;
pub mod platform;
pub mod protocol;
pub mod pyrowave;
pub mod remote;
pub mod store;
pub mod sysinfo;
pub mod totp;
pub mod tray;
pub mod transport;
pub mod update;
pub mod video;
pub mod wol;

/// Product name shown in the UI, notifications and firewall rules.
pub const APP_NAME: &str = "LAN Command Chat";
/// UDP port used for discovery broadcasts (fixed so every PC can find every other PC).
pub const DISCOVERY_PORT: u16 = 47820;
/// Default TCP port for encrypted messages (changeable in Settings).
pub const DEFAULT_MESSAGE_PORT: u16 = 47821;

/// The product version, MAJOR.MINOR.PATCH (from the VERSION file, via build.rs).
pub const VERSION: &str = env!("LANCC_VERSION");

/// "1.1.0" — shown in Settings › About and embedded in the .exe / .apk.
pub fn version_label() -> String {
    VERSION.to_string()
}

/// Current time in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The name Windows uses for this computer.
pub fn computer_name() -> String {
    #[cfg(target_os = "android")]
    if let Some(n) = android::device_name() {
        return n;
    }
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "This PC".to_string())
}
