//! Measures the video used by remote control (H.264 and PyroWave), nothing is saved or sent:
//! `cargo run --release --example video_bench` (1920x1080) or `... --example video_bench -- 2560x1440`
//!
//! Prints, per picture kind, the encode and decode time and the bytes per picture. (The host sends
//! nothing at all while the screen is unchanged: the "static" rows are what encoding it would cost.)

use std::time::Instant;

use lancc::pyrowave::{PyroDecoder, PyroEncoder};
use lancc::video::{H264Decoder, H264Encoder};

const FRAMES: usize = 60;

/// A desktop-like picture: dark background, a white "window" with lines of "text".
fn desktop(w: usize, h: usize) -> Vec<u8> {
    let mut f = vec![0u8; w * h * 4];
    for (i, px) in f.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % w, i / w);
        let on_window = (w / 10..w * 9 / 10).contains(&x) && (h / 9..h * 8 / 9).contains(&y);
        let text = on_window && (y / 6) % 2 == 0 && (x / 7 + y / 18) % 3 != 0;
        let v = if text { 30 } else if on_window { 240 } else { 40 };
        px.copy_from_slice(&[v, v, if on_window { v } else { 90 }, 255]);
    }
    f
}

/// The app's own sample screenshot (a dark editor-like screen), as BGRA.
fn sample(w: usize, h: usize) -> Vec<u8> {
    let mut f = lancc::imaging::sample_screenshot(w as u32, h as u32, 3).into_raw();
    f.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
    f
}

type Change<'a> = &'a mut dyn FnMut(&mut [u8], usize);

/// The three kinds of change between pictures.
fn scenarios(w: usize) -> Vec<(&'static str, Box<dyn FnMut(&mut [u8], usize)>)> {
    vec![
        ("static screen", Box::new(|_, _| {})),
        // Typing / a moving mouse pointer: small changes.
        (
            "small change",
            Box::new(move |f, i| {
                let x = 300 + (i * 9) % (w * 5 / 8);
                for y in 400..430 {
                    for px in f[(y * w + x) * 4..(y * w + x + 24) * 4].chunks_exact_mut(4) {
                        px.copy_from_slice(&[200, 60, 20, 255]);
                    }
                }
            }),
        ),
        // Scrolling or video: the whole picture changes every frame.
        (
            "full change",
            Box::new(move |f, i| {
                for (k, px) in f.chunks_exact_mut(4).enumerate() {
                    let (x, y) = (k % w, k / w);
                    let v = (((x + i * 13) ^ (y + i * 7)) & 255) as u8;
                    px.copy_from_slice(&[v, v / 2 + 40, 255 - v, 255]);
                }
            }),
        ),
    ]
}

struct Row {
    codec: String,
    what: &'static str,
    enc_ms: f64,
    dec_ms: f64,
    bytes: usize,
    psnr: Option<f64>,
}

/// PSNR (dB) of an RGBA picture against the BGRA one it came from.
fn psnr(rgba: &[u8], bgra: &[u8]) -> f64 {
    let mut se = 0f64;
    for (a, b) in rgba.chunks_exact(4).zip(bgra.chunks_exact(4)) {
        for (x, y) in [(a[0], b[2]), (a[1], b[1]), (a[2], b[0])] {
            let d = x as f64 - y as f64;
            se += d * d;
        }
    }
    let mse = se / (bgra.len() / 4 * 3) as f64;
    if mse == 0.0 { 99.0 } else { 10.0 * (255.0f64 * 255.0 / mse).log10() }
}

