//! A tiny software renderer: premultiplied BGRA buffers, anti-aliased rounded
//! rectangles, soft shadows, icon blits and GDI-rasterised text masks.
//! Everything ends up in a DIB that is handed to UpdateLayeredWindow.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{DrawIconEx, UpdateLayeredWindow, DI_NORMAL, HICON, ULW_ALPHA};

use crate::util::wide_n;

/// A 32-bit top-down DIB section selected into its own memory DC.
pub struct Dib {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

impl Dib {
    pub fn new(w: i32, h: i32) -> Dib {
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h; // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as u32;
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let old = SelectObject(dc, bmp as HGDIOBJ);
            let mut d = Dib { dc, bmp, old, bits: bits as *mut u32, w, h };
            d.pixels().fill(0);
            d
        }
    }

    /// A blank w×h picture kept in `slot`: the same one again (just cleared)
    /// while the size stays the same, so repaints don't make a new bitmap
    /// each time.
    pub fn reuse(slot: &mut Option<Dib>, w: i32, h: i32) -> &mut Dib {
        let (w, h) = (w.max(1), h.max(1));
        match slot {
            Some(d) if d.w == w && d.h == h => d.pixels().fill(0),
            _ => *slot = Some(Dib::new(w, h)),
        }
        slot.as_mut().unwrap()
    }

    pub fn pixels_ref(&self) -> &[u32] {
        if self.bits.is_null() {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize) }
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        if self.bits.is_null() {
            return &mut [];
        }
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp as HGDIOBJ);
            DeleteDC(self.dc);
        }
    }
}

/// 8-bit coverage mask (used for text).
#[derive(Default, Clone)]
pub struct Mask {
    pub w: i32,
    pub h: i32,
    pub data: Vec<u8>,
}

/// Premultiplied BGRA image (used for icons).
#[derive(Default, Clone)]
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub data: Vec<u32>,
}

pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub w: i32,
    pub h: i32,
    /// x0, y0, x1, y1 (exclusive)
    pub clip: [i32; 4],
}

#[inline]
fn blend(dst: &mut u32, sa: u32, sr: u32, sg: u32, sb: u32) {
    let d = *dst;
    let inv = 255 - sa;
    let da = d >> 24;
    let dr = (d >> 16) & 255;
    let dg = (d >> 8) & 255;
    let db = d & 255;
    let a = sa + (da * inv + 127) / 255;
    let r = sr + (dr * inv + 127) / 255;
    let g = sg + (dg * inv + 127) / 255;
    let b = sb + (db * inv + 127) / 255;
    *dst = a.min(255) << 24 | r.min(255) << 16 | g.min(255) << 8 | b.min(255);
}

#[inline]
fn premul(rgb: u32, a: f32) -> (u32, u32, u32, u32) {
    let a8 = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let r = ((rgb >> 16) & 255) * a8 / 255;
    let g = ((rgb >> 8) & 255) * a8 / 255;
    let b = (rgb & 255) * a8 / 255;
    (a8, r, g, b)
}

