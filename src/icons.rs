//! Getting the best-looking icon for an .exe / .lnk / .url (Steam, Epic, ...) file.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::core::GUID;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::UI::Controls::{ImageList_GetIcon, ILD_TRANSPARENT};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::render::Image;
use crate::util::{from_wide, wide};

const IID_IIMAGELIST: GUID = GUID::from_u128(0x46eb5926_582e_4017_9fdf_e8998daa0950);

fn expand_env(s: &str) -> String {
    let src = wide(s);
    let mut buf = vec![0u16; 4096];
    let n = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize > buf.len() {
        s.to_string()
    } else {
        from_wide(&buf)
    }
}

/// Internet shortcuts (Steam/Epic "Create desktop shortcut") store their icon in the file.
fn url_icon_location(path: &str) -> Option<(String, i32)> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut file = None;
    let mut index = 0;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("IconFile=") {
            file = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("IconIndex=") {
            index = v.trim().parse().unwrap_or(0);
        }
    }
    file.filter(|f| !f.is_empty()).map(|f| (f, index))
}

fn extract_exact(file: &str, index: i32, size: i32) -> HICON {
    let f = wide(&expand_env(file));
    let mut icon: HICON = null_mut();
    let mut id: u32 = 0;
    let n = unsafe { PrivateExtractIconsW(f.as_ptr(), index, size, size, &mut icon, &mut id, 1, 0) };
    if n == 0 || n == u32::MAX || icon.is_null() || icon as isize == -1 {
        null_mut()
    } else {
        icon
    }
}

/// Load an icon for `path` rendered at `size` pixels. Caller owns the HICON.
/// `exact` is false when only a generic shell icon could be found.
pub fn load(path: &str, size: i32) -> (HICON, bool) {
    let lower = path.to_ascii_lowercase();
    let wpath = wide(path);
    let mut candidates: Vec<(String, i32)> = Vec::new();

    if lower.ends_with(".url") {
        if let Some(loc) = url_icon_location(path) {
            candidates.push(loc);
        }
    }
    unsafe {
        let mut sfi: SHFILEINFOW = zeroed();
        if SHGetFileInfoW(wpath.as_ptr(), 0, &mut sfi, size_of::<SHFILEINFOW>() as u32, SHGFI_ICONLOCATION) != 0 {
            let loc = from_wide(&sfi.szDisplayName);
            if !loc.is_empty() {
                candidates.push((loc, sfi.iIcon));
            }
        }
    }
    if lower.ends_with(".exe") || lower.ends_with(".ico") || lower.ends_with(".dll") {
        candidates.push((path.to_string(), 0));
    }

    for (file, idx) in candidates {
        let icon = extract_exact(&file, idx, size);
        if !icon.is_null() {
            return (icon, true);
        }
    }

    // Fallback: the shell's own (48px) icon for the file, as Explorer shows it.
    unsafe {
        let mut sfi: SHFILEINFOW = zeroed();
        if SHGetFileInfoW(wpath.as_ptr(), 0, &mut sfi, size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX) != 0 {
            let mut list: *mut c_void = null_mut();
            if SHGetImageList(SHIL_EXTRALARGE as i32, &IID_IIMAGELIST, &mut list) >= 0 && !list.is_null() {
                let icon = ImageList_GetIcon(list as _, sfi.iIcon, ILD_TRANSPARENT);
                if !icon.is_null() {
                    return (icon, false);
                }
            }
        }
        let mut sfi: SHFILEINFOW = zeroed();
        SHGetFileInfoW(
            wpath.as_ptr(),
            0,
            &mut sfi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        (sfi.hIcon, false)
    }
}

// ---------------------------------------------------------- icon cache ----
//
// Every icon that loads properly is saved to %APPDATA%\SideDock\icons, so a
// tile keeps its icon even if the shortcut or game folder it came from is
// later deleted or moved.

fn cache_file(key: &str) -> std::path::PathBuf {
    // FNV-1a: a stable file name per app path.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in key.to_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    crate::settings::dir().join("icons").join(format!("{h:016x}.icon"))
}

const MAGIC: &[u8; 4] = b"SDI1";

fn cached_size(key: &str) -> Option<i32> {
    use std::io::Read;
    let mut f = std::fs::File::open(cache_file(key)).ok()?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head).ok()?;
    (&head[..4] == MAGIC).then(|| i32::from_le_bytes(head[4..8].try_into().unwrap()))
}

