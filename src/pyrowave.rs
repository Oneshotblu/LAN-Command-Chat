//! PyroWave video for the remote desktop: a wavelet codec that runs on the graphics card (Vulkan
//! compute) and is made for very fast encode and decode at high bit rates on a wired LAN
//! (<https://github.com/Themaister/pyrowave>, MIT). Every picture stands on its own (no key frames).
//!
//! PyroWave is optional at run time. It lives in `lancc_pyrowave.dll` (built by
//! `third_party/build-pyrowave.ps1`), which `build.rs` embeds in the program when it exists. The first
//! use writes it next to the program's other data and loads it with `LoadLibrary`, so the one
//! `.exe` stays the only file to install, and a PC without Vulkan, a build without the DLL and
//! every non-Windows target simply get `Err(..)` / `available() == false`.

use std::ffi::c_void;

use crate::video::{bgra_to_nv12, nv12_to_rgba};

/// The functions of `lancc_pyrowave.dll` (`third_party/lancc_pyrowave.cpp`).
struct Api {
    probe: unsafe extern "C" fn() -> i32,
    enc_new: unsafe extern "C" fn(i32, i32, *mut i32) -> *mut c_void,
    enc_encode: unsafe extern "C" fn(*mut c_void, *const u8, usize, *const u8, usize, usize, *mut *const u8, *mut usize) -> i32,
    enc_free: unsafe extern "C" fn(*mut c_void),
    dec_new: unsafe extern "C" fn(i32, i32, *mut i32) -> *mut c_void,
    dec_decode: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut u8, usize, *mut u8, usize) -> i32,
    dec_free: unsafe extern "C" fn(*mut c_void),
}

/// The largest picture (in pixels) taken: a host can't make a viewer allocate gigabytes.
const MAX_PIXELS: u64 = 40_000_000;

/// PyroWave pictures have even sides, at least 16 pixels.
fn size_ok(width: u32, height: u32) -> bool {
    width >= 16 && height >= 16 && width % 2 == 0 && height % 2 == 0 && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

fn code_text(code: i32) -> String {
    match code {
        -5 => "no usable Vulkan graphics driver".to_string(),
        -4 => "the graphics card is out of memory".to_string(),
        -2 => "invalid picture size or data".to_string(),
        c => format!("PyroWave error {c}"),
    }
}

#[cfg(all(windows, pyrowave_embedded))]
mod load {
    use super::Api;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    /// The DLL, inside the program, and the licence texts (MIT) of what is in it, which travel with it.
    static DLL: &[u8] = include_bytes!(env!("LANCC_PYROWAVE_DLL"));
    static NOTICE: &str = include_str!("../third_party/NOTICE-PyroWave.txt");

    /// Where the embedded DLL is written: `%LOCALAPPDATA%\LAN Command Chat\pyrowave`, in a file named
    /// after its content (a new version of the program brings its own copy; a per-user folder
    /// that other users can't write to).
    fn target() -> PathBuf {
        use sha2::{Digest, Sha256};
        let dir = directories::ProjectDirs::from("", "", crate::APP_NAME)
            .and_then(|d| d.data_local_dir().parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| std::env::temp_dir().join(crate::APP_NAME))
            .join("pyrowave");
        let hash = Sha256::digest(DLL);
        dir.join(format!("lancc_pyrowave-{}.dll", crate::crypto::to_hex(&hash[..8])))
    }

    fn extract() -> Result<PathBuf, String> {
        let path = target();
        if std::fs::read(&path).is_ok_and(|have| have == DLL) {
            return Ok(path);
        }
        let dir = path.parent().ok_or("no folder")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
        let _ = std::fs::write(dir.join("NOTICE-PyroWave.txt"), NOTICE);
        // Written under another name first, so a second copy of the program never sees half a file.
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, DLL).map_err(|e| format!("couldn't write {}: {e}", tmp.display()))?;
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            // Another copy of the program put it there first (and has it loaded): that one is fine.
            if !std::fs::read(&path).is_ok_and(|have| have == DLL) {
                return Err(format!("couldn't write {}", path.display()));
            }
        }
        Ok(path)
    }

    pub(super) fn api() -> Result<Api, String> {
        let path = extract()?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated path; the DLL is ours, with exactly these exports.
        unsafe {
            let m = LoadLibraryW(wide.as_ptr());
            if m.is_null() {
                return Err(format!("couldn't load {}", path.display()));
            }
            macro_rules! sym {
                ($name:literal) => {
                    match GetProcAddress(m, concat!($name, "\0").as_ptr()) {
                        Some(f) => std::mem::transmute(f),
                        None => return Err(format!("{} has no {}", path.display(), $name)),
                    }
                };
            }
            Ok(Api {
                probe: sym!("lpw_probe"),
                enc_new: sym!("lpw_enc_new"),
                enc_encode: sym!("lpw_enc_encode"),
                enc_free: sym!("lpw_enc_free"),
                dec_new: sym!("lpw_dec_new"),
                dec_decode: sym!("lpw_dec_decode"),
                dec_free: sym!("lpw_dec_free"),
            })
        }
    }
}