/// Signed distance from a point to a rounded rectangle (negative inside).
#[inline]
fn rrect_sd(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: i32, h: i32) -> Self {
        // If the surface couldn't be allocated, draw nothing rather than crash.
        let (w, h) = if w > 0 && h > 0 && px.len() >= (w * h) as usize { (w, h) } else { (0, 0) };
        Canvas { px, w, h, clip: [0, 0, w, h] }
    }

    pub fn reset_clip(&mut self) {
        self.clip = [0, 0, self.w, self.h];
    }

    pub fn set_clip(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        self.clip = [x0.clamp(0, self.w), y0.clamp(0, self.h), x1.clamp(0, self.w), y1.clamp(0, self.h)];
    }

    fn bounds(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> (i32, i32, i32, i32) {
        (
            (x0.floor() as i32).max(self.clip[0]),
            (y0.floor() as i32).max(self.clip[1]),
            (x1.ceil() as i32).min(self.clip[2]),
            (y1.ceil() as i32).min(self.clip[3]),
        )
    }

    /// Generic shaded rounded-rect pass. `shade(d)` maps signed distance to alpha.
    fn rrect_pass(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, grow: f32, rgb: u32, shade: impl Fn(f32) -> f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        if !(w.is_finite() && h.is_finite() && x.is_finite() && y.is_finite()) {
            return;
        }
        let hw = w / 2.0;
        let hh = h / 2.0;
        let r = if r.is_finite() { r.max(0.0).min(hw.min(hh)) } else { 0.0 };
        let (cx, cy) = (x + hw, y + hh);
        let (bx0, by0, bx1, by1) = self.bounds(x - grow, y - grow, x + w + grow, y + h + grow);
        for py in by0..by1 {
            let row = (py * self.w) as usize;
            for px in bx0..bx1 {
                let d = rrect_sd(px as f32 + 0.5, py as f32 + 0.5, cx, cy, hw, hh, r);
                let a = shade(d);
                if a <= 0.0 {
                    continue;
                }
                let (sa, sr, sg, sb) = premul(rgb, a);
                if sa > 0 {
                    blend(&mut self.px[row + px as usize], sa, sr, sg, sb);
                }
            }
        }
    }

    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgb: u32, alpha: f32) {
        self.rrect_pass(x, y, w, h, r, 1.0, rgb, |d| (0.5 - d).clamp(0.0, 1.0) * alpha);
    }

    /// Rounded rect filled with a per-pixel colour from `shader(px, py)` (opaque).
    pub fn fill_shader(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, shader: impl Fn(f32, f32) -> u32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let (hw, hh) = (w / 2.0, h / 2.0);
        let r = r.max(0.0).min(hw.min(hh));
        let (cx, cy) = (x + hw, y + hh);
        let (bx0, by0, bx1, by1) = self.bounds(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0);
        for py in by0..by1 {
            let row = (py * self.w) as usize;
            for px in bx0..bx1 {
                let d = rrect_sd(px as f32 + 0.5, py as f32 + 0.5, cx, cy, hw, hh, r);
                let a = (0.5 - d).clamp(0.0, 1.0);
                if a <= 0.0 {
                    continue;
                }
                let (sa, sr, sg, sb) = premul(shader(px as f32 + 0.5, py as f32 + 0.5), a);
                if sa > 0 {
                    blend(&mut self.px[row + px as usize], sa, sr, sg, sb);
                }
            }
        }
    }

    pub fn stroke_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgb: u32, alpha: f32) {
        self.rrect_pass(x, y, w, h, r, 1.0, rgb, |d| {
            let outer = (0.5 - d).clamp(0.0, 1.0);
            let inner = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
            (outer - inner) * alpha
        });
    }

    /// Soft drop shadow drawn only outside the shape so translucent panels stay clean.
    pub fn shadow_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, size: f32, strength: f32) {
        if size <= 0.0 || strength <= 0.0 {
            return;
        }
        self.rrect_pass(x, y, w, h, r, size, 0x000000, |d| {
            if d <= -0.5 {
                return 0.0;
            }
            let t = (d / size).clamp(0.0, 1.0);
            let fall = (1.0 - t) * (1.0 - t);
            let edge = (d + 0.5).clamp(0.0, 1.0);
            fall * strength * edge
        });
    }

    pub fn blit(&mut self, img: &Image, x: i32, y: i32) {
        self.blit_raw(&img.data, img.w, img.h, x, y, 1.0);
    }

    /// Draw premultiplied pixels at (x, y), scaled by `alpha`.
    pub fn blit_raw(&mut self, src: &[u32], sw: i32, sh: i32, x: i32, y: i32, alpha: f32) {
        if sw <= 0 || sh <= 0 || src.len() < (sw * sh) as usize || alpha <= 0.0 {
            return;
        }
        let k = (alpha.min(1.0) * 256.0) as u32;
        let x0 = x.max(self.clip[0]);
        let y0 = y.max(self.clip[1]);
        let x1 = (x + sw).min(self.clip[2]);
        let y1 = (y + sh).min(self.clip[3]);
        for py in y0..y1 {
            let srow = ((py - y) * sw) as usize;
            let drow = (py * self.w) as usize;
            for px in x0..x1 {
                let p = src[srow + (px - x) as usize];
                let sa = ((p >> 24) * k) >> 8;
                if sa == 0 {
                    continue;
                }
                let ch = |s: u32| (((p >> s) & 255) * k) >> 8;
                blend(&mut self.px[drow + px as usize], sa, ch(16), ch(8), ch(0));
            }
        }
    }

    pub fn mask(&mut self, m: &Mask, x: i32, y: i32, rgb: u32, alpha: f32) {
        if m.data.len() < (m.w.max(0) * m.h.max(0)) as usize {
            return;
        }
        let x0 = x.max(self.clip[0]);
        let y0 = y.max(self.clip[1]);
        let x1 = (x + m.w).min(self.clip[2]);
        let y1 = (y + m.h).min(self.clip[3]);
        let a8 = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
        let (r, g, b) = ((rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255);
        for py in y0..y1 {
            let srow = ((py - y) * m.w) as usize;
            let drow = (py * self.w) as usize;
            for px in x0..x1 {
                let c = m.data[srow + (px - x) as usize] as u32;
                if c == 0 {
                    continue;
                }
                let sa = c * a8 / 255;
                blend(&mut self.px[drow + px as usize], sa, r * sa / 255, g * sa / 255, b * sa / 255);
            }
        }
    }
}

