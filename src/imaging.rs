//! Screenshot preparation: sensible compression before transfer.
//!
//! Screenshots of text compress best as PNG (sharp, lossless). Very large or
//! photographic images fall back to high-quality JPEG. Huge images are scaled so
//! the longest side is at most [`MAX_SIDE`] pixels.

use std::io::Cursor;

use anyhow::{Result, anyhow};
use image::{ImageEncoder, RgbaImage, imageops::FilterType};

/// Longest side after scaling.
pub const MAX_SIDE: u32 = 3840;
/// PNGs larger than this are re-encoded as JPEG.
pub const PNG_LIMIT: usize = 2_500_000;
/// JPEG quality for the fallback.
pub const JPEG_QUALITY: u8 = 88;

/// An image ready to send.
#[derive(Clone)]
pub struct Prepared {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Prepared({}x{} {} {} bytes)", self.width, self.height, self.mime, self.bytes.len())
    }
}

/// Compress an RGBA image for transfer.
pub fn prepare(img: &RgbaImage) -> Result<Prepared> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err(anyhow!("empty image"));
    }
    // Only allocate a new buffer when the image actually needs scaling.
    let scaled = (w.max(h) > MAX_SIDE).then(|| {
        let scale = MAX_SIDE as f32 / w.max(h) as f32;
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        image::imageops::resize(img, nw, nh, FilterType::Triangle)
    });
    let rgba = scaled.as_ref().unwrap_or(img);
    let (w, h) = rgba.dimensions();
    let opaque = rgba.pixels().all(|p| p.0[3] == 255);
    if !opaque {
        let bytes = encode_png(rgba.as_raw(), w, h, image::ExtendedColorType::Rgba8)?;
        return Ok(Prepared { bytes, mime: "image/png", width: w, height: h });
    }
    // One RGB buffer is shared by the PNG and JPEG encoders.
    let rgb: Vec<u8> = rgba.pixels().flat_map(|p| [p.0[0], p.0[1], p.0[2]]).collect();
    let png = encode_png(&rgb, w, h, image::ExtendedColorType::Rgb8)?;
    if png.len() <= PNG_LIMIT {
        return Ok(Prepared { bytes: png, mime: "image/png", width: w, height: h });
    }
    let jpg = encode_jpeg(&rgb, w, h)?;
    if jpg.len() < png.len() {
        Ok(Prepared { bytes: jpg, mime: "image/jpeg", width: w, height: h })
    } else {
        Ok(Prepared { bytes: png, mime: "image/png", width: w, height: h })
    }
}

/// Prepare image bytes already in a file format (dropped or picked file).
pub fn prepare_bytes(bytes: &[u8]) -> Result<Prepared> {
    let img = decode(bytes)?;
    prepare(&img)
}

/// Decode PNG/JPEG bytes into RGBA.
pub fn decode(bytes: &[u8]) -> Result<RgbaImage> {
    let img = image::load_from_memory(bytes)?;
    Ok(img.to_rgba8())
}

/// Scale an image to fit in `max` x `max` (used for chat thumbnails).
pub fn thumbnail(img: &RgbaImage, max: u32) -> RgbaImage {
    if img.width() <= max && img.height() <= max {
        return img.clone();
    }
    image::imageops::thumbnail(img, max, max)
}

fn encode_png(raw: &[u8], width: u32, height: u32, color: image::ExtendedColorType) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new_with_quality(
        Cursor::new(&mut out),
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    );
    enc.write_image(raw, width, height, color)?;
    Ok(out)
}

fn encode_jpeg(raw: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut out), JPEG_QUALITY);
    enc.write_image(raw, width, height, image::ExtendedColorType::Rgb8)?;
    Ok(out)
}

/// A synthetic "screenshot" used by demo mode and tests: a window-like picture
/// with bars and text-like stripes.
pub fn sample_screenshot(w: u32, h: u32, seed: u32) -> RgbaImage {
    let mut img = RgbaImage::new(w, h);
    let mut s = seed.wrapping_mul(2654435761).wrapping_add(12345);
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s
    };
    for (x, y, p) in img.enumerate_pixels_mut() {
        let t = y as f32 / h as f32;
        let bg = [(24.0 + 10.0 * t) as u8, (28.0 + 12.0 * t) as u8, (36.0 + 18.0 * t) as u8, 255];
        *p = image::Rgba(bg);
        if y < h / 14 {
            *p = image::Rgba([45, 50, 62, 255]);
        }
        if x < w / 6 && y >= h / 14 {
            *p = image::Rgba([33, 37, 46, 255]);
        }
    }
    // Text-like lines.
    let line_h = (h / 28).max(4);
    let mut y = h / 14 + line_h;
    while y + line_h < h {
        let start = w / 6 + w / 30;
        let len = (rnd() % (w * 2 / 3)).max(w / 8);
        let color = match rnd() % 5 {
            0 => [96, 165, 250, 255],
            1 => [134, 239, 172, 255],
            2 => [252, 165, 165, 255],
            _ => [203, 213, 225, 255],
        };
        for yy in y..(y + line_h / 2).min(h) {
            for xx in start..(start + len).min(w) {
                if (xx / 7) % 9 != 0 {
                    img.put_pixel(xx, yy, image::Rgba(color));
                }
            }
        }
        y += line_h;
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_and_round_trips() {
        let img = sample_screenshot(800, 500, 7);
        let p = prepare(&img).unwrap();
        assert_eq!((p.width, p.height), (800, 500));
        let back = decode(&p.bytes).unwrap();
        assert_eq!((back.width(), back.height()), (800, 500));
    }

    #[test]
    fn scales_down_huge_images() {
        let img = RgbaImage::from_pixel(5000, 1000, image::Rgba([10, 20, 30, 255]));
        let p = prepare(&img).unwrap();
        assert_eq!(p.width, MAX_SIDE);
        assert_eq!(p.height, 768);
    }
}