#[cfg(not(all(windows, pyrowave_embedded)))]
mod load {
    pub(super) fn api() -> Result<super::Api, String> {
        Err("PyroWave isn't included in this build".into())
    }
}

/// The loaded DLL (loaded once; the error stays if it can't be).
fn api() -> Result<&'static Api, String> {
    static API: std::sync::OnceLock<Result<Api, String>> = std::sync::OnceLock::new();
    API.get_or_init(load::api).as_ref().map_err(|e| e.clone())
}

/// Can this PC use PyroWave: is it in this build, and can a Vulkan device be made? Tried once,
/// then remembered. Setting `LANCC_NO_PYROWAVE=1` turns it off (for troubleshooting).
pub fn available() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| std::env::var_os("LANCC_NO_PYROWAVE").is_none() && check().is_ok())
}

/// Like [`available`] but says why not (and doesn't remember anything).
pub fn check() -> Result<(), String> {
    let api = api()?;
    // SAFETY: plain call into the DLL.
    match unsafe { (api.probe)() } {
        0 => Ok(()),
        c => Err(code_text(c)),
    }
}

/// Encodes BGRA pictures of one size into PyroWave pictures of at most `budget` bytes.
pub struct PyroEncoder {
    api: &'static Api,
    handle: *mut c_void,
    width: u32,
    height: u32,
    budget: usize,
}

// SAFETY: the DLL serialises all calls with one lock; the handle isn't tied to a thread.
unsafe impl Send for PyroEncoder {}

impl PyroEncoder {
    /// `width` and `height` must be even and at least 16.
    pub fn new(width: u32, height: u32, budget: usize) -> Result<PyroEncoder, String> {
        if !size_ok(width, height) {
            return Err(code_text(-2));
        }
        let api = api()?;
        let mut err = 0i32;
        // SAFETY: plain call; `err` is a valid out pointer.
        let handle = unsafe { (api.enc_new)(width as i32, height as i32, &mut err) };
        if handle.is_null() {
            return Err(code_text(err));
        }
        Ok(PyroEncoder { api, handle, width, height, budget: budget.max(1024) })
    }

    pub fn name(&self) -> &str {
        "PyroWave"
    }

    /// One whole picture (`width` x `height` BGRA) as a PyroWave picture.
    pub fn encode(&mut self, bgra: &[u8]) -> Result<Vec<u8>, String> {
        let (w, h) = (self.width as usize, self.height as usize);
        if bgra.len() < w * h * 4 {
            return Err("the picture is smaller than the encoder".into());
        }
        let nv12 = bgra_to_nv12(bgra, self.width, self.height);
        let (mut out, mut len) = (std::ptr::null::<u8>(), 0usize);
        // SAFETY: `nv12` holds the Y plane (w*h) and the CbCr plane (w*h/2), both with stride `w`; the
        // returned pointer stays valid until the next call on this encoder, and is copied right away.
        let code = unsafe { (self.api.enc_encode)(self.handle, nv12.as_ptr(), w, nv12.as_ptr().add(w * h), w, self.budget, &mut out, &mut len) };
        if code != 0 {
            return Err(code_text(code));
        }
        if out.is_null() || len == 0 {
            return Err("PyroWave made an empty picture".into());
        }
        // SAFETY: see above.
        Ok(unsafe { std::slice::from_raw_parts(out, len) }.to_vec())
    }
}

