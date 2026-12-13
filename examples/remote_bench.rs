//! Measures the remote-control screen pipeline on this PC (nothing is saved or sent):
//! `cargo run --release --example remote_bench`

use std::time::Instant;

use image::{DynamicImage, imageops::FilterType};
use lancc::frames;
use lancc::platform::{self, ScreenGrabber};

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    const N: usize = 20;
    // Like the app: without this Windows scales coordinates and the graphics-card capture (DXGI) isn't used.
    platform::make_dpi_aware();
    let (sw, sh) = platform::screen_size();
    println!("Screen {sw}x{sh}, {} threads", std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1));

    // Before (rev 5): full-size capture, CPU resize, RGB conversion, JPEG of the whole screen.
    let mut old_total = 0.0;
    let mut old_bytes = 0;
    for _ in 0..N {
        let t = Instant::now();
        let Ok(full) = platform::capture_screen_with_cursor() else {
            println!("rev 5 capture failed on this screen");
            break;
        };
        let img = if full.width() > 1600 {
            let h = (full.height() as f32 * 1600.0 / full.width() as f32).round() as u32;
            DynamicImage::ImageRgba8(full).resize_exact(1600, h, FilterType::Triangle).to_rgba8()
        } else {
            full
        };
        let rgb = DynamicImage::ImageRgba8(img).to_rgb8();
        let mut jpg = Vec::new();
        use image::ImageEncoder as _;
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 70)
            .write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
            .unwrap();
        old_bytes = jpg.len();
        old_total += ms(t);
    }
    println!("rev 5, every picture: {:.1} ms, {} KB", old_total / N as f64, old_bytes / 1024);

    // Capture methods, for the main monitor and for all monitors.
    let mons = platform::monitors();
    println!("Monitors: {mons:?}");
    // MON=1 measures the second monitor instead of the main one.
    let pick: usize = std::env::var("MON").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let main = mons.get(pick).map(|m| (m.x, m.y, m.w, m.h));
    for (label, area) in [("main monitor", main), ("all monitors", None)] {
        for (gdi, layered) in [(false, false), (true, false), (false, true)] {
            let mut g = ScreenGrabber::new();
            g.gdi_scaling = gdi;
            g.capture_layered = layered;
            let mut buf = Vec::new();
            let _ = g.grab_area(area, 1600, &mut buf);
            let t = Instant::now();
            let mut size = (0, 0);
            for _ in 0..N {
                size = g.grab_area(area, 1600, &mut buf).unwrap_or_default();
            }
            println!(
                "  {label}: {} scaling{}: {:.1} ms -> {}x{}",
                if gdi { "Windows" } else { "processor" },
                if layered { " + CAPTUREBLT" } else { "" },
                ms(t) / N as f64,
                size.0,
                size.1
            );
        }
    }

    // Now: scaled capture into a reused buffer + tile comparison (+ JPEG of what changed).
    let mut g = ScreenGrabber::new();
    let (mut cur, mut prev) = (Vec::new(), Vec::new());
    let (mut grab_t, mut diff_t, mut changed_frames) = (0.0, 0.0, 0);
    let mut size = (0, 0);
    for i in 0..N {
        let t = Instant::now();
        size = g.grab_area(main, 1600, &mut cur).expect("grab");
        grab_t += ms(t);
        if i > 0 {
            let t = Instant::now();
            let (c, r, ch) = frames::changed_tiles(&prev, &cur, size.0, size.1, 64);
            let rects = frames::merge_tiles(c, r, &ch, 64, size.0, size.1);
            diff_t += ms(t);
            if !rects.is_empty() {
                changed_frames += 1;
            }
        }
        std::mem::swap(&mut cur, &mut prev);
    }
    let t = Instant::now();
    let full = frames::encode_jpeg_bgra(&prev, size.0, size.1, 74, false).unwrap();
    let enc_full = ms(t);
    // A typical small change: one 64x64 tile (a typed letter, the pointer moving).
    let tile = frames::crop_bgra(&prev, size.0, frames::Rect { x: 0, y: 0, w: 64, h: 64 });
    let t = Instant::now();
    let small = frames::encode_jpeg_bgra(&tile, 64, 64, 88, true).unwrap();
    let enc_small = ms(t);
    println!(
        "rev 6: capture {:.1} ms at {}x{}, compare {:.2} ms; whole screen JPEG {:.1} ms ({} KB, only when most of it changes); one changed tile {:.2} ms ({} bytes)",
        grab_t / N as f64,
        size.0,
        size.1,
        diff_t / (N - 1) as f64,
        enc_full,
        full.len() / 1024,
        enc_small,
        small.len()
    );
    println!("{changed_frames} of {} pictures had changes while measuring", N - 1);

    // Each quality preset the way the host runs it: capture at the preset's width, then the whole
    // picture as JPEG (what a big change costs), and as H.264 (with a small moving square).
    // "scale" = shrinking the monitor's picture (or copying it, at full size) when it changed: the
    // capture only does that when Windows reports a change, so it is timed on its own here.
    println!("Presets (main monitor), ms per picture; the shrinking is on top when the picture changes:");
    let mut native = Vec::new();
    // (Dropped before the presets run: a second screen duplication would push them onto the slow path.)
    let (nw, nh) = ScreenGrabber::new().grab_changes(main, 16_384, &mut native).map(|(w, h, _)| (w, h)).expect("native grab");
    println!("  monitor picture {nw}x{nh}");
    // (largest width, fps, JPEG quality, H.264 kbit/s) before this change, and now.
    let before = [(1280, 60, 62, 6_000), (1600, 60, 74, 12_000), (2560, 30, 85, 25_000)];
    let now: Vec<_> = (0..3u8)
        .map(|l| {
            let (w, f, q) = lancc::remote::quality_preset(l);
            (w, f, q, lancc::remote::video_kbps(l))
        })
        .collect();
    for (when, table) in [("before", before.to_vec()), ("now   ", now)] {
        for (level, &(max_w, fps, q, kbps)) in table.iter().enumerate() {
            let mut g = ScreenGrabber::new();
            let mut cur = Vec::new();
            let _ = g.grab_changes(main, max_w, &mut cur);
            let t = Instant::now();
            let mut size = (0, 0);
            for _ in 0..N {
                size = g.grab_changes(main, max_w, &mut cur).map(|(w, h, _)| (w, h)).unwrap_or_default();
            }
            let grab = ms(t) / N as f64;
            let mut scaled = vec![0u8; size.0 as usize * size.1 as usize * 4];
            let t = Instant::now();
            for _ in 0..N {
                if (size.0, size.1) == (nw, nh) {
                    scaled.copy_from_slice(&native);
                } else {
                    platform::downscale_bgra(&native, nw, nh, &mut scaled, size.0, size.1);
                }
            }
            let scale = ms(t) / N as f64;
            let full = [frames::Rect { x: 0, y: 0, w: size.0, h: size.1 }];
            let t = Instant::now();
            let mut jpeg = 0;
            for _ in 0..5 {
                jpeg = lancc::remote::encode_regions(&cur, size.0, &full, q, level == 2).map(|(_, d)| d.len()).unwrap_or(0);
            }
            let jpeg_ms = ms(t) / 5.0;
            let (vw, vh) = (size.0 & !1, size.1 & !1);
            let video = match lancc::video::H264Encoder::new(vw, vh, fps, kbps) {
                Ok(mut enc) => {
                    let mut pic = frames::crop_bgra(&cur, size.0, frames::Rect { x: 0, y: 0, w: vw, h: vh });
                    let (mut total, mut bytes) = (0.0, 0usize);
                    for i in 0..40usize {
                        let x = (i * 17) % (vw as usize - 40);
                        for y in 100..130usize.min(vh as usize) {
                            pic[(y * vw as usize + x) * 4..(y * vw as usize + x + 24) * 4].fill(if i % 2 == 0 { 255 } else { 0 });
                        }
                        let t = Instant::now();
                        let data = enc.encode(&pic, i == 0).unwrap_or_default();
                        if i >= 5 {
                            total += ms(t);
                            bytes += data.len();
                        }
                    }
                    (total / 35.0, bytes / 35 / 1024)
                }
                Err(_) => (f64::NAN, 0),
            };
            println!(
                "  {when} level {level}: {}x{} @{fps} q{q} {} Mbit/s: JPEG path {:.1} ms = capture {grab:.1} + scale {scale:.1} + encode {jpeg_ms:.1} ({} KB); H.264 path {:.1} ms = capture {grab:.1} + scale {scale:.1} + encode {:.1} ({} KB/frame)",
                size.0,
                size.1,
                kbps / 1000,
                grab + scale + jpeg_ms,
                jpeg / 1024,
                grab + scale + video.0,
                video.0,
                video.1
            );
        }
    }
}