/// Remember this icon (keeps the largest size seen).
pub fn save_cached(key: &str, img: &Image) {
    if img.data.is_empty() || cached_size(key).is_some_and(|s| s >= img.w) {
        return;
    }
    let mut out = Vec::with_capacity(12 + img.data.len() * 4);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&img.w.to_le_bytes());
    out.extend_from_slice(&img.h.to_le_bytes());
    for p in &img.data {
        out.extend_from_slice(&p.to_le_bytes());
    }
    let path = cache_file(key);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, out);
}

/// The remembered icon, scaled to `size`.
pub fn load_cached(key: &str, size: i32) -> Option<Image> {
    let b = std::fs::read(cache_file(key)).ok()?;
    if b.len() < 12 || &b[..4] != MAGIC {
        return None;
    }
    let w = i32::from_le_bytes(b[4..8].try_into().ok()?);
    let h = i32::from_le_bytes(b[8..12].try_into().ok()?);
    if w <= 0 || h <= 0 || b.len() < 12 + (w * h * 4) as usize {
        return None;
    }
    let data = b[12..12 + (w * h * 4) as usize].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    Some(resample(&Image { w, h, data }, size))
}

/// Resize a premultiplied image (area-average when shrinking, bilinear when growing).
pub fn resample(img: &Image, size: i32) -> Image {
    if img.w == size && img.h == size {
        return img.clone();
    }
    let (sw, sh) = (img.w as f32, img.h as f32);
    let mut data = vec![0u32; (size * size) as usize];
    let scale = sw / size as f32;
    for y in 0..size {
        for x in 0..size {
            let mut acc = [0f32; 4];
            let mut n = 0f32;
            if scale > 1.0 {
                let (x0, y0) = ((x as f32 * scale) as i32, (y as f32 * scale) as i32);
                let x1 = (((x + 1) as f32 * scale).ceil() as i32).min(img.w);
                let y1 = (((y + 1) as f32 * scale).ceil() as i32).min(img.h);
                for sy in y0..y1.max(y0 + 1) {
                    for sx in x0..x1.max(x0 + 1) {
                        let p = img.data[(sy.min(img.h - 1) * img.w + sx.min(img.w - 1)) as usize];
                        for (k, s) in [24, 16, 8, 0].iter().enumerate() {
                            acc[k] += ((p >> s) & 255) as f32;
                        }
                        n += 1.0;
                    }
                }
            } else {
                let fx = ((x as f32 + 0.5) * scale - 0.5).clamp(0.0, sw - 1.0);
                let fy = ((y as f32 + 0.5) * scale - 0.5).clamp(0.0, sh - 1.0);
                let (ix, iy) = (fx as i32, fy as i32);
                let (tx, ty) = (fx - ix as f32, fy - iy as f32);
                for (dx, dy, wgt) in [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] {
                    let p = img.data[(((iy + dy).min(img.h - 1)) * img.w + (ix + dx).min(img.w - 1)) as usize];
                    for (k, s) in [24, 16, 8, 0].iter().enumerate() {
                        acc[k] += ((p >> s) & 255) as f32 * wgt;
                    }
                }
                n = 1.0;
            }
            let c = |k: usize| ((acc[k] / n).round() as u32).min(255);
            data[(y * size + x) as usize] = c(0) << 24 | c(1).min(c(0)) << 16 | c(2).min(c(0)) << 8 | c(3).min(c(0));
        }
    }
    Image { w: size, h: size, data }
}

/// Decode a PNG into a premultiplied square image (non-square art is centred).
pub fn decode_png(bytes: &[u8]) -> Option<Image> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as i32, info.height as i32);
    if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
        return None;
    }
    let chans = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Grayscale => 1,
        _ => return None,
    };
    let side = w.max(h);
    let (ox, oy) = ((side - w) / 2, (side - h) / 2);
    let mut data = vec![0u32; (side * side) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * chans) as usize;
            let px = &buf[i..i + chans as usize];
            let (r, g, b, a) = match chans {
                4 => (px[0], px[1], px[2], px[3]),
                3 => (px[0], px[1], px[2], 255),
                2 => (px[0], px[0], px[0], px[1]),
                _ => (px[0], px[0], px[0], 255),
            };
            let a32 = a as u32;
            let pm = |c: u8| (c as u32 * a32 + 127) / 255;
            data[((y + oy) * side + x + ox) as usize] = a32 << 24 | pm(r) << 16 | pm(g) << 8 | pm(b);
        }
    }
    Some(Image { w: side, h: side, data })
}

/// A PNG file as an icon at `size` px.
pub fn load_png(path: &str, size: i32) -> Option<Image> {
    let bytes = std::fs::read(path).ok()?;
    decode_png(&bytes).map(|img| resample(&img, size))
}

