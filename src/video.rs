//! Hardware H.264 encode/decode through Windows Media Foundation.
//!
//! On non-Windows targets the same API is provided but returns `Err("not available")`.

// ---------------------------------------------------------------------------
// Colour conversion (pure Rust, works on every target)
// ---------------------------------------------------------------------------

#[inline]
fn clamp8(v: i32) -> u8 {
    if v < 0 { 0 } else if v > 255 { 255 } else { v as u8 }
}

/// Pictures with at least this many pixels are converted on several cores.
const PARALLEL_PIXELS: usize = 300_000;

/// Max threads to use for parallel work: half the cores, at least 1, at most 4.
pub fn max_parallel() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / 2
        .max(1)
        .min(4)
}

fn bands(pixels: usize) -> usize {
    if pixels < PARALLEL_PIXELS { 1 } else { max_parallel() }
}

/// BGRA -> NV12 (BT.709, limited range). `width`/`height` must be even. Big pictures are
/// converted in bands of rows on all cores.
pub fn bgra_to_nv12(bgra: &[u8], width: u32, height: u32) -> Vec<u8> {
    bgra_to_nv12_in(bgra, width, height, bands(width as usize * height as usize))
}

fn bgra_to_nv12_in(bgra: &[u8], width: u32, height: u32, n_bands: usize) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w.saturating_mul(h).saturating_mul(3) / 2];
    if w == 0 || h == 0 || (w & 1) != 0 || (h & 1) != 0 || bgra.len() < w * h * 4 {
        return out;
    }
    let (luma, chroma) = out.split_at_mut(w * h);
    let pairs_per_band = (h / 2).div_ceil(n_bands.max(1));
    std::thread::scope(|s| {
        for (i, (y_rows, uv_rows)) in luma.chunks_mut(pairs_per_band * 2 * w).zip(chroma.chunks_mut(pairs_per_band * w)).enumerate() {
            let y0 = i * pairs_per_band * 2;
            if n_bands <= 1 {
                nv12_rows(bgra, w, y0, y_rows, uv_rows);
            } else {
                s.spawn(move || nv12_rows(bgra, w, y0, y_rows, uv_rows));
            }
        }
    });
    out
}

/// The NV12 rows for source rows `y0..` (an even count): `y_rows` is their luma, `uv_rows` their chroma.
fn nv12_rows(bgra: &[u8], w: usize, y0: usize, y_rows: &mut [u8], uv_rows: &mut [u8]) {
    // Y = 16 + 219/255 * (0.2126 R + 0.7152 G + 0.0722 B), approximated in 1/256 steps.
    for (ry, dst) in y_rows.chunks_exact_mut(w).enumerate() {
        let src = &bgra[(y0 + ry) * w * 4..(y0 + ry + 1) * w * 4];
        for (d, p) in dst.iter_mut().zip(src.chunks_exact(4)) {
            let (b, g, r) = (p[0] as i32, p[1] as i32, p[2] as i32);
            *d = clamp8(16 + ((47 * r + 157 * g + 16 * b + 128) >> 8));
        }
    }
    // U/V are subsampled 2x2; each pair is stored interleaved with a row stride of `w` bytes.
    for (pair, dst) in uv_rows.chunks_exact_mut(w).enumerate() {
        let y = y0 + pair * 2;
        let top = &bgra[y * w * 4..(y + 1) * w * 4];
        let bottom = &bgra[(y + 1) * w * 4..(y + 2) * w * 4];
        for (d, (a, b)) in dst.chunks_exact_mut(2).zip(top.chunks_exact(8).zip(bottom.chunks_exact(8))) {
            let (mut u, mut v) = (0i32, 0i32);
            for p in a.chunks_exact(4).chain(b.chunks_exact(4)) {
                let (b, g, r) = (p[0] as i32, p[1] as i32, p[2] as i32);
                u += 128 + ((-26 * r - 87 * g + 112 * b + 128) >> 8);
                v += 128 + ((112 * r - 102 * g - 10 * b + 128) >> 8);
            }
            d[0] = clamp8((u + 2) >> 2);
            d[1] = clamp8((v + 2) >> 2);
        }
    }
}