// ---------------------------------------------------------------- text ----

/// Text is rasterised at SS× size and box-filtered down. GDI's own
/// antialiasing is hinted to whole pixels, which looks "crunchy"; averaging
/// a 3× render gives soft, even edges at any size.
const SS: i32 = 3;

pub(crate) fn make_font(face: &str, px: i32, weight: i32, quality: u32) -> HFONT {
    let face_w = wide_n(crate::fonts::face_for(face, weight), 32);
    unsafe {
        CreateFontW(
            -px.max(1),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            quality,
            (DEFAULT_PITCH as u32) | (FF_SWISS as u32),
            face_w.as_ptr(),
        )
    }
}

/// A normal ClearType font for native controls (Settings, rename box).
pub fn create_ui_font(face: &str, px: i32, weight: i32) -> HFONT {
    make_font(face, px, weight, CLEARTYPE_QUALITY as u32)
}

/// Measures and renders smooth text in one font + letter spacing.
pub struct TextCtx {
    dc: HDC,
    old: HGDIOBJ,
    font: HFONT,
    spacing: i32, // final pixels
}

impl TextCtx {
    pub fn new(face: &str, px: i32, weight: i32, spacing: i32) -> TextCtx {
        let font = make_font(face, px * SS, weight, ANTIALIASED_QUALITY as u32);
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let old = SelectObject(dc, font as HGDIOBJ);
            SetTextCharacterExtra(dc, spacing * SS);
            TextCtx { dc, old, font, spacing }
        }
    }

    fn width_ss(&self, s: &str) -> i32 {
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        unsafe { GetTextExtentPoint32W(self.dc, w.as_ptr(), w.len() as i32, &mut sz) };
        // Letter spacing adds a trailing gap after the last glyph.
        sz.cx - (self.spacing * SS).max(0)
    }

    pub fn width(&self, s: &str) -> i32 {
        (self.width_ss(s) + SS - 1) / SS
    }

    pub fn height(&self) -> i32 {
        unsafe {
            let mut tm: TEXTMETRICW = zeroed();
            GetTextMetricsW(self.dc, &mut tm);
            (tm.tmHeight + SS - 1) / SS
        }
    }

    /// Word-wrap `text` into at most `max_lines` lines no wider than `max_w`,
    /// ending with an ellipsis if it had to be cut.
    pub fn wrap(&self, text: &str, max_w: i32, max_lines: usize) -> Vec<String> {
        let fits = |s: &str| self.width(s) <= max_w;
        let mut lines: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut truncated = false;
        'words: for word in text.split_whitespace() {
            let candidate = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if fits(&candidate) {
                cur = candidate;
                continue;
            }
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
                if lines.len() == max_lines {
                    truncated = true;
                    break 'words;
                }
            }
            // A single word wider than the line: break it by characters.
            for ch in word.chars() {
                let mut t = cur.clone();
                t.push(ch);
                if !fits(&t) && !cur.is_empty() {
                    lines.push(std::mem::replace(&mut cur, ch.to_string()));
                    if lines.len() == max_lines {
                        truncated = true;
                        break 'words;
                    }
                } else {
                    cur = t;
                }
            }
        }
        if !truncated && !cur.is_empty() {
            if lines.len() < max_lines {
                lines.push(cur);
            } else {
                truncated = true;
            }
        }
        if truncated {
            if let Some(last) = lines.last_mut() {
                let mut s = last.clone();
                loop {
                    let t = format!("{}…", s.trim_end());
                    if fits(&t) || s.is_empty() {
                        *last = t;
                        break;
                    }
                    s.pop();
                }
            }
        }
        lines
    }

    /// Rasterise centred lines into a coverage mask of width `w`.
    pub fn render(&self, lines: &[String], w: i32, line_h: i32) -> Mask {
        let w = w.max(1);
        let h = (line_h * lines.len() as i32).max(1);
        let (bw, bh) = (w * SS, h * SS);
        let mut dib = Dib::new(bw, bh);
        unsafe {
            let old = SelectObject(dib.dc, self.font as HGDIOBJ);
            SetBkMode(dib.dc, TRANSPARENT as i32);
            SetTextColor(dib.dc, 0x00FFFFFF);
            SetTextCharacterExtra(dib.dc, self.spacing * SS);
            for (i, line) in lines.iter().enumerate() {
                let wl: Vec<u16> = line.encode_utf16().collect();
                let x = (bw - self.width_ss(line)) / 2;
                TextOutW(dib.dc, x, i as i32 * line_h * SS, wl.as_ptr(), wl.len() as i32);
            }
            GdiFlush();
            SelectObject(dib.dc, old);
        }
        // Box-filter SS×SS blocks down; a gentle gamma keeps light-on-dark
        // text from looking thin.
        let src = dib.pixels();
        if src.len() < (bw * bh) as usize {
            return Mask { w, h, data: vec![0; (w * h) as usize] };
        }
        let lut: Vec<u8> = (0..=255u32).map(|v| ((v as f32 / 255.0).powf(0.8) * 255.0).round() as u8).collect();
        let mut data = vec![0u8; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0u32;
                for sy in 0..SS {
                    let row = ((y * SS + sy) * bw + x * SS) as usize;
                    for sx in 0..SS as usize {
                        let p = src[row + sx];
                        sum += ((p >> 16) & 255).max((p >> 8) & 255).max(p & 255);
                    }
                }
                data[(y * w + x) as usize] = lut[(sum / (SS * SS) as u32) as usize];
            }
        }
        Mask { w, h, data }
    }
}