impl Drop for PyroEncoder {
    fn drop(&mut self) {
        // SAFETY: the handle came from `enc_new` and is freed once.
        unsafe { (self.api.enc_free)(self.handle) }
    }
}

/// Decodes PyroWave pictures of one size.
pub struct PyroDecoder {
    api: &'static Api,
    handle: *mut c_void,
    width: u32,
    height: u32,
}

// SAFETY: as for the encoder.
unsafe impl Send for PyroDecoder {}

impl PyroDecoder {
    pub fn new(width: u32, height: u32) -> Result<PyroDecoder, String> {
        if !size_ok(width, height) {
            return Err(code_text(-2));
        }
        let api = api()?;
        let mut err = 0i32;
        // SAFETY: plain call; `err` is a valid out pointer.
        let handle = unsafe { (api.dec_new)(width as i32, height as i32, &mut err) };
        if handle.is_null() {
            return Err(code_text(err));
        }
        Ok(PyroDecoder { api, handle, width, height })
    }

    /// One PyroWave picture as RGBA (alpha 255), the same shape the H.264 decoder gives.
    pub fn decode(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut nv12 = vec![0u8; w * h * 3 / 2];
        let (y, uv) = nv12.split_at_mut(w * h);
        // SAFETY: `y` holds w*h bytes and `uv` w*h/2, both with stride `w`.
        let code = unsafe { (self.api.dec_decode)(self.handle, data.as_ptr(), data.len(), y.as_mut_ptr(), w, uv.as_mut_ptr(), w) };
        if code != 0 {
            return Err(code_text(code));
        }
        Ok(nv12_to_rgba(&nv12, self.width, self.height, w))
    }
}

impl Drop for PyroDecoder {
    fn drop(&mut self) {
        // SAFETY: the handle came from `dec_new` and is freed once.
        unsafe { (self.api.dec_free)(self.handle) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen-like picture: flat colours, text-like stripes, a gradient.
    fn picture(w: usize, h: usize) -> Vec<u8> {
        let mut bgra = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let v = if (x / 6 + y / 11) % 5 == 0 { 20 } else { 235 };
                bgra[i..i + 4].copy_from_slice(&[(x * 255 / w) as u8, v, (y * 255 / h) as u8, 255]);
            }
        }
        bgra
    }

    #[test]
    fn round_trip_keeps_the_picture() {
        let t = std::time::Instant::now();
        if !available() {
            println!("NOTE: PyroWave isn't available here ({:?}), test skipped", check().err());
            return;
        }
        println!("first use (DLL out of the program, loaded, a Vulkan device made and dropped): {:?}", t.elapsed());
        let (w, h) = (640usize, 360usize);
        let bgra = picture(w, h);
        let mut enc = PyroEncoder::new(w as u32, h as u32, 200_000).expect("encoder");
        let mut dec = PyroDecoder::new(w as u32, h as u32).expect("decoder");
        let data = enc.encode(&bgra).expect("encode");
        assert!(data.len() <= 200_000 + 4096, "stays near its budget: {}", data.len());
        let rgba = dec.decode(&data).expect("decode");
        assert_eq!(rgba.len(), w * h * 4);
        let mut worst = 0i32;
        let mut sum = 0u64;
        for (a, b) in rgba.chunks_exact(4).zip(bgra.chunks_exact(4)) {
            for (x, y) in [(a[0], b[2]), (a[1], b[1]), (a[2], b[0])] {
                let d = (x as i32 - y as i32).abs();
                worst = worst.max(d);
                sum += d as u64;
            }
        }
        let mean = sum as f64 / (w * h * 3) as f64;
        println!("{} bytes, mean error {mean:.2}, worst {worst}", data.len());
        assert!(mean < 6.0, "mean error {mean}"); // (a harsh picture: stripes every few pixels)
        // Garbage and wrong sizes are errors, not crashes.
        assert!(dec.decode(&[1, 2, 3, 4]).is_err());
        assert!(PyroEncoder::new(15, 16, 1000).is_err());
    }
}
