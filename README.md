# LAN Command Chat

Chat between PCs on the same local network for commands, code and screenshots — no internet, no accounts, no server.

[![Latest release](https://img.shields.io/github/v/release/Oneshotblu/LAN-Command-Chat)](https://github.com/Oneshotblu/LAN-Command-Chat/releases/latest) [![Downloads](https://img.shields.io/github/downloads/Oneshotblu/LAN-Command-Chat/total)](https://github.com/Oneshotblu/LAN-Command-Chat/releases/latest) [![License](https://img.shields.io/badge/license-MIT-green)](LICENSE) [![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011%20%7C%20Android-blue)](https://github.com/Oneshotblu/LAN-Command-Chat/releases/latest) [![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange)](https://www.rust-lang.org)

![LAN Command Chat](docs/screenshot.png)

## Features

- **Automatic LAN discovery** (UDP broadcast): name, IP, online/offline status and last activity.
- **One-to-one conversations** or sending to several selected PCs at once.
- **Formatted messages**: plain text, multi-line commands, bold/italic/lists, inline code and code blocks, with a prominent **Copy Command** button on every command block.
- **Screenshots**: paste from the clipboard, capture with crop, drag and drop. Previews open full size, images can be copied and saved; they are compressed before transfer with a progress bar.
- **Delivery status** (Sending / Delivered / Not delivered + Retry) and **Reply with Screenshot**.
- **Command mode** that keeps commands exactly as typed (indentation, tabs, special characters) and colours them like a code editor, both while typing and in the chat. Optional side panel that can be detached into its own window.
- **Searchable local history** in SQLite, desktop notifications, Do Not Disturb.
- **Settings**: display name, history folder, launch at startup, port, light/dark theme.
- **⚡ Run as admin** on received commands (Windows): after confirmation they run one after another in a single administrator PowerShell window; each queued command is signed (HMAC) with a per-session key.
- **Home bot** (🏠 Home chat): typed commands for the smart home, answered by Home Assistant on the LAN.
- **🖥 Remote control**: see another Windows PC's screen live and use its mouse and keyboard, after the person there clicks Allow (or with that PC's master password, plus optionally a code from an authenticator app). Only changed screen regions are sent; one monitor or all; pinch-to-zoom on phones; the shared PC shows an always-on-top bar with Pause control / Stop sharing.
- **Single app remote control**: share just one app from the other PC instead of the whole screen, in a normal resizable window with its own sound, menus and dialogs; the rest of that PC stays private.
- **Sound, clipboard and extras in remote control**: hear the controlled PC's sound on PC and Android, share copied text and pictures both ways, **Data saver** quality, 30/60 fps limit, automatic quality on slow networks, **Stats**, auto-reconnect, the controlled PC stays awake, mouse Back/Forward buttons.
- **Wake-on-LAN**: offline Windows PCs show a **Wake** button in their conversation to turn them on over the network (Wake-on-LAN must be enabled in BIOS/UEFI and in the network card settings).
- **Network check** that finds firewall blocks, Public networks, port clashes and more, and explains them in plain language with one-click fixes.
- **Updates** from GitHub releases, checked at start and every 6 hours (can be turned off); the installer is verified by size and SHA-256 before it runs.
- **Android app from the PC**: in Settings › Android app, **Get the Android app** shows a QR code to download the APK from this PC to a phone on the same Wi-Fi — no internet needed.
- **Dedicated setup program**: per-user install wizard, no administrator rights, update in place, uninstall from Windows Settings › Apps.

## Download

Binaries are **not stored in this repository** — get them from the [Releases page](https://github.com/Oneshotblu/LAN-Command-Chat/releases/latest) (`<version>` = release version, currently 1.4.0):

| Asset | What it is |
| --- | --- |
| [`LAN-Command-Chat-Setup-<version>.exe`](https://github.com/Oneshotblu/LAN-Command-Chat/releases/latest) | Windows installer (setup wizard, per user, no admin rights) |
| [`LAN-Command-Chat-<version>-win64.zip`](https://github.com/Oneshotblu/LAN-Command-Chat/releases/latest) | Windows portable build (program, install script, user guide) |
| [`LAN-Command-Chat-<version>.apk`](https://github.com/Oneshotblu/LAN-Command-Chat/releases/latest) | Android app (Android 8+, arm64 and x86_64) |

## Quick start

1. Download `LAN-Command-Chat-Setup-<version>.exe` and run it — it installs for the current user only, no administrator rights.
2. Install the app on the other PC (or phone) in the same Wi-Fi/LAN.
3. Both devices appear automatically in the computer list. Compare the safety code with the other person on first contact and accept the device.
4. Write your message or command — or paste a screenshot — and press Enter.

## Security & privacy

- **Everything stays on the LAN.** Nothing is uploaded anywhere; history, settings and images live in `%APPDATA%\LAN Command Chat`.
- **End-to-end encryption**: every message opens a Noise `XX` handshake with the two devices' long-term X25519 keys (forward secrecy), and the payload travels in ChaCha20-Poly1305 encrypted chunks.
- **Keys are pinned on first contact**, and a changed key is refused on both sides until the person accepts it after comparing the **safety code** shown on both devices.
- Remote control can additionally require the shared PC's master password (salted, 100 000-round SHA-256) and, optionally, a TOTP code from an authenticator app (two-step verification, QR code to scan). Repeated wrong attempts pause that device.

## Firewall

If Windows blocks the port, other PCs stay offline or sending fails:

- Check that the network is set to **Private** in Windows Settings — the Windows firewall prompt creates *Block* rules when it is cancelled, and those silently stop discovery and messaging.
- Open the app's **Network check**: it reads the firewall rules for this program and the network category, explains the problem in plain language and offers one-click fixes (an allow rule limited to the local subnet).
- Discovery uses UDP 47820 and messaging TCP 47821 by default; the port can be changed in Settings, and computers can also be added by IP for networks that drop broadcasts.

## Build from source

Requirements: Windows 10/11 x64, the Rust toolchain (`rustup`, stable, MSVC) and the Visual Studio Build Tools "Desktop development with C++" workload (needed by the bundled SQLite and the icon build script).

```powershell
cargo build --release      # -> target\release\lan_command_chat.exe
cargo test                 # unit + integration tests
```

Release package (tests, build and packaging into `dist\`):

```powershell
powershell -ExecutionPolicy Bypass -File .\build-release.ps1               # keep the current version
powershell -ExecutionPolicy Bypass -File .\build-release.ps1 -Bump patch   # 1.1.0 -> 1.1.1
powershell -ExecutionPolicy Bypass -File .\build-release.ps1 -Bump minor   # 1.1.0 -> 1.2.0
powershell -ExecutionPolicy Bypass -File .\build-release.ps1 -Bump major   # 1.1.0 -> 2.0.0
```

The version lives in `VERSION` (`MAJOR.MINOR.PATCH`) and is synced into `Cargo.toml`, `setup/Cargo.toml` and `android/Cargo.toml`. The script creates the installer, the portable zip and, when the Android toolchain is present, the APK.

The Android app is built from `android/` with `cargo-apk` (Android 8+, arm64 and x86_64); it reuses the core library and the `src/ui` screens unchanged.

Tests run over the loopback interface, so they need no firewall prompts.

## Project structure

```
LAN-Command-Chat/
├─ Cargo.toml              package + dependencies
├─ build.rs                embeds icon and version info in the .exe
├─ build-release.ps1       test, build and package a release into dist/
├─ setup/                  the setup program (per-user installer wizard)
├─ android/                the same program as an Android APK
├─ examples/               benchmarks and helper binaries
├─ third_party/            third-party code (PyroWave video codec)
├─ docs/                   screenshot used in this README
├─ assets/                 donation QR codes shown in this README
├─ tests/                  integration tests (all on 127.0.0.1)
└─ src/                    core library (lancc), Windows platform code and egui UI
```

## Documentation

Full user documentation: **[USER-GUIDE.md](USER-GUIDE.md)** — install, discovery, sending, home bot, remote control, settings and troubleshooting.

## License

MIT – see [LICENSE](LICENSE).


Satispay

Send a voluntary donation to:

@filippopanza

Scan the QR code below:

![Satispay donation QR code](assets/satispay-qr.png)

PayPal

Prefer PayPal? Scan the QR code below to make a voluntary contribution:

![PayPal donation QR code](assets/paypal-qr.png)

Thanks for your support!

Developed independently by Oneshotblu. Made with passion, shared freely.