/// True if the image has no visible pixels.
pub fn is_blank(img: &Image) -> bool {
    img.data.iter().all(|p| p >> 24 < 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_keeps_colour_and_size() {
        let img = Image { w: 4, h: 4, data: vec![0xFF20_4080; 16] };
        let small = resample(&img, 2);
        assert_eq!((small.w, small.h), (2, 2));
        assert!(small.data.iter().all(|&p| p == 0xFF20_4080));
        let big = resample(&img, 8);
        assert!(big.data.iter().all(|&p| p == 0xFF20_4080));
        assert!(!is_blank(&big));
        assert!(is_blank(&Image { w: 1, h: 1, data: vec![0] }));
    }

    /// Writes /tmp/apptabs_icons.ppm: each style at tray sizes on a light and
    /// a dark taskbar, plus an 8× zoom of the 16 px one.
    #[test]
    #[ignore]
    fn preview_icons() {
        let sizes = [16, 20, 24, 32, 48];
        let (cell, rows) = (60, 4);
        let zoom = 8;
        let w = cell * sizes.len() as i32 * 2 + 16 * zoom + 40;
        let h = rows * (16 * zoom + 20) + 20;
        let mut img = vec![0x202020u32; (w * h) as usize];
        for style in 0..4u8 {
            let oy = 20 + style as i32 * (16 * zoom + 20);
            for (half, bg) in [(0, 0xF3F3F3u32), (1, 0x202020u32)] {
                for (n, &sz) in sizes.iter().enumerate() {
                    let ox = half * cell * sizes.len() as i32 + n as i32 * cell;
                    for y in 0..cell {
                        for x in 0..cell {
                            img[((oy + y) * w + ox + x) as usize] = bg;
                        }
                    }
                    let px = icon_pixels(sz, style);
                    for y in 0..sz {
                        for x in 0..sz {
                            let p = px[(y * sz + x) as usize];
                            let a = (p >> 24) as f32 / 255.0;
                            let o = ((oy + 10 + y) * w + ox + 10 + x) as usize;
                            img[o] = mix_rgb(img[o], p & 0xFFFFFF, a);
                        }
                    }
                }
            }
            let px = icon_pixels(16, style);
            let ox = cell * sizes.len() as i32 * 2 + 20;
            for y in 0..16 * zoom {
                for x in 0..16 * zoom {
                    let p = px[((y / zoom) * 16 + x / zoom) as usize];
                    let a = (p >> 24) as f32 / 255.0;
                    let o = ((oy + y) * w + ox + x) as usize;
                    img[o] = mix_rgb(0x2A2A2A, p & 0xFFFFFF, a);
                }
            }
        }
        let mut out = format!("P6 {w} {h} 255\n").into_bytes();
        for p in img {
            out.extend([(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
        std::fs::write("/tmp/apptabs_icons.ppm", out).unwrap();
    }

    /// Writes assets/apptabs.ico (the exe's icon) from the same drawing as the
    /// tray icon, at every size Windows asks for. Run after changing the logo:
    /// `cargo test write_app_ico -- --ignored`.
    #[test]
    #[ignore]
    fn write_app_ico() {
        let sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
        let mut images: Vec<(i32, Vec<u8>)> = Vec::new();
        for sz in sizes {
            let px = icon_pixels(sz, ICON_STYLE);
            let mut rgba = Vec::with_capacity(px.len() * 4);
            for p in px {
                rgba.extend([(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8]);
            }
            let mut out = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut out, sz as u32, sz as u32);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.write_header().unwrap().write_image_data(&rgba).unwrap();
            }
            images.push((sz, out));
        }
        // ICO: header, one directory entry per size, then the PNGs.
        let mut ico: Vec<u8> = vec![0, 0, 1, 0];
        ico.extend((images.len() as u16).to_le_bytes());
        let mut offset = 6 + 16 * images.len() as u32;
        for (sz, data) in &images {
            let d = if *sz >= 256 { 0 } else { *sz as u8 };
            ico.extend([d, d, 0, 0]);
            ico.extend(1u16.to_le_bytes()); // planes
            ico.extend(32u16.to_le_bytes()); // bits per pixel
            ico.extend((data.len() as u32).to_le_bytes());
            ico.extend(offset.to_le_bytes());
            offset += data.len() as u32;
        }
        for (_, data) in &images {
            ico.extend(data);
        }
        std::fs::create_dir_all("assets").unwrap();
        std::fs::write("assets/apptabs.ico", ico).unwrap();
    }

    #[test]
    fn decodes_png() {
        // Encode a 2x1 RGBA image (one opaque red, one transparent) and read it back.
        let mut bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bytes, 2, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[255, 0, 0, 255, 0, 0, 0, 0]).unwrap();
        }
        let img = decode_png(&bytes).unwrap();
        assert_eq!((img.w, img.h), (2, 2), "padded to a square");
        assert_eq!(img.data[0], 0xFFFF_0000, "opaque red, premultiplied");
        assert_eq!(img.data[1] >> 24, 0, "transparent stays transparent");
        assert!(decode_png(b"nope").is_none());
    }
}

/// A shape in unit coordinates (0..1 across the icon, y down).
type Shape = Box<dyn Fn(f32, f32) -> bool>;

fn rrect(x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> Shape {
    Box::new(move |x, y| {
        if x < x0 || x > x1 || y < y0 || y > y1 {
            return false;
        }
        // (A radius of half the width or more makes fully round ends.)
        let cx = if x1 - x0 <= 2.0 * r { (x0 + x1) / 2.0 } else { x.clamp(x0 + r, x1 - r) };
        let cy = if y1 - y0 <= 2.0 * r { (y0 + y1) / 2.0 } else { y.clamp(y0 + r, y1 - r) };
        (x - cx).powi(2) + (y - cy).powi(2) <= r * r
    })
}

/// A folder tab sticking out to the left from `xb` to `xt`, between y0 and
/// y1, with angled shoulders `run` long (like the tabs on the screen edge).
fn side_tab(xt: f32, xb: f32, y0: f32, y1: f32, run: f32) -> Shape {
    Box::new(move |x, y| {
        if y < y0 || y > y1 || x > xb {
            return false;
        }
        let into = ((y0 + run - y).max(y - (y1 - run))).max(0.0) / run;
        x >= xt + (xb - xt) * into
    })
}

fn union(a: Shape, b: Shape) -> Shape {
    Box::new(move |x, y| a(x, y) || b(x, y))
}

/// Grow a shape by `e` (for a darker outline drawn underneath it).
fn grow(a: std::rc::Rc<Shape>, e: f32) -> Shape {
    Box::new(move |x, y| {
        a(x, y) || a(x - e, y) || a(x + e, y) || a(x, y - e) || a(x, y + e) || a(x - e, y - e) || a(x + e, y + e) || a(x - e, y + e) || a(x + e, y - e)
    })
}

/// Paint layers (back to front) into straight-alpha ARGB pixels, 4×4 supersampled.
fn paint_layers(sz: i32, layers: &[(Shape, u32)]) -> Vec<u32> {
    const N: i32 = 4;
    let f = sz as f32;
    let mut out = vec![0u32; (sz * sz) as usize];
    for py in 0..sz {
        for px in 0..sz {
            let (mut a, mut r, mut g, mut b) = (0f32, 0f32, 0f32, 0f32);
            for sy in 0..N {
                for sx in 0..N {
                    let x = (px as f32 + (sx as f32 + 0.5) / N as f32) / f;
                    let y = (py as f32 + (sy as f32 + 0.5) / N as f32) / f;
                    // The front-most layer that covers this sample wins.
                    if let Some((_, c)) = layers.iter().rev().find(|(s, _)| s(x, y)) {
                        a += 1.0;
                        r += ((c >> 16) & 255) as f32;
                        g += ((c >> 8) & 255) as f32;
                        b += (c & 255) as f32;
                    }
                }
            }
            if a > 0.0 {
                let n = (N * N) as f32;
                let (r, g, b) = (r / a, g / a, b / a);
                let alpha = (a / n * 255.0).round() as u32;
                out[(py * sz + px) as usize] = alpha << 24 | (r.round() as u32) << 16 | (g.round() as u32) << 8 | b.round() as u32;
            }
        }
    }
    out
}

/// AppTabs's tray icon in one of the candidate styles (straight-alpha ARGB).
/// 0: an open folder with an app inside, its tab out to the side.
/// 1: a stack of tabs on a screen edge.
/// 2: a folder seen from the front, an app window tucked inside.
/// 3: three rounded bars (amber, green, violet): the AppTabs logo.
pub fn icon_pixels(sz: i32, style: u8) -> Vec<u32> {
    use std::rc::Rc;
    let px = 1.0 / sz as f32;
    let line = px.max(0.04); // outline about one pixel at tray size
    match style {
        0 => {
            let manila = 0xEAD9A7;
            let folder: Rc<Shape> = Rc::new(union(rrect(0.24, 0.06, 0.98, 0.94, 0.07), side_tab(0.04, 0.26, 0.12, 0.50, 0.08)));
            let f2 = folder.clone();
            vec![
                (grow(folder, line), 0x8A6A2A),
                (Box::new(move |x, y| f2(x, y)) as Shape, manila),
                (rrect(0.34, 0.16, 0.88, 0.84, 0.05), 0x1E1F22),
                (rrect(0.34, 0.16, 0.88, 0.28, 0.05), 0x3A3D44),
            ]
            .pipe(|l| paint_layers(sz, &l))
        }
        1 => {
            let cols = [0xF2C14Eu32, 0x2FBF71, 0x7C6CF2];
            let mut layers: Vec<(Shape, u32)> = Vec::new();
            let spans = [(0.04, 0.34), (0.35, 0.65), (0.66, 0.96)];
            for (i, &(y0, y1)) in spans.iter().enumerate().rev() {
                let t: Rc<Shape> = Rc::new(union(side_tab(0.10, 0.70, y0, y1, 0.08), rrect(0.62, 0.02, 0.98, 0.98, 0.05)));
                let t2 = t.clone();
                layers.push((grow(t, line), mix_rgb(cols[i], 0x000000, 0.35)));
                layers.push((Box::new(move |x, y| t2(x, y)), cols[i]));
            }
            paint_layers(sz, &layers)
        }
        3 => {
            // Snapped to whole pixels so the bars stay crisp at tray sizes.
            let f = sz as f32;
            let bw = (f * 0.25).round().max(2.0);
            let gap = (f * 0.1).round().max(1.0);
            let total = 3.0 * bw + 2.0 * gap;
            let h = (bw * 14.0 / 5.0).round().min(f - 2.0);
            let (x0, y0) = (((f - total) / 2.0).floor(), ((f - h) / 2.0).floor());
            let cols = [0xF2C14Eu32, 0x2FBF71, 0x7C6CF2];
            let layers: Vec<(Shape, u32)> = (0..3)
                .map(|n| {
                    let x = x0 + n as f32 * (bw + gap);
                    (rrect(x / f, y0 / f, (x + bw) / f, (y0 + h) / f, bw / 2.0 / f), cols[n])
                })
                .collect();
            paint_layers(sz, &layers)
        }
        _ => {
            let back: Rc<Shape> = Rc::new(union(rrect(0.04, 0.16, 0.96, 0.92, 0.07), rrect(0.04, 0.08, 0.44, 0.26, 0.06)));
            let front: Rc<Shape> = Rc::new(rrect(0.04, 0.50, 0.96, 0.92, 0.07));
            let (b2, f2) = (back.clone(), front.clone());
            vec![
                (grow(back, line), 0x8A6A2A),
                (Box::new(move |x, y| b2(x, y)) as Shape, 0xC9AE6C),
                (rrect(0.16, 0.24, 0.84, 0.72, 0.05), 0x1E1F22),
                (rrect(0.16, 0.24, 0.84, 0.34, 0.05), 0x3A3D44),
                (grow(front, line), 0x8A6A2A),
                (Box::new(move |x, y| f2(x, y)), 0xEAD9A7),
            ]
            .pipe(|l| paint_layers(sz, &l))
        }
    }
}

fn mix_rgb(a: u32, b: u32, t: f32) -> u32 {
    let ch = |c: u32, s: u32| ((c >> s) & 255) as f32;
    let m = |s: u32| ((ch(a, s) + (ch(b, s) - ch(a, s)) * t).round() as u32) << s;
    m(16) | m(8) | m(0)
}

trait Pipe: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> Pipe for T {}

/// The style used for the tray icon.
pub const ICON_STYLE: u8 = 3;

/// AppTabs's own little icon (tray).
pub fn make_app_icon(sz: i32) -> HICON {
    unsafe {
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = sz;
        bmi.bmiHeader.biHeight = -sz;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as u32;
        let mut bits: *mut c_void = null_mut();
        let color = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if color.is_null() || bits.is_null() {
            return LoadIconW(null_mut(), IDI_APPLICATION);
        }
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (sz * sz) as usize);
        px.copy_from_slice(&icon_pixels(sz, ICON_STYLE));
        let mask_bytes = vec![0u8; (((sz + 15) / 16 * 2) * sz) as usize];
        let mask = CreateBitmap(sz, sz, 1, 1, mask_bytes.as_ptr() as *const c_void);
        let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info);
        DeleteObject(mask as HGDIOBJ);
        DeleteObject(color as HGDIOBJ);
        icon
    }
}
