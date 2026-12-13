// Shared by build.rs and setup/build.rs: the program icon, drawn in code, as a .ico file.

// (The including build script imports `std::path::Path`.)
use std::io::Write;

/// Same artwork as the window icon: an accent rounded square with a `>_` prompt.
pub fn draw(n: u32) -> Vec<[u8; 4]> {
    let mut px = vec![[0u8; 4]; (n * n) as usize];
    let s = n as f32 / 64.0;
    let r = 14.0 * s;
    let accent = [0x3d, 0x8b, 0xfd];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = fx.clamp(r, n as f32 - r);
            let cy = fy.clamp(r, n as f32 - r);
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let a = (r - d + 0.5).clamp(0.0, 1.0);
            if a > 0.0 {
                px[(y * n + x) as usize] = [accent[0], accent[1], accent[2], (a * 255.0) as u8];
            }
        }
    }
    let white = |px: &mut Vec<[u8; 4]>, x: f32, y: f32| {
        let (x, y) = (x as i32, y as i32);
        if x >= 0 && y >= 0 && (x as u32) < n && (y as u32) < n {
            px[(y as u32 * n + x as u32) as usize] = [255, 255, 255, 255];
        }
    };
    // ">" chevron
    let steps = (12.0 * s).max(3.0) as i32;
    let thick = (5.0 * s).max(1.0) as i32;
    for t in 0..steps {
        for w in 0..thick {
            for yy in 0..(s.ceil() as i32).max(1) {
                let tx = 16.0 * s + t as f32 + w as f32;
                white(&mut px, tx, 20.0 * s + t as f32 + yy as f32);
                white(&mut px, tx, 44.0 * s - t as f32 - yy as f32);
            }
        }
    }
    // "_" cursor
    let (x0, x1) = ((34.0 * s) as i32, (50.0 * s) as i32);
    let (y0, y1) = ((40.0 * s) as i32, (45.0 * s).max(40.0 * s + 1.0) as i32);
    for x in x0..x1 {
        for y in y0..y1 {
            white(&mut px, x as f32, y as f32);
        }
    }
    px
}

/// Write a multi-size .ico using 32-bit BMP entries (no image libraries needed).
fn write_ico(path: &Path, sizes: &[u32]) -> std::io::Result<()> {
    let mut images: Vec<Vec<u8>> = Vec::new();
    for &n in sizes {
        let px = draw(n);
        let mut b = Vec::new();
        // BITMAPINFOHEADER (height is doubled: colour + mask)
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(n as i32).to_le_bytes());
        b.extend_from_slice(&((n * 2) as i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(&[0u8; 24]);
        // Pixels bottom-up, BGRA
        for y in (0..n).rev() {
            for x in 0..n {
                let [r, g, bl, a] = px[(y * n + x) as usize];
                b.extend_from_slice(&[bl, g, r, a]);
            }
        }
        // AND mask (all zero = use alpha), rows padded to 4 bytes
        let row = (n.div_ceil(32) * 4) as usize;
        b.extend(std::iter::repeat_n(0u8, row * n as usize));
        images.push(b);
    }
    let mut f = std::fs::File::create(path)?;
    f.write_all(&[0, 0, 1, 0])?;
    f.write_all(&(sizes.len() as u16).to_le_bytes())?;
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (i, &n) in sizes.iter().enumerate() {
        let dim = if n >= 256 { 0u8 } else { n as u8 };
        f.write_all(&[dim, dim, 0, 0])?;
        f.write_all(&1u16.to_le_bytes())?;
        f.write_all(&32u16.to_le_bytes())?;
        f.write_all(&(images[i].len() as u32).to_le_bytes())?;
        f.write_all(&offset.to_le_bytes())?;
        offset += images[i].len() as u32;
    }
    for img in images {
        f.write_all(&img)?;
    }
    Ok(())
}