/// NV12 (with row stride) -> RGBA, alpha = 255. BT.709 limited range. Big pictures are converted
/// in bands of rows on all cores.
pub fn nv12_to_rgba(nv12: &[u8], width: u32, height: u32, stride: usize) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    if w == 0 || h == 0 || (w & 1) != 0 || (h & 1) != 0 {
        return out;
    }
    let s = if stride < w { w } else { stride };
    let uv_off = s.saturating_mul(h);
    let row = |y: usize, o: &mut [u8]| {
        for (x, px) in o.chunks_exact_mut(4).enumerate() {
            let yv = nv12.get(y * s + x).copied().unwrap_or(16) as i32 - 16;
            let ui = uv_off + (y / 2) * s + (x & !1);
            let u = nv12.get(ui).copied().unwrap_or(128) as i32 - 128;
            let v = nv12.get(ui + 1).copied().unwrap_or(128) as i32 - 128;
            let c = (yv * 298) >> 8;
            px[0] = clamp8(c + ((v * 459) >> 8));
            px[1] = clamp8(c - ((u * 55) >> 8) - ((v * 136) >> 8));
            px[2] = clamp8(c + ((u * 541) >> 8));
            px[3] = 255;
        }
    };
    let n_bands = max_parallel();
    let rows_per_band = h.div_ceil(n_bands);
    let row = &row;
    std::thread::scope(|sc| {
        for (i, chunk) in out.chunks_mut(rows_per_band * w * 4).enumerate() {
            let mut work = move || {
                for (r, o) in chunk.chunks_exact_mut(w * 4).enumerate() {
                    row(i * rows_per_band + r, o);
                }
            };
            if n_bands <= 1 {
                work();
            } else {
                sc.spawn(work);
            }
        }
    });
    out
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::mem::ManuallyDrop;
    use std::ptr;
    use std::sync::OnceLock;

    use windows::Win32::Foundation::VARIANT_BOOL;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VT_BOOL, VT_UI4};
    use windows::core::{GUID, Interface};

    use super::{bgra_to_nv12, nv12_to_rgba};

    static MF_INIT: OnceLock<Result<(), String>> = OnceLock::new();

    fn init_mf() -> Result<(), String> {
        MF_INIT
            .get_or_init(|| {
                // SAFETY: CoInitializeEx may be called by any thread; errors (e.g. already
                // initialized) are intentionally ignored.
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                // SAFETY: MFStartup takes constant version/flags and has no out pointers.
                unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(|e| format!("MFStartup: {e:?}")) }
            })
            .clone()
    }

    fn init_com() {
        // SAFETY: COM init is idempotent per thread; failures are ignored.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }

    fn err(context: &str, e: windows::core::Error) -> String {
        format!("{context}: {e:?}")
    }

    /// Enumerate MFTs and take ownership of the returned activate objects.
    unsafe fn enum_mfts(
        category: GUID,
        flags: MFT_ENUM_FLAG,
        input: Option<MFT_REGISTER_TYPE_INFO>,
        output: Option<MFT_REGISTER_TYPE_INFO>,
    ) -> Result<Vec<IMFActivate>, String> {
        let ip = input.as_ref().map_or(ptr::null(), |v| v as *const _);
        let op = output.as_ref().map_or(ptr::null(), |v| v as *const _);
        let mut list: *mut Option<IMFActivate> = ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: `list`/`count` are valid out pointers; the type infos are valid or null.
        unsafe {
            MFTEnumEx(category, flags, Some(ip), Some(op), &mut list, &mut count)
                .map_err(|e| err("MFTEnumEx", e))?;
            let mut result = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                // SAFETY: MFTEnumEx allocated `count` consecutive IMFActivate pointers.
                let activate = ptr::read(list.add(i));
                if let Some(a) = activate {
                    result.push(a);
                }
            }
            if !list.is_null() {
                // SAFETY: the array was allocated by MFTEnumEx with CoTaskMemAlloc.
                CoTaskMemFree(Some(list as *const c_void));
            }
            Ok(result)
        }
    }

    fn friendly_name(activate: &IMFActivate) -> String {
        let mut buf = [0u16; 256];
        let mut len = 0u32;
        // SAFETY: buffer is writable and length is a valid out pointer.
        if unsafe { activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, Some(&mut len)) }.is_ok()
        {
            String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
        } else {
            String::from("Media Foundation transform")
        }
    }

    fn make_type(subtype: GUID, w: u32, h: u32, fps: u32, bitrate: u32, h264: bool) -> Result<IMFMediaType, String> {
        // SAFETY: MFCreateMediaType takes no arguments.
        let mt = unsafe { MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e)) }?;
        // SAFETY: all GUID keys are static constants and values are plain scalars.
        unsafe {
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| err("SetGUID", e))?;
            mt.SetGUID(&MF_MT_SUBTYPE, &subtype).map_err(|e| err("SetGUID", e))?;
            mt.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64).map_err(|e| err("SetUINT64", e))?;
            mt.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1).map_err(|e| err("SetUINT64", e))?;
            mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).map_err(|e| err("SetUINT64", e))?;
            mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| err("SetUINT32", e))?;
            if h264 {
                mt.SetUINT32(&MF_MT_AVG_BITRATE, bitrate).map_err(|e| err("SetUINT32", e))?;
                mt.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)
                    .map_err(|e| err("SetUINT32", e))?;
            }
        }
        Ok(mt)
    }

    fn var_u32(value: u32) -> VARIANT {
        let mut v = VARIANT::default();
        // SAFETY: freshly zero-initialized VARIANT; writing its type tag and union payload.
        unsafe {
            let inner: &mut VARIANT_0_0 = &mut v.Anonymous.Anonymous;
            inner.vt = VT_UI4;
            inner.Anonymous.lVal = value as i32;
        }
        v
    }

    fn var_bool(value: bool) -> VARIANT {
        let mut v = VARIANT::default();
        // SAFETY: freshly zero-initialized VARIANT; writing its type tag and union payload.
        unsafe {
            let inner: &mut VARIANT_0_0 = &mut v.Anonymous.Anonymous;
            inner.vt = VT_BOOL;
            inner.Anonymous.boolVal = VARIANT_BOOL(if value { -1 } else { 0 });
        }
        v
    }

    fn set_codec(codec: &ICodecAPI, key: &GUID, value: VARIANT) {
        // SAFETY: key and value are valid references; the call is best-effort.
        let _ = unsafe { codec.SetValue(key, &value) };
    }

    fn make_sample(data: &[u8], time: i64) -> Result<IMFSample, String> {
        // SAFETY: MFCreateSample/MFCreateMemoryBuffer take no input pointers.
        let sample = unsafe { MFCreateSample().map_err(|e| err("MFCreateSample", e)) }?;
        let buffer = unsafe { MFCreateMemoryBuffer(data.len() as u32).map_err(|e| err("MFCreateMemoryBuffer", e)) }?;
        // SAFETY: `data` is readable for its length; Lock returns a writable pointer of at least that size.
        unsafe {
            let mut dst = ptr::null_mut();
            buffer.Lock(&mut dst, None, None).map_err(|e| err("Lock", e))?;
            if !dst.is_null() && !data.is_empty() {
                ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            }
            buffer.Unlock().map_err(|e| err("Unlock", e))?;
            buffer.SetCurrentLength(data.len() as u32).map_err(|e| err("SetCurrentLength", e))?;
        }
        // SAFETY: `sample` owns a fresh sample and takes ownership of the buffer reference.
        unsafe { sample.AddBuffer(&buffer).map_err(|e| err("AddBuffer", e)) }?;
        // SAFETY: scalar timestamps, no pointers.
        unsafe {
            sample.SetSampleTime(time).map_err(|e| err("SetSampleTime", e))?;
            sample.SetSampleDuration(10_000_000 / 60).map_err(|e| err("SetSampleDuration", e))?;
        }
        Ok(sample)
    }

    fn is_stream_change(e: &windows::core::Error) -> bool {
        e.code() == MF_E_TRANSFORM_STREAM_CHANGE
    }
    fn needs_more_input(e: &windows::core::Error) -> bool {
        e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT
    }

    // -----------------------------------------------------------------------
    // Encoder
    // -----------------------------------------------------------------------

    pub struct H264Encoder {
        transform: IMFTransform,
        codec: Option<ICodecAPI>,
        events: Option<IMFMediaEventGenerator>,
        is_async: bool,
        name: String,
        hardware: bool,
        width: u32,
        height: u32,
        fps: u32,
        frame_index: u64,
        out_info: MFT_OUTPUT_STREAM_INFO,
        need_input_ready: bool,
    }

    impl H264Encoder {
        pub fn new(width: u32, height: u32, fps: u32, bitrate_kbps: u32) -> Result<H264Encoder, String> {
            init_mf()?;
            init_com();
            let w = width & !1;
            let h = height & !1;
            let fps = fps.clamp(1, 120);
            let bitrate = bitrate_kbps.saturating_mul(1000);
            let h264_out = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };

            // Prefer hardware MFTs (NVENC / Quick Sync / AMF).
            // SAFETY: type info is passed by pointer for the duration of the call.
            if let Ok(activates) = unsafe {
                enum_mfts(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, None, Some(h264_out))
            } {
                for activate in activates {
                    if let Ok(enc) = Self::from_activate(activate, w, h, fps, bitrate, true) {
                        return Ok(enc);
                    }
                }
            }

            // Fall back to Microsoft's software H.264 encoder MFT.
            let activates = unsafe {
                enum_mfts(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, None, Some(h264_out))
            }?;
            let mut last_error = String::from("no usable H.264 encoder MFT");
            for activate in activates {
                match Self::from_activate(activate, w, h, fps, bitrate, false) {
                    Ok(enc) => return Ok(enc),
                    Err(e) => last_error = e,
                }
            }
            Err(last_error)
        }

        fn from_activate(
            activate: IMFActivate,
            w: u32,
            h: u32,
            fps: u32,
            bitrate: u32,
            hardware: bool,
        ) -> Result<H264Encoder, String> {
            let name = friendly_name(&activate);
            // SAFETY: ActivateObject creates a COM object via a valid IID.
            let transform: IMFTransform = unsafe { activate.ActivateObject().map_err(|e| err("ActivateObject", e)) }?;

            // SAFETY: GetAttributes returns the MFT's own attribute store.
            let attrs = unsafe { transform.GetAttributes().map_err(|e| err("GetAttributes", e)) }?;
            // SAFETY: attribute key is a static GUID, value is a scalar out parameter.
            let is_async = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0;
            if is_async {
                // SAFETY: required to drive an asynchronous MFT with GetEvent.
                let _ = unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) };
            }
            // SAFETY: MFT attribute; tells hardware encoders to disable reorder buffers.
            let _ = unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) };

            // Output type first, then input type (required by H.264 encoder MFTs).
            let out_type = make_type(MFVideoFormat_H264, w, h, fps, bitrate, true)?;
            // SAFETY: `out_type` is a valid IMFMediaType; stream id 0 and flags 0.
            unsafe { transform.SetOutputType(0, &out_type, 0).map_err(|e| err("SetOutputType", e)) }?;
            let in_type = make_type(MFVideoFormat_NV12, w, h, fps, bitrate, false)?;
            // SAFETY: `in_type` is a valid IMFMediaType.
            unsafe { transform.SetInputType(0, &in_type, 0).map_err(|e| err("SetInputType", e)) }?;

            // QueryInterface for ICodecAPI; failure simply skips optional settings.
            let codec: Option<ICodecAPI> = transform.cast().ok();
            if let Some(c) = &codec {
                set_codec(c, &CODECAPI_AVLowLatencyMode, var_bool(true));
                set_codec(c, &CODECAPI_AVEncCommonLowLatency, var_bool(true));
                set_codec(c, &CODECAPI_AVEncCommonRateControlMode, var_u32(eAVEncCommonRateControlMode_LowDelayVBR.0 as u32));
                set_codec(c, &CODECAPI_AVEncMPVGOPSize, var_u32(fps.saturating_mul(2)));
                set_codec(c, &CODECAPI_AVEncMPVDefaultBPictureCount, var_u32(0));
            }

            // SAFETY: messages take only a scalar parameter.
            unsafe {
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(|e| err("BEGIN_STREAMING", e))?;
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(|e| err("START_OF_STREAM", e))?;
            }
            // SAFETY: stream info is a plain out struct.
            let out_info = unsafe { transform.GetOutputStreamInfo(0) }.unwrap_or_default();
            // QueryInterface for the event generator; only used by async MFTs.
            let events: Option<IMFMediaEventGenerator> = if is_async { transform.cast().ok() } else { None };

            Ok(H264Encoder {
                transform, codec, events, is_async, name, hardware,
                width: w, height: h, fps, frame_index: 0, out_info,
                need_input_ready: false,
            })
        }

        pub fn name(&self) -> &str { &self.name }
        pub fn is_hardware(&self) -> bool { self.hardware }

        /// Change the average bit rate while running. False = this encoder can't (the caller may start a new one).
        pub fn set_bitrate(&mut self, kbps: u32) -> bool {
            let Some(codec) = &self.codec else { return false };
            // SAFETY: key and value are valid references.
            unsafe { codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(kbps.saturating_mul(1000))) }.is_ok()
        }

        /// Read one available output sample into `out`. Returns Ok even when the MFT had no output.
        fn pull_output(&mut self, out: &mut Vec<u8>) -> Result<(), String> {
            let provides = self.out_info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let sample = if provides {
                None
            } else {
                // SAFETY: allocate a sample of the size reported by the MFT.
                let s = unsafe { MFCreateSample().map_err(|e| err("MFCreateSample", e)) }?;
                let b = unsafe { MFCreateMemoryBuffer(self.out_info.cbSize).map_err(|e| err("MFCreateMemoryBuffer", e)) }?;
                unsafe { s.AddBuffer(&b).map_err(|e| err("AddBuffer", e)) }?;
                Some(s)
            };

            let mut data = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            // SAFETY: `data` is a valid one-element slice of output buffers; status is a valid out pointer.
            let result = unsafe {
                self.transform.ProcessOutput(0, std::slice::from_mut(&mut data), &mut status)
            };
            // SAFETY: take back the sample (and event collection) so they are released exactly once.
            let produced = unsafe { ManuallyDrop::take(&mut data.pSample) };
            let events = unsafe { ManuallyDrop::take(&mut data.pEvents) };
            drop(events);

            match result {
                Ok(()) => {
                    if let Some(sample) = produced {
                        // SAFETY: ConvertToContiguousBuffer yields a valid buffer reference.
                        let buf = unsafe { sample.ConvertToContiguousBuffer().map_err(|e| err("ConvertToContiguousBuffer", e)) }?;
                        // SAFETY: Lock returns a readable pointer of `current` bytes.
                        unsafe {
                            let mut src = ptr::null_mut();
                            let mut max = 0u32;
                            let mut current = 0u32;
                            buf.Lock(&mut src, Some(&mut max), Some(&mut current)).map_err(|e| err("Lock", e))?;
                            if !src.is_null() && current > 0 {
                                out.extend_from_slice(std::slice::from_raw_parts(src, current as usize));
                            }
                            buf.Unlock().map_err(|e| err("Unlock", e))?;
                        }
                    }
                    Ok(())
                }
                Err(e) if needs_more_input(&e) => Ok(()),
                Err(e) if is_stream_change(&e) => {
                    // SAFETY: re-create and assign a fresh H.264 output type.
                    let t = make_type(MFVideoFormat_H264, self.width, self.height, self.fps,
                                      self.out_info.cbSize.max(1), true)?;
                    unsafe { self.transform.SetOutputType(0, &t, 0).map_err(|e| err("SetOutputType", e)) }?;
                    Ok(())
                }
                Err(e) => Err(err("ProcessOutput", e)),
            }
        }

        /// Pump asynchronous MFT events until `want` (METransformNeedInput or
        /// METransformHaveOutput) is observed. The first GetEvent blocks; later
        /// ones are polled so we never hang after the wanted event arrives.
        fn pump(&mut self, want: u32, out: &mut Vec<u8>) -> Result<(), String> {
            let Some(events) = self.events.clone() else { return Ok(()) };
            for i in 0..32 {
                let flags = if i == 0 { MF_EVENT_FLAG_NONE } else { MF_EVENT_FLAG_NO_WAIT };
                // SAFETY: GetEvent writes an event pointer; flags are valid constants.
                let event = match unsafe { events.GetEvent(flags) } {
                    Ok(e) => e,
                    Err(_) => break,
                };
                // SAFETY: GetType returns a scalar event type.
                let kind = unsafe { event.GetType() }.unwrap_or(0);
                if kind == METransformNeedInput.0 as u32 {
                    self.need_input_ready = true;
                    if want == METransformNeedInput.0 as u32 {
                        return Ok(());
                    }
                } else if kind == METransformHaveOutput.0 as u32 {
                    self.pull_output(out)?;
                    if want == METransformHaveOutput.0 as u32 {
                        return Ok(());
                    }
                }
            }
            Ok(())
        }

        pub fn encode(&mut self, bgra: &[u8], keyframe: bool) -> Result<Vec<u8>, String> {
            let needed = (self.width as usize) * (self.height as usize) * 4;
            if bgra.len() < needed {
                return Err(format!("expected at least {needed} BGRA bytes, got {}", bgra.len()));
            }
            let nv12 = bgra_to_nv12(bgra, self.width, self.height);
            let time = (self.frame_index * 10_000_000) / self.fps as u64;
            let sample = make_sample(&nv12, time as i64)?;

            if keyframe {
                if let Some(codec) = &self.codec {
                    set_codec(codec, &CODECAPI_AVEncVideoForceKeyFrame, var_u32(1));
                }
            }

            let mut out = Vec::new();
            if self.is_async {
                // An async MFT only accepts input after it signals METransformNeedInput.
                if !self.need_input_ready {
                    self.pump(METransformNeedInput.0 as u32, &mut out)?;
                }
                // SAFETY: `sample` is a valid IMFSample; stream id 0 and flags 0.
                unsafe { self.transform.ProcessInput(0, &sample, 0).map_err(|e| err("ProcessInput", e)) }?;
                self.need_input_ready = false;
                self.frame_index += 1;
                self.pump(METransformHaveOutput.0 as u32, &mut out)?;
            } else {
                // SAFETY: `sample` is a valid IMFSample; stream id 0 and flags 0.
                unsafe { self.transform.ProcessInput(0, &sample, 0).map_err(|e| err("ProcessInput", e)) }?;
                self.frame_index += 1;
                for _ in 0..4 {
                    match self.pull_output(&mut out) {
                        Ok(()) => break,
                        Err(e) if e.contains("MF_E_TRANSFORM_STREAM_CHANGE") => continue,
                        Err(e) => return Err(e),
                    }
                }
            }
            Ok(out)
        }
    }

    // -----------------------------------------------------------------------
    // Decoder
    // -----------------------------------------------------------------------

    pub struct H264Decoder {
        transform: IMFTransform,
        width: u32,
        height: u32,
        stride: usize,
        out_info: MFT_OUTPUT_STREAM_INFO,
        frame_index: u64,
    }

    impl H264Decoder {
        pub fn new() -> Result<H264Decoder, String> {
            init_mf()?;
            init_com();
            let h264_in = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };
            let nv12_out = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_NV12,
            };
            // SAFETY: type infos are passed for the duration of the enumeration call.
            let activates = unsafe {
                enum_mfts(
                    MFT_CATEGORY_VIDEO_DECODER,
                    MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                    Some(h264_in),
                    Some(nv12_out),
                )
            }?;
            let activate = activates.into_iter().next().ok_or("no H.264 decoder MFT found")?;
            // SAFETY: ActivateObject creates a COM object via a valid IID.
            let transform: IMFTransform = unsafe { activate.ActivateObject().map_err(|e| err("ActivateObject", e)) }?;

            // SAFETY: MFCreateMediaType takes no arguments.
            let in_type = unsafe { MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e)) }?;
            // SAFETY: static GUID keys and scalar values.
            unsafe {
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| err("SetGUID", e))?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| err("SetGUID", e))?;
                in_type.SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1).map_err(|e| err("SetUINT64", e))?;
                in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).map_err(|e| err("SetUINT64", e))?;
            }
            // SAFETY: valid media type; stream id 0.
            unsafe { transform.SetInputType(0, &in_type, 0).map_err(|e| err("SetInputType", e)) }?;

            // SAFETY: MFT attribute; request low-latency decoding.
            if let Ok(a) = unsafe { transform.GetAttributes() } {
                let _ = unsafe { a.SetUINT32(&MF_LOW_LATENCY, 1) };
            }
            // QueryInterface for ICodecAPI; failure skips optional settings.
            if let Ok(codec) = transform.cast::<ICodecAPI>() {
                set_codec(&codec, &CODECAPI_AVLowLatencyMode, var_bool(true));
                // Prefer software decode (no DXVA reorder buffer) for low latency.
                set_codec(&codec, &CODECAPI_AVDecVideoAcceleration_H264, var_bool(false));
                set_codec(&codec, &CODECAPI_AVDecNumWorkerThreads, var_u32(1));
            }

            // SAFETY: messages take only a scalar parameter.
            unsafe {
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(|e| err("BEGIN_STREAMING", e))?;
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(|e| err("START_OF_STREAM", e))?;
            }
            // SAFETY: stream info is a plain out struct.
            let out_info = unsafe { transform.GetOutputStreamInfo(0) }.unwrap_or_default();
            let mut decoder = H264Decoder { transform, width: 0, height: 0, stride: 0, out_info, frame_index: 0 };
            decoder.set_nv12_output()?;
            Ok(decoder)
        }

        /// Pick the first available NV12 output type and read its geometry.
        fn set_nv12_output(&mut self) -> Result<(), String> {
            let mut chosen = None;
            for i in 0..32 {
                // SAFETY: index is a scalar; returned type is a valid COM reference.
                let t = match unsafe { self.transform.GetOutputAvailableType(0, i) } {
                    Ok(t) => t,
                    Err(_) => break,
                };
                // SAFETY: GUID key is static.
                let subtype = unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
                if subtype == MFVideoFormat_NV12 {
                    chosen = Some(t);
                    break;
                }
            }
            let t = match chosen {
                Some(t) => t,
                None => {
                    // SAFETY: no arguments.
                    let t = unsafe { MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e)) }?;
                    // SAFETY: static GUID keys.
                    unsafe {
                        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| err("SetGUID", e))?;
                        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(|e| err("SetGUID", e))?;
                    }
                    t
                }
            };
            // SAFETY: valid media type; stream id 0.
            unsafe { self.transform.SetOutputType(0, &t, 0).map_err(|e| err("SetOutputType", e)) }?;
            self.read_geometry(&t);
            Ok(())
        }

        fn read_geometry(&mut self, t: &IMFMediaType) {
            // SAFETY: attribute keys are static GUIDs; values are scalar out parameters.
            unsafe {
                let size = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                let w = (size >> 32) as u32;
                let h = size as u32;
                if w > 0 && h > 0 {
                    self.width = w;
                    self.height = h;
                }
                let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(0);
                self.stride = if stride >= self.width { stride as usize } else { self.width as usize };
                if self.stride == 0 {
                    self.stride = self.width as usize;
                }
            }
        }

        /// Pull one decoded sample, adapting to a stream change if reported.
        fn pull_frame(&mut self) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
            let provides = self.out_info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let sample = if provides {
                None
            } else {
                // SAFETY: allocate a generously sized output buffer (decoded frames are at most
                // a few MB; the MFT writes only what it needs).
                let s = unsafe { MFCreateSample().map_err(|e| err("MFCreateSample", e)) }?;
                let cap = self.out_info.cbSize.max(16 * 1024 * 1024);
                let b = unsafe { MFCreateMemoryBuffer(cap).map_err(|e| err("MFCreateMemoryBuffer", e)) }?;
                unsafe { s.AddBuffer(&b).map_err(|e| err("AddBuffer", e)) }?;
                Some(s)
            };

            let mut data = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            // SAFETY: `data` is a valid one-element output buffer slice.
            let result = unsafe {
                self.transform.ProcessOutput(0, std::slice::from_mut(&mut data), &mut status)
            };
            // SAFETY: reclaim the sample/event references exactly once.
            let produced = unsafe { ManuallyDrop::take(&mut data.pSample) };
            let events = unsafe { ManuallyDrop::take(&mut data.pEvents) };
            drop(events);

            let sample = match result {
                Ok(()) => match produced {
                    Some(s) => s,
                    None => return Ok(None),
                },
                Err(e) if needs_more_input(&e) => return Ok(None),
                Err(e) if is_stream_change(&e) => {
                    self.set_nv12_output()?;
                    return self.pull_frame();
                }
                Err(e) => return Err(err("ProcessOutput", e)),
            };

            // SAFETY: read the decoder's current output type to get the real geometry.
            let current = unsafe { self.transform.GetOutputCurrentType(0) }.ok();
            if let Some(t) = &current {
                self.read_geometry(t);
            }

            // SAFETY: ConvertToContiguousBuffer yields a valid buffer reference.
            let buf = unsafe { sample.ConvertToContiguousBuffer().map_err(|e| err("ConvertToContiguousBuffer", e)) }?;
            let mut raw = Vec::new();
            // SAFETY: Lock returns a readable pointer of `current` bytes.
            unsafe {
                let mut src = ptr::null_mut();
                let mut max = 0u32;
                let mut current_len = 0u32;
                buf.Lock(&mut src, Some(&mut max), Some(&mut current_len)).map_err(|e| err("Lock", e))?;
                if !src.is_null() && current_len > 0 {
                    raw.extend_from_slice(std::slice::from_raw_parts(src, current_len as usize));
                }
                buf.Unlock().map_err(|e| err("Unlock", e))?;
            }

            let coded_h = self.height as usize;
            let stride = self.stride;

            // Crop to the minimum display aperture when present.
            let mut x_off = 0usize;
            let mut y_off = 0usize;
            let mut disp_w = self.width;
            let mut disp_h = self.height;
            if let Some(t) = &current {
                // SAFETY: MFVideoArea is a 16-byte POD blob; read into a correctly sized buffer.
                let mut blob = [0u8; 16];
                let mut used = 0u32;
                let ok = unsafe { t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut blob, Some(&mut used)) };
                if ok.is_ok() && used as usize >= 16 {
                    let ox = i16::from_le_bytes([blob[2], blob[3]]).max(0) as usize;
                    let oy = i16::from_le_bytes([blob[6], blob[7]]).max(0) as usize;
                    let aw = i32::from_le_bytes([blob[8], blob[9], blob[10], blob[11]]);
                    let ah = i32::from_le_bytes([blob[12], blob[13], blob[14], blob[15]]);
                    if aw > 0 && ah > 0 && (aw as u32) <= self.width && (ah as u32) <= self.height {
                        x_off = ox;
                        y_off = oy;
                        disp_w = aw as u32;
                        disp_h = ah as u32;
                    }
                }
            }
            disp_w &= !1;
            disp_h &= !1;
            if disp_w == 0 || disp_h == 0 {
                return Ok(None);
            }

            // Build a compact NV12 image so `nv12_to_rgba` can use `disp_w` as its stride.
            let dw = disp_w as usize;
            let dh = disp_h as usize;
            let mut compact = vec![0u8; dw * dh * 3 / 2];
            for row in 0..dh {
                let src = (y_off + row).saturating_mul(stride).saturating_add(x_off);
                let dst = row * dw;
                if let (Some(s), Some(d)) = (raw.get(src..src.saturating_add(dw)), compact.get_mut(dst..dst + dw)) {
                    d.copy_from_slice(s);
                }
            }
            let chroma_base = coded_h.saturating_mul(stride)
                .saturating_add((y_off / 2).saturating_mul(stride)).saturating_add(x_off);
            let cw = dw / 2;
            for row in 0..(dh / 2) {
                let src = chroma_base.saturating_add(row.saturating_mul(stride));
                let dst = dw * dh + row * dw; // an NV12 chroma row is dw bytes (dw/2 U,V pairs)
                if let (Some(s), Some(d)) = (raw.get(src..src.saturating_add(cw * 2)), compact.get_mut(dst..dst + cw * 2)) {
                    d.copy_from_slice(s);
                }
            }
            let rgba = nv12_to_rgba(&compact, disp_w, disp_h, dw);
            Ok(Some((disp_w, disp_h, rgba)))
        }

        pub fn decode(&mut self, data: &[u8]) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
            let sample = make_sample(data, (self.frame_index * 10_000_000 / 30) as i64)?;
            self.frame_index += 1;
            // SAFETY: `sample` is a valid IMFSample.
            unsafe { self.transform.ProcessInput(0, &sample, 0).map_err(|e| err("ProcessInput", e)) }?;
            self.pull_frame()
        }

    }
}