impl Drop for TextCtx {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteDC(self.dc);
            DeleteObject(self.font as HGDIOBJ);
        }
    }
}

/// Put (part of) a premultiplied surface on screen for a layered window.
/// Position, size, content and opacity change in one atomic step.
#[allow(clippy::too_many_arguments)]
pub unsafe fn present_layered(hwnd: HWND, dib: &Dib, x: i32, y: i32, w: i32, h: i32, src_x: i32, src_y: i32, alpha: u8) {
    let screen = GetDC(null_mut());
    let pos = POINT { x, y };
    let size = SIZE { cx: w.max(1), cy: h.max(1) };
    let src = POINT { x: src_x, y: src_y };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(hwnd, screen, &pos, &size, dib.dc, &src, 0, &blend, ULW_ALPHA);
    ReleaseDC(null_mut(), screen);
}

// --------------------------------------------------------------- icons ----

/// Render an HICON at `size` and recover true per-pixel alpha by drawing it on
/// black and on white. Works for modern alpha icons and old masked ones alike.
pub fn icon_image(icon: HICON, size: i32) -> Image {
    let size = size.max(1);
    let mut dib = Dib::new(size, size);
    unsafe {
        dib.pixels().fill(0x00000000);
        DrawIconEx(dib.dc, 0, 0, icon, size, size, 0, null_mut(), DI_NORMAL);
        GdiFlush();
        if dib.pixels().is_empty() {
            return Image::default();
        }
        let black: Vec<u32> = dib.pixels().to_vec();
        dib.pixels().fill(0x00FFFFFF);
        DrawIconEx(dib.dc, 0, 0, icon, size, size, 0, null_mut(), DI_NORMAL);
        GdiFlush();
        let white = dib.pixels();
        let data = black
            .iter()
            .zip(white.iter())
            .map(|(&b, &w)| {
                let ch = |v: u32, s: u32| (v >> s) & 255;
                let diff = [16, 8, 0]
                    .iter()
                    .map(|&s| ch(w, s).saturating_sub(ch(b, s)))
                    .max()
                    .unwrap_or(0);
                let a = 255 - diff.min(255);
                let r = ch(b, 16).min(a);
                let g = ch(b, 8).min(a);
                let bl = ch(b, 0).min(a);
                a << 24 | r << 16 | g << 8 | bl
            })
            .collect();
        Image { w: size, h: size, data }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders the panel's shapes to a PPM so the anti-aliasing can be eyeballed.
    #[test]
    #[ignore]
    fn preview_shapes() {
        let (w, h) = (360, 420);
        let mut px = vec![0u32; (w * h) as usize];
        let mut c = Canvas::new(&mut px, w, h);
        c.shadow_rrect(18.0, 21.0, 308.0, 380.0, 14.0, 18.0, 0.25);
        c.fill_rrect(18.0, 18.0, 308.0, 380.0, 14.0, 0x14171B, 0.96);
        c.stroke_rrect(18.0, 18.0, 308.0, 380.0, 14.0, 0x2E343C, 1.0);
        for i in 0..9 {
            let (col, row) = ((i % 3) as f32, (i / 3) as f32);
            let x = 30.0 + col * 96.0;
            let y = 58.0 + row * 108.0;
            if i == 4 {
                c.fill_rrect(x, y, 92.0, 104.0, 10.0, 0x262B32, 1.0);
            }
            if i == 8 {
                c.fill_rrect(x, y, 92.0, 104.0, 10.0, 0x262B32, 0.45);
                c.fill_rrect(x + 36.0, y + 33.0, 20.0, 2.0, 1.0, 0x7E8794, 1.0);
                c.fill_rrect(x + 45.0, y + 24.0, 2.0, 20.0, 1.0, 0x7E8794, 1.0);
            } else {
                c.fill_rrect(x + 22.0, y + 10.0, 48.0, 48.0, 10.0, 0x5B8CFF - (i as u32) * 0x0A0500, 1.0);
                c.fill_rrect(x + 16.0, y + 68.0, 60.0, 6.0, 3.0, 0xDEE2E8, 0.8);
            }
        }
        // Composite over a desktop-ish gradient and write PPM.
        let mut out = format!("P6 {w} {h} 255\n").into_bytes();
        for y in 0..h {
            for x in 0..w {
                let p = px[(y * w + x) as usize];
                let a = (p >> 24) as f32 / 255.0;
                let bg = [60.0 + y as f32 * 0.15, 95.0 + y as f32 * 0.1, 130.0];
                for (i, s) in [16, 8, 0].iter().enumerate() {
                    let c = ((p >> s) & 255) as f32;
                    out.push((c + bg[i] * (1.0 - a)).min(255.0) as u8);
                }
            }
        }
        std::fs::write("/tmp/preview.ppm", out).unwrap();
    }
}