/// Run `FRAMES` pictures through an encoder and decoder (as closures returning the picture's bytes
/// and the decoded RGBA); the first pictures include start-up work and aren't counted.
fn run(
    codec: &str,
    what: &'static str,
    start: &[u8],
    change: Change,
    enc: &mut dyn FnMut(&[u8], bool) -> Result<Vec<u8>, String>,
    dec: &mut dyn FnMut(&[u8]) -> Result<Option<Vec<u8>>, String>,
) -> Row {
    let mut frame = start.to_vec();
    let (mut enc_ms, mut dec_ms, mut bytes, mut n) = (0.0, 0.0, 0usize, 0usize);
    let mut last = None;
    for i in 0..FRAMES {
        change(&mut frame, i);
        let t = Instant::now();
        let data = enc(&frame, i == 0).expect("encode");
        let e = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let got = if data.is_empty() { None } else { dec(&data).expect("decode") };
        let d = t.elapsed().as_secs_f64() * 1000.0;
        if got.is_some() {
            last = got;
        }
        if i >= 5 {
            enc_ms += e;
            dec_ms += d;
            bytes += data.len();
            n += 1;
        }
    }
    let psnr = last.filter(|_| what == "static screen").map(|rgba| psnr(&rgba, &frame));
    Row { codec: codec.into(), what, enc_ms: enc_ms / n as f64, dec_ms: dec_ms / n as f64, bytes: bytes / n, psnr }
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_else(|| "1920x1080".into());
    let (w, h) = arg
        .split_once('x')
        .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
        .map(|(a, b)| (a & !1, b & !1))
        .unwrap_or((1920, 1080));
    println!("{w}x{h}, {FRAMES} pictures per row (the first 5 aren't counted)\n");
    let mut rows: Vec<Row> = Vec::new();

    // H.264 at the app's three video presets' middle bit rate (12 Mbit/s here, as before).
    match H264Encoder::new(w as u32, h as u32, 60, 12_000) {
        Ok(e) => {
            println!("H.264 encoder: {} ({})", e.name(), if e.is_hardware() { "hardware" } else { "software" });
            for (what, mut change) in scenarios(w) {
                let mut enc = H264Encoder::new(w as u32, h as u32, 60, 12_000).expect("encoder");
                let mut dec = H264Decoder::new().expect("decoder");
                rows.push(run(
                    "H.264 12 Mbit/s",
                    what,
                    &desktop(w, h),
                    &mut *change,
                    &mut |f, key| enc.encode(f, key),
                    &mut |d| dec.decode(d).map(|p| p.map(|(_, _, rgba)| rgba)),
                ));
            }
        }
        Err(e) => println!("No H.264 encoder on this PC: {e}"),
    }

    // PyroWave at a few picture budgets (bytes per picture).
    match lancc::pyrowave::check() {
        Ok(()) => {
            println!("PyroWave: available\n");
            for budget in [100_000usize, 200_000, 400_000] {
                for (what, mut change) in scenarios(w) {
                    let mut enc = PyroEncoder::new(w as u32, h as u32, budget).expect("encoder");
                    let mut dec = PyroDecoder::new(w as u32, h as u32).expect("decoder");
                    rows.push(run(
                        &format!("PyroWave {} KB", budget / 1000),
                        what,
                        &desktop(w, h),
                        &mut *change,
                        &mut |f, _| enc.encode(f),
                        &mut |d| dec.decode(d).map(Some),
                    ));
                }
            }
            // How it looks: PSNR of the app's sample screenshot (text on dark) and the plain desktop.
            println!("Picture quality (PSNR in dB, higher is better) of one whole picture:");
            for (name, pic) in [("desktop   ", desktop(w, h)), ("screenshot", sample(w, h))] {
                let mut line = format!("  {name}:");
                for budget in [50_000usize, 100_000, 200_000, 400_000, 800_000] {
                    let mut enc = PyroEncoder::new(w as u32, h as u32, budget).expect("encoder");
                    let mut dec = PyroDecoder::new(w as u32, h as u32).expect("decoder");
                    let data = enc.encode(&pic).expect("encode");
                    let rgba = dec.decode(&data).expect("decode");
                    line += &format!("  {} KB -> {:.1} dB ({} bytes)", budget / 1000, psnr(&rgba, &pic), data.len());
                }
                println!("{line}");
            }
            println!();
        }
        Err(e) => println!("PyroWave isn't available here: {e}\n"),
    }

    println!("{:<18} {:<14} {:>10} {:>10} {:>12} {:>8}", "codec", "pictures", "encode ms", "decode ms", "bytes/pic", "PSNR");
    for r in rows {
        println!(
            "{:<18} {:<14} {:>10.2} {:>10.2} {:>12} {:>8}",
            r.codec,
            r.what,
            r.enc_ms,
            r.dec_ms,
            r.bytes,
            r.psnr.map(|p| format!("{p:.1}")).unwrap_or_default()
        );
    }
}