#[cfg(windows)]
pub use win_impl::{H264Decoder, H264Encoder};

// ---------------------------------------------------------------------------
// Non-Windows stub: same API, always unavailable
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
mod stub {
    pub struct H264Encoder {
        _private: (),
    }
    impl H264Encoder {
        pub fn new(_width: u32, _height: u32, _fps: u32, _bitrate_kbps: u32) -> Result<H264Encoder, String> {
            Err("not available".into())
        }
        pub fn name(&self) -> &str { "" }
        pub fn is_hardware(&self) -> bool { false }
        pub fn set_bitrate(&mut self, _kbps: u32) -> bool { false }
        pub fn encode(&mut self, _bgra: &[u8], _keyframe: bool) -> Result<Vec<u8>, String> {
            Err("not available".into())
        }
    }

    pub struct H264Decoder {
        _private: (),
    }
    impl H264Decoder {
        pub fn new() -> Result<H264Decoder, String> { Err("not available".into()) }
        pub fn decode(&mut self, _data: &[u8]) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
            Err("not available".into())
        }
    }
}

#[cfg(not(windows))]
pub use stub::{H264Decoder, H264Encoder};

/// Can this PC decode H.264 video? Tried once, on a thread of its own (Media Foundation and the
/// window thread's COM setup don't mix well), then remembered.
pub fn can_decode() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| std::thread::spawn(|| H264Decoder::new().is_ok()).join().unwrap_or(false))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_give_the_same_picture_as_one_band() {
        let (w, h) = (800usize, 600usize); // big enough to be converted in bands
        let bgra: Vec<u8> = (0..w * h * 4).map(|i| ((i * 7 + i / 13) % 256) as u8).collect();
        let one = bgra_to_nv12_in(&bgra, w as u32, h as u32, 1);
        assert_eq!(bgra_to_nv12_in(&bgra, w as u32, h as u32, 5), one);
        assert_eq!(bgra_to_nv12(&bgra, w as u32, h as u32), one);
        // The banded NV12 -> RGBA gives the plain pixel-by-pixel result.
        let rgba = nv12_to_rgba(&one, w as u32, h as u32, w);
        assert_eq!(rgba.len(), w * h * 4);
        for (y, x) in (0..h).flat_map(|y| (0..w).map(move |x| (y, x))).step_by(7) {
            let yv = one[y * w + x] as i32 - 16;
            let ui = w * h + (y / 2) * w + (x & !1);
            let (u, v) = (one[ui] as i32 - 128, one[ui + 1] as i32 - 128);
            let c = (yv * 298) >> 8;
            let want = [clamp8(c + ((v * 459) >> 8)), clamp8(c - ((u * 55) >> 8) - ((v * 136) >> 8)), clamp8(c + ((u * 541) >> 8)), 255];
            assert_eq!(&rgba[(y * w + x) * 4..(y * w + x) * 4 + 4], &want, "at ({x},{y})");
        }
    }

    #[test]
    fn bgra_nv12_round_trip() {
        let w = 64usize;
        let h = 32usize;
        let mut bgra = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                bgra[i] = ((x * 4) & 0xff) as u8;
                bgra[i + 1] = ((y * 8) & 0xff) as u8;
                bgra[i + 2] = ((x + y) & 0xff) as u8;
                bgra[i + 3] = 255;
            }
        }
        let nv12 = bgra_to_nv12(&bgra, w as u32, h as u32);
        let rgba = nv12_to_rgba(&nv12, w as u32, h as u32, w);
        assert_eq!(rgba.len(), bgra.len());
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let expected = [bgra[i + 2], bgra[i + 1], bgra[i]];
                for c in 0..3 {
                    let diff = (rgba[i + c] as i32 - expected[c] as i32).abs();
                    assert!(diff <= 12, "at ({x},{y}) channel {c}: {} vs {}", rgba[i + c], expected[c]);
                }
                assert_eq!(rgba[i + 3], 255);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn loopback() {
        let w = 1280usize;
        let h = 720usize;
        let mut encoder = H264Encoder::new(w as u32, h as u32, 60, 8000).expect("encoder");
        let mut decoder = H264Decoder::new().expect("decoder");
        println!("encoder = {} (hardware {})", encoder.name(), encoder.is_hardware());

        let mut pictures: Vec<(u32, u32, Vec<u8>)> = Vec::new();
        let mut encode_ms = 0f64;
        let mut decode_ms = 0f64;
        let mut frame = vec![120u8, 40, 10, 255].repeat(w * h);

        for n in 0..40u32 {
            let sx = (n * 16) as usize;
            let sy = 100usize;
            for y in sy..(sy + 64) {
                for x in sx..(sx + 64) {
                    let i = (y * w + x) * 4;
                    frame[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
            let t0 = std::time::Instant::now();
            let encoded = encoder.encode(&frame, n == 0).expect("encode");
            encode_ms += t0.elapsed().as_secs_f64() * 1000.0;
            if encoded.is_empty() {
                continue;
            }
            let t1 = std::time::Instant::now();
            if let Some(pic) = decoder.decode(&encoded).expect("decode") {
                decode_ms += t1.elapsed().as_secs_f64() * 1000.0;
                pictures.push(pic);
            }
        }

        println!("average encode {:.3} ms, decode {:.3} ms", encode_ms / 40.0, decode_ms / 40.0);
        assert!(pictures.len() >= 30, "only {} pictures decoded", pictures.len());
        let (pw, ph, rgba) = pictures.last().expect("pictures");
        assert_eq!((*pw, *ph), (w as u32, h as u32));
        let bg = (8 * w + 8) * 4;
        for c in 0..3 {
            let expected = [10u8, 40, 120][c];
            let diff = (rgba[bg + c] as i32 - expected as i32).abs();
            assert!(diff <= 20, "background channel {c}: {} vs {}", rgba[bg + c], expected);
        }
        let white = ((100 + 32) * w + (39 * 16 + 32)) * 4;
        assert!(rgba[white] > 200 && rgba[white + 1] > 200 && rgba[white + 2] > 200,
                "square pixel was {:?}", &rgba[white..white + 4]);
    }

    /// The adaptive rate lowers the bit rate of a running encoder (when this one can: else the host starts a new one):
    /// either way the pictures keep decoding.
    #[cfg(windows)]
    #[test]
    fn the_bit_rate_can_change_while_running() {
        let (w, h) = (640usize, 360usize);
        let mut encoder = H264Encoder::new(w as u32, h as u32, 30, 8000).expect("encoder");
        let mut decoder = H264Decoder::new().expect("decoder");
        let frame = vec![120u8, 40, 10, 255].repeat(w * h);
        let mut decoded = 0;
        for n in 0..30u32 {
            if n == 10 {
                let changed = encoder.set_bitrate(1500);
                println!("set_bitrate(1500) on {}: {changed}", encoder.name());
            }
            let data = encoder.encode(&frame, n == 0).expect("encode");
            if !data.is_empty() && decoder.decode(&data).expect("decode").is_some() {
                decoded += 1;
            }
        }
        assert!(decoded >= 20, "only {decoded} pictures decoded");
    }

    #[cfg(windows)]
    #[test]
    fn even_rounding() {
        let encoder = H264Encoder::new(1281, 721, 60, 8000).expect("encoder");
        assert!(!encoder.name().is_empty());
        let _ = encoder.is_hardware();
    }

    /// Sizes that are not a multiple of 16 (the decoder pads them): the whole picture is right.
    #[cfg(windows)]
    #[test]
    fn padded_sizes_decode_correctly() {
        for (w, h) in [(320usize, 200usize), (1920, 1080), (854, 480), (1366, 768)] {
            let mut enc = H264Encoder::new(w as u32, h as u32, 30, 8000).expect("encoder");
            let mut dec = H264Decoder::new().expect("decoder");
            // Left half dark blue, right half yellow; bottom row white.
            let mut f = vec![0u8; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    let px: [u8; 4] = if y == h - 1 { [255, 255, 255, 255] } else if x < w / 2 { [120, 40, 10, 255] } else { [20, 220, 230, 255] };
                    f[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&px);
                }
            }
            let mut last = None;
            for n in 0..12 {
                let data = enc.encode(&f, n == 0).unwrap();
                if !data.is_empty() {
                    if let Some(p) = dec.decode(&data).unwrap() {
                        last = Some(p);
                    }
                }
            }
            let (dw, dh, rgba) = last.expect("a picture");
            assert_eq!((dw as usize, dh as usize), (w & !1, h & !1), "size {w}x{h}");
            let at = |x: usize, y: usize| &rgba[(y * dw as usize + x) * 4..(y * dw as usize + x) * 4 + 3];
            let near = |p: &[u8], want: [u8; 3]| p.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 30);
            assert!(near(at(8, 8), [10, 40, 120]), "{w}x{h} top left {:?}", at(8, 8));
            assert!(near(at(w - 8, h / 2), [230, 220, 20]), "{w}x{h} right {:?}", at(w - 8, h / 2));
            assert!(near(at(w / 4, h - 9), [10, 40, 120]), "{w}x{h} near the bottom {:?}", at(w / 4, h - 9));
            assert!(near(at(8, (h & !1) - 1), [255, 255, 255]), "{w}x{h} last row {:?}", at(8, (h & !1) - 1));
        }
    }
}
