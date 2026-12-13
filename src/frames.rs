//! Fast screen-update helpers for 32-bit BGRA frames.

/// A pixel rectangle in a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Which tiles changed between two frames of the same size (tile x tile pixels; edge
/// tiles are smaller). Returns (columns, rows, changed flags row-major). Rows of a
/// tile are compared as byte slices and scanning stops at the first differing row.
pub fn changed_tiles(
    prev: &[u8],
    cur: &[u8],
    width: u32,
    height: u32,
    tile: u32,
) -> (u32, u32, Vec<bool>) {
    if tile == 0 || width == 0 || height == 0 {
        return (0, 0, Vec::new());
    }

    let cols = width.div_ceil(tile);
    let rows = height.div_ceil(tile);
    let mut changed = vec![false; cols as usize * rows as usize];
    let stride = width as usize * 4;

    for ty in 0..rows {
        let y0 = ty * tile;
        let y1 = y0.saturating_add(tile).min(height);
        if y0 >= y1 {
            continue;
        }
        for tx in 0..cols {
            let x0 = tx * tile;
            let x1 = x0.saturating_add(tile).min(width);
            if x0 >= x1 {
                continue;
            }
            let (s, e) = (x0 as usize * 4, x1 as usize * 4);
            for y in y0..y1 {
                let base = y as usize * stride;
                if prev[base + s..base + e] != cur[base + s..base + e] {
                    changed[ty as usize * cols as usize + tx as usize] = true;
                    break;
                }
            }
        }
    }

    (cols, rows, changed)
}

/// Merge changed tiles into few rectangles (in pixels, clipped to width/height):
/// horizontal neighbours in a tile row are joined into a span, then spans with
/// exactly the same x and w in consecutive rows are joined vertically.
pub fn merge_tiles(
    cols: u32,
    rows: u32,
    changed: &[bool],
    tile: u32,
    width: u32,
    height: u32,
) -> Vec<Rect> {
    if tile == 0 || cols == 0 || rows == 0 {
        return Vec::new();
    }

    let mut out: Vec<Rect> = Vec::new();
    // Spans of the row just above: (tile x0, tile x1 exclusive, rect index).
    let mut active: Vec<(u32, u32, usize)> = Vec::new();

    for ty in 0..rows {
        let mut next: Vec<(u32, u32, usize)> = Vec::new();
        let y = ty * tile;
        let row_h = tile.min(height.saturating_sub(y));
        let mut tx = 0;
        while tx < cols {
            if !changed
                .get((ty * cols + tx) as usize)
                .copied()
                .unwrap_or(false)
            {
                tx += 1;
                continue;
            }
            let x0 = tx;
            while tx + 1 < cols
                && changed
                    .get((ty * cols + tx + 1) as usize)
                    .copied()
                    .unwrap_or(false)
            {
                tx += 1;
            }
            let x1 = tx + 1;

            let px0 = x0 * tile;
            let w = x1.saturating_mul(tile).min(width).saturating_sub(px0);
            let idx = if let Some((_, _, i)) = active.iter().find(|(a, b, _)| *a == x0 && *b == x1)
            {
                out[*i].h = out[*i]
                    .h
                    .saturating_add(row_h)
                    .min(height.saturating_sub(out[*i].y));
                *i
            } else {
                out.push(Rect {
                    x: px0,
                    y,
                    w,
                    h: row_h,
                });
                out.len() - 1
            };
            next.push((x0, x1, idx));
            tx += 1;
        }
        active = next;
    }

    out
}

/// Copy a rectangle out of a BGRA frame into a new tightly packed BGRA buffer.
pub fn crop_bgra(frame: &[u8], width: u32, r: Rect) -> Vec<u8> {
    let stride = width as usize * 4;
    if stride == 0 {
        return Vec::new();
    }
    let height = (frame.len() / stride) as u32;
    let x0 = r.x.min(width);
    let y0 = r.y.min(height);
    let x1 = r.x.saturating_add(r.w).min(width);
    let y1 = r.y.saturating_add(r.h).min(height);
    if x0 >= x1 || y0 >= y1 {
        return Vec::new();
    }

    let (s, e) = (x0 as usize * 4, x1 as usize * 4);
    let row_bytes = e - s;
    let mut out = Vec::with_capacity(row_bytes * (y1 - y0) as usize);
    for y in y0..y1 {
        let base = y as usize * stride;
        if base + e > frame.len() {
            break;
        }
        out.extend_from_slice(&frame[base + s..base + e]);
    }
    out
}

