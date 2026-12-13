# third_party: PyroWave for the remote desktop

PyroWave (<https://github.com/Themaister/pyrowave>, Hans-Kristian Arntzen, **MIT**) is a GPU wavelet video codec
(Vulkan compute): every picture stands alone, ~2 ms to encode and ~2.5 ms to decode at 1920x1080 on an RTX 4070 SUPER
(the GPU itself needs ~0.2 ms; the rest is colour conversion, upload and read-back), and it targets 100+ Mbit/s on a
wired LAN. The remote desktop uses it when both PCs can (`src/pyrowave.rs`, `src/remote.rs`).

## What is here

| File | What |
|---|---|
| `lancc_pyrowave.cpp` | the small C ABI (7 functions, NV12 in / NV12 out) over PyroWave's own C API |
| `CMakeLists.txt` | builds `lancc_pyrowave.dll` (PyroWave + Granite's Vulkan layer + the wrapper, static C runtime) |
| `build-pyrowave.ps1` | fetches the sources at the pinned commits, builds the DLL into `bin\` (skips when up to date) |
| `NOTICE-PyroWave.txt` | the licence texts (MIT) of what is inside the DLL; shipped in the zip and written next to the extracted DLL |
| `pyrowave\`, `pyrowave-build\`, `bin\` | fetched sources, build folder, the built DLL: **not** in version control |

Pinned sources (all MIT; the Vulkan headers Apache-2.0 OR MIT):
PyroWave `a32b05e03d70826b19d4d11ff74fe166ed74371b` (2026-11-11),
Granite `53090429539bf3404250d18fe58db971f0907c04` (the commit PyroWave's `checkout_granite.sh` names; only `vulkan`, `util`, `math`),
volk `47cddf7ed97b94118a08aacb548a411188e016cc`, Vulkan-Headers `6802bb4733b63ed5efd3adb308a6c885ef180ea1`.

## Why a DLL embedded in the exe (and not linked in)

- The setup installs **one** `LAN Command Chat.exe`. `build.rs` embeds `bin\lancc_pyrowave.dll` with `include_bytes!`;
  the first use writes it to `%LOCALAPPDATA%\LAN Command Chat\pyrowave\lancc_pyrowave-<hash>.dll` (named after its content,
  per user, rewritten only when different) and loads it with `LoadLibrary`.
- The DLL needs only KERNEL32 and USER32 (C runtime linked in, like the app: `+crt-static`) and loads Vulkan itself at
  run time (volk). So a PC **without Vulkan** loads it fine and `pyrowave::available()` is just `false`.
- **No DLL built** (no Visual Studio C++ tools, no network for the first fetch): `build.rs` sees no file, the program
  builds and runs exactly as before, PyroWave reports "not included in this build". The Android build never sees any of it.
- Linking it statically instead would need CMake and MSVC inside every `cargo build`, a `cmake` build dependency, and the
  C++ runtime/toolset versions to match rustc's linker. A prebuilt DLL keeps `cargo build` and `cargo test` as they were.
- `LANCC_NO_PYROWAVE=1` in the environment turns PyroWave off (troubleshooting).

## Build

`powershell -ExecutionPolicy Bypass -File third_party\build-pyrowave.ps1 [-Force]` needs git and the Visual Studio C++
tools (Build Tools 2022 or newer with the CMake component, which brings Ninja). **No Vulkan SDK**: PyroWave's shaders are
precompiled. `build-release.ps1` runs it first (in its own PowerShell) and goes on without PyroWave if it can't.
Then `cargo build` embeds the DLL (`cargo:rerun-if-changed` watches `bin\`).

## Numbers (`cargo run --release --example video_bench [-- 2560x1440]`, RTX 4070 SUPER, hardware H.264 = NVENC)

1920x1080: PyroWave encode 2.0-2.4 ms, decode 2.3-2.7 ms at 100-400 KB per picture; H.264 encode 3.8-4.1 ms, decode 4.1-5.2 ms.
2560x1440: PyroWave 3.6-4.0 ms / 4.6-4.8 ms; H.264 6.5-6.9 ms / 6.4-9.0 ms.
PyroWave always fills its byte budget (an unchanged screen costs as much as a moving one, so the host sends nothing then),
H.264 sends 3-4 KB for a static or slightly changing screen. The presets are 0.05 / 0.1 / 0.2 bytes per pixel
(about 104 / 207 / 415 KB at 1080p; ~36 / ~40 / ~41 dB PSNR on a text screenshot).