/// Encode a tightly packed BGRA buffer as baseline JPEG. `sharp` selects 4:4:4,
/// otherwise 4:2:0 chroma subsampling is used.
pub fn encode_jpeg_bgra(
    bgra: &[u8],
    w: u32,
    h: u32,
    quality: u8,
    sharp: bool,
) -> Result<Vec<u8>, String> {
    if quality == 0 || quality > 100 {
        return Err(format!("quality must be 1..=100, got {quality}"));
    }
    let w16 = u16::try_from(w).map_err(|_| format!("width {w} is too large for JPEG"))?;
    let h16 = u16::try_from(h).map_err(|_| format!("height {h} is too large for JPEG"))?;
    let needed = w16 as usize * h16 as usize * 4;
    if bgra.len() < needed {
        return Err(format!(
            "BGRA buffer too short: {} bytes, need {needed}",
            bgra.len()
        ));
    }

    let mut out = Vec::new();
    {
        let mut enc = jpeg_encoder::Encoder::new(&mut out, quality);
        enc.set_sampling_factor(if sharp {
            jpeg_encoder::SamplingFactor::F_1_1
        } else {
            jpeg_encoder::SamplingFactor::R_4_2_0
        });
        enc.encode(bgra, w16, h16, jpeg_encoder::ColorType::Bgra)
            .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Fraction (0.0..=1.0) of the frame area covered by the rectangles.
pub fn area_fraction(rects: &[Rect], width: u32, height: u32) -> f32 {
    let total = width as f64 * height as f64;
    if total == 0.0 {
        return 0.0;
    }
    let mut covered = 0.0f64;
    for r in rects {
        let x0 = r.x.min(width);
        let y0 = r.y.min(height);
        let x1 = r.x.saturating_add(r.w).min(width);
        let y1 = r.y.saturating_add(r.h).min(height);
        if x0 < x1 && y0 < y1 {
            covered += (x1 - x0) as f64 * (y1 - y0) as f64;
        }
    }
    (covered / total).min(1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bgra(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut v = Vec::with_capacity(w as usize * h as usize * 4);
        for _ in 0..w * h {
            v.extend_from_slice(&px);
        }
        v
    }

    #[test]
    fn changed_tiles_finds_pixel_and_edge_tiles() {
        let (w, h, tile) = (200u32, 100u32, 64u32);
        let prev = vec![0u8; w as usize * h as usize * 4];

        let (cols, rows, changed) = changed_tiles(&prev, &prev, w, h, tile);
        assert_eq!((cols, rows), (4, 2));
        assert!(changed.iter().all(|&c| !c));

        let mut cur = prev.clone();
        cur[((5 * w + 70) * 4) as usize] = 255;
        let (_, _, changed) = changed_tiles(&prev, &cur, w, h, tile);
        assert_eq!(changed.iter().filter(|&&c| c).count(), 1);
        assert!(changed[1]);
        assert!(changed.iter().enumerate().all(|(i, &c)| c == (i == 1)));

        let mut edge = prev.clone();
        edge[((99 * w + 199) * 4) as usize] = 42;
        let (_, _, changed) = changed_tiles(&prev, &edge, w, h, tile);
        assert!(changed[1 * 4 + 3]);
        assert_eq!(changed.iter().filter(|&&c| c).count(), 1);
    }

    #[test]
    fn merge_tiles_joins_spans_and_clips_edges() {
        let (cols, rows, tile, w, h) = (4u32, 2u32, 64u32, 200u32, 100u32);

        let mut changed = vec![false; (cols * rows) as usize];
        for ty in 0..2 {
            for tx in 0..2 {
                changed[(ty * cols + tx) as usize] = true;
            }
        }
        let rects = merge_tiles(cols, rows, &changed, tile, w, h);
        assert_eq!(rects, vec![Rect { x: 0, y: 0, w: 128, h: 100 }]);

        changed.fill(false);
        changed[0] = true;
        changed[2] = true;
        let rects = merge_tiles(cols, rows, &changed, tile, w, h);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0], Rect { x: 0, y: 0, w: 64, h: 64 });
        assert_eq!(rects[1], Rect { x: 128, y: 0, w: 64, h: 64 });

        changed.fill(false);
        changed[3] = true;
        changed[7] = true;
        let rects = merge_tiles(cols, rows, &changed, tile, w, h);
        assert_eq!(rects, vec![Rect { x: 192, y: 0, w: 8, h: 100 }]);

        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let overlap = a.x < b.x + b.w
                    && b.x < a.x + a.w
                    && a.y < b.y + b.h
                    && b.y < a.y + a.h;
                assert!(!overlap);
            }
        }
    }

    #[test]
    fn crop_bgra_copies_correct_pixels() {
        let (w, h) = (10u32, 8u32);
        let mut frame = vec![0u8; w as usize * h as usize * 4];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                frame[i] = x as u8;
                frame[i + 1] = y as u8;
                frame[i + 2] = (x * 7 % 256) as u8;
                frame[i + 3] = 255;
            }
        }

        let r = Rect { x: 2, y: 3, w: 5, h: 4 };
        let out = crop_bgra(&frame, w, r);
        assert_eq!(out.len(), 5 * 4 * 4);
        for (oy, row) in out.chunks_exact(5 * 4).enumerate() {
            for (ox, pixel) in row.chunks_exact(4).enumerate() {
                let i = (((oy as u32 + r.y) * w + ox as u32 + r.x) * 4) as usize;
                assert_eq!(pixel, &frame[i..i + 4]);
            }
        }
        let tl = ((r.y * w + r.x) * 4) as usize;
        let br = (((r.y + r.h - 1) * w + r.x + r.w - 1) * 4) as usize;
        assert_eq!(&out[..4], &frame[tl..tl + 4]);
        assert_eq!(&out[out.len() - 4..], &frame[br..br + 4]);
    }

    fn check_jpeg(sharp: bool, w: u32, h: u32) {
        let bgra = solid_bgra(w, h, [255, 0, 0, 255]);
        let jpeg = encode_jpeg_bgra(&bgra, w, h, 85, sharp).expect("encode");
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        assert_eq!(&jpeg[jpeg.len() - 2..], &[0xFF, 0xD9]);

        let img = image::load_from_memory(&jpeg).expect("decode");
        assert_eq!(img.width(), w);
        assert_eq!(img.height(), h);
        let rgb = img.to_rgb8();
        let p = rgb.get_pixel(w / 2, h / 2);
        for (c, expected) in p.0.iter().zip([0u8, 0, 255]) {
            assert!(i32::abs(*c as i32 - expected as i32) <= 12, "channel {c}");
        }
    }

    #[test]
    fn jpeg_bgra_sharp_and_subsampled() {
        check_jpeg(true, 37, 19);
        check_jpeg(false, 37, 19);
        check_jpeg(true, 64, 32);
        check_jpeg(false, 64, 32);
    }

    #[test]
    fn area_fraction_full_and_empty() {
        let full = [Rect { x: 0, y: 0, w: 200, h: 100 }];
        assert_eq!(area_fraction(&full, 200, 100), 1.0);
        assert_eq!(area_fraction(&[], 200, 100), 0.0);
        let clipped = [Rect { x: 190, y: 95, w: 20, h: 20 }];
        assert!((area_fraction(&clipped, 200, 100) - 0.0025).abs() < 1e-6);
    }

    #[test]
    fn speed_check_1920x1080() {
        let (w, h, tile) = (1920u32, 1080u32, 64u32);
        let prev = vec![0u8; w as usize * h as usize * 4];
        let mut cur = prev.clone();
        cur[((540 * w + 960) * 4) as usize] = 255;
        let start = std::time::Instant::now();
        let (cols, rows, changed) = changed_tiles(&prev, &cur, w, h, tile);
        let elapsed = start.elapsed();
        println!(
            "changed_tiles 1920x1080: {elapsed:?}, {cols}x{rows}, {} tiles changed",
            changed.iter().filter(|&&c| c).count()
        );
    }

    #[test]
    #[ignore]
    fn perf_changed_tiles_and_nv12() {
        use crate::video::bgra_to_nv12;
        const TILE: u32 = 64;
        const ITER: usize = 30;
        for (w, h, label) in [(1920u32, 1080u32, "1920x1080"), (3840u32, 2160u32, "3840x2160")] {
            let mut prev = vec![0u8; w as usize * h as usize * 4];
            let mut cur = prev.clone();
            let mut tiles_total = 0f64;
            let mut nv12_total = 0f64;
            for i in 0..ITER {
                // Modify a small zone each iteration (simulate a moving window).
                let x = (i as u32 * 50) % w;
                let y = (i as u32 * 30) % h;
                for dy in 0..100u32.min(h - y) {
                    for dx in 0..100u32.min(w - x) {
                        let idx = ((y + dy) * w + (x + dx)) as usize * 4;
                        cur[idx] = 255;
                        cur[idx + 1] = 128;
                        cur[idx + 2] = 64;
                        cur[idx + 3] = 255;
                    }
                }
                let t0 = std::time::Instant::now();
                let (_cols, _rows, changed) = changed_tiles(&prev, &cur, w, h, TILE);
                tiles_total += t0.elapsed().as_secs_f64() * 1000.0;
                let _ = changed.iter().filter(|&&c| c).count();
                let t1 = std::time::Instant::now();
                let _nv12 = bgra_to_nv12(&cur, w, h);
                nv12_total += t1.elapsed().as_secs_f64() * 1000.0;
                std::mem::swap(&mut prev, &mut cur);
            }
            println!("{label}: tiles {:.2} ms, nv12 {:.2} ms", tiles_total / ITER as f64, nv12_total / ITER as f64);
        }
    }
}
