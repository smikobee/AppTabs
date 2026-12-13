//! Shared look for SideDock's windows (Settings, Add apps & games):
//! Windows 11-style colours and fonts, plus smooth owner-drawn buttons,
//! toggles, swatches and sidebar items.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::render::{create_ui_font, Canvas, Dib};
use crate::util::{from_wide, wide};

// Colours as 0xRRGGBB.
pub const BG: u32 = 0xF3F3F3;
pub const CARD: u32 = 0xFFFFFF;
pub const CARD_BORDER: u32 = 0xE5E5E5;
pub const TEXT: u32 = 0x1A1A1A;
pub const SUBTEXT: u32 = 0x616161;
pub const ACCENT: u32 = 0x005FB8;
pub const ACCENT_DOWN: u32 = 0x004A8F;
pub const NAV_SELECTED: u32 = 0xE9E9E9;

/// 0xRRGGBB -> GDI COLORREF (0x00BBGGRR).
pub const fn cref(rgb: u32) -> u32 {
    ((rgb >> 16) & 0xFF) | (rgb & 0xFF00) | ((rgb & 0xFF) << 16)
}

pub struct Kit {
    pub k: f32,
    pub font: HFONT,
    pub bold: HFONT,
    pub title: HFONT,
    pub small: HFONT,
    pub glyphs: HFONT,
    pub bg: HBRUSH,
    pub card: HBRUSH,
}

impl Kit {
    pub fn new(k: f32) -> Kit {
        let px = |v: i32| (v as f32 * k).round() as i32;
        let face = ui_face();
        let glyph_face = if font_exists("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
        unsafe {
            Kit {
                k,
                font: create_ui_font(face, px(14), 400),
                bold: create_ui_font(face, px(14), 600),
                title: create_ui_font(face, px(26), 600),
                small: create_ui_font(face, px(12), 400),
                glyphs: create_ui_font(glyph_face, px(16), 400),
                bg: CreateSolidBrush(cref(BG)),
                card: CreateSolidBrush(cref(CARD)),
            }
        }
    }

    pub fn px(&self, v: i32) -> i32 {
        (v as f32 * self.k).round() as i32
    }
}

impl Drop for Kit {
    fn drop(&mut self) {
        unsafe {
            for f in [self.font, self.bold, self.title, self.small, self.glyphs] {
                DeleteObject(f as HGDIOBJ);
            }
            DeleteObject(self.bg as HGDIOBJ);
            DeleteObject(self.card as HGDIOBJ);
        }
    }
}

fn font_exists(face: &str) -> bool {
    unsafe {
        let f = create_ui_font(face, 12, 400);
        let dc = CreateCompatibleDC(null_mut());
        let old = SelectObject(dc, f as HGDIOBJ);
        let mut buf = [0u16; 64];
        GetTextFaceW(dc, buf.len() as i32, buf.as_mut_ptr());
        SelectObject(dc, old);
        DeleteDC(dc);
        DeleteObject(f as HGDIOBJ);
        from_wide(&buf).eq_ignore_ascii_case(face)
    }
}

/// Windows 11's UI font if present, else Windows 10's.
pub fn ui_face() -> &'static str {
    static FACE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FACE.get_or_init(|| if font_exists("Segoe UI Variable Text") { "Segoe UI Variable Text" } else { "Segoe UI" })
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn child(parent: HWND, font: HFONT, class: &str, text: &str, style: u32, ex: u32, r: (i32, i32, i32, i32), id: usize) -> HWND {
    let c = wide(class);
    let t = wide(text);
    let h = CreateWindowExW(
        ex,
        c.as_ptr(),
        t.as_ptr(),
        WS_CHILD | style,
        r.0,
        r.1,
        r.2,
        r.3,
        parent,
        id as HMENU,
        GetModuleHandleW(null()),
        null(),
    );
    SendMessageW(h, WM_SETFONT, font as usize, 0);
    h
}

/// Offscreen painter: smooth shapes via the canvas, ClearType text via GDI,
/// then one blit (no flicker).
pub struct Painter {
    pub dib: Dib,
}

impl Painter {
    pub fn new(w: i32, h: i32, bg: u32) -> Painter {
        let mut dib = Dib::new(w, h);
        let px = dib.pixels();
        px.fill(0xFF00_0000 | bg);
        Painter { dib }
    }

    pub fn canvas(&mut self) -> Canvas<'_> {
        let (w, h) = (self.dib.w, self.dib.h);
        Canvas::new(self.dib.pixels(), w, h)
    }

    pub fn card(&mut self, r: RECT, radius: f32, fill: u32, border: Option<u32>) {
        let (x, y, w, h) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
        let mut c = self.canvas();
        c.fill_rrect(x, y, w, h, radius, fill, 1.0);
        if let Some(b) = border {
            c.stroke_rrect(x, y, w, h, radius, b, 1.0);
        }
    }

    pub fn text(&mut self, font: HFONT, s: &str, r: RECT, rgb: u32, flags: u32) {
        if s.is_empty() {
            return; // nothing to draw (and an empty buffer once crashed DrawText)
        }
        unsafe {
            let dc = self.dib.dc;
            let old = SelectObject(dc, font as HGDIOBJ);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, cref(rgb));
            let mut rr = r;
            // DrawText may write an ellipsis into the buffer when it shortens
            // text, so give it a terminated string with room to spare.
            let mut w: Vec<u16> = s.encode_utf16().collect();
            w.extend_from_slice(&[0; 8]);
            DrawTextW(dc, w.as_mut_ptr(), -1, &mut rr, flags | DT_NOPREFIX);
            SelectObject(dc, old);
            GdiFlush();
        }
    }

    pub unsafe fn blit(&self, hdc: HDC, x: i32, y: i32) {
        BitBlt(hdc, x, y, self.dib.w, self.dib.h, self.dib.dc, 0, 0, SRCCOPY);
    }
}

fn item_rect(dis: &DRAWITEMSTRUCT) -> (i32, i32) {
    (dis.rcItem.right - dis.rcItem.left, dis.rcItem.bottom - dis.rcItem.top)
}

fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

pub unsafe fn draw_button(dis: &DRAWITEMSTRUCT, kit: &Kit, label: &str, primary: bool, behind: u32) {
    let (w, h) = item_rect(dis);
    let down = dis.itemState & 0x0001 != 0; // ODS_SELECTED
    let disabled = dis.itemState & 0x0004 != 0; // ODS_DISABLED
    let mut p = Painter::new(w, h, behind);
    let r = kit.k * 5.0;
    let full = rect(0, 0, w, h);
    let (fill, border, text) = match (primary, down, disabled) {
        (_, _, true) => (0xF0F0F0, Some(0xE0E0E0), 0xA0A0A0),
        (true, false, _) => (ACCENT, None, 0xFFFFFF),
        (true, true, _) => (ACCENT_DOWN, None, 0xFFFFFF),
        (false, false, _) => (0xFDFDFD, Some(0xD6D6D6), TEXT),
        (false, true, _) => (0xF2F2F2, Some(0xCFCFCF), 0x5A5A5A),
    };
    p.card(rect(0, 0, w, h), r, fill, border);
    p.text(if primary { kit.bold } else { kit.font }, label, full, text, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    p.blit(dis.hDC, dis.rcItem.left, dis.rcItem.top);
}

/// A Windows 11 style on/off switch with its state written beside it.
pub unsafe fn draw_toggle(dis: &DRAWITEMSTRUCT, kit: &Kit, on: bool, behind: u32) {
    let (w, h) = item_rect(dis);
    let mut p = Painter::new(w, h, behind);
    let (sw, sh) = (kit.k * 40.0, kit.k * 20.0);
    let x = w as f32 - sw - 1.0;
    let y = (h as f32 - sh) / 2.0;
    {
        let mut c = p.canvas();
        if on {
            c.fill_rrect(x, y, sw, sh, sh / 2.0, ACCENT, 1.0);
            let kr = kit.k * 7.0;
            c.fill_rrect(x + sw - sh / 2.0 - kr, y + sh / 2.0 - kr, kr * 2.0, kr * 2.0, kr, 0xFFFFFF, 1.0);
        } else {
            c.fill_rrect(x, y, sw, sh, sh / 2.0, 0xFFFFFF, 1.0);
            c.stroke_rrect(x, y, sw, sh, sh / 2.0, 0x8A8A8A, 1.0);
            let kr = kit.k * 6.0;
            c.fill_rrect(x + sh / 2.0 - kr, y + sh / 2.0 - kr, kr * 2.0, kr * 2.0, kr, 0x5C5C5C, 1.0);
        }
    }
    let tr = rect(0, 0, (x - kit.k * 10.0) as i32, h);
    p.text(kit.font, if on { "On" } else { "Off" }, tr, TEXT, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    p.blit(dis.hDC, dis.rcItem.left, dis.rcItem.top);
}

pub unsafe fn draw_swatch(dis: &DRAWITEMSTRUCT, kit: &Kit, rgb: u32, behind: u32) {
    let (w, h) = item_rect(dis);
    let down = dis.itemState & 0x0001 != 0;
    let mut p = Painter::new(w, h, behind);
    let sw = kit.k * 44.0;
    let sh = h as f32 - kit.k * 8.0;
    let x = w as f32 - sw - 1.0;
    let y = (h as f32 - sh) / 2.0;
    {
        let mut c = p.canvas();
        c.fill_rrect(x, y, sw, sh, kit.k * 5.0, rgb, 1.0);
        c.stroke_rrect(x, y, sw, sh, kit.k * 5.0, if down { 0x707070 } else { 0xC8C8C8 }, 1.0);
    }
    let tr = rect(0, 0, (x - kit.k * 10.0) as i32, h);
    p.text(kit.font, &format!("#{:06X}", rgb & 0xFFFFFF), tr, SUBTEXT, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    p.blit(dis.hDC, dis.rcItem.left, dis.rcItem.top);
}

/// Sidebar entry: icon glyph + name, with a pill and accent bar when selected.
pub unsafe fn draw_nav_item(dis: &DRAWITEMSTRUCT, kit: &Kit, glyph: char, label: &str) {
    let (w, h) = item_rect(dis);
    let selected = dis.itemState & 0x0001 != 0;
    let mut p = Painter::new(w, h, BG);
    if selected {
        let m = kit.k * 2.0;
        let mut c = p.canvas();
        c.fill_rrect(0.0, m, w as f32, h as f32 - 2.0 * m, kit.k * 5.0, NAV_SELECTED, 1.0);
        let bh = kit.k * 16.0;
        c.fill_rrect(0.0, (h as f32 - bh) / 2.0, kit.k * 3.0, bh, kit.k * 1.5, ACCENT, 1.0);
    }
    let g = glyph.to_string();
    p.text(kit.glyphs, &g, rect(kit.px(14), 0, kit.px(40), h), TEXT, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    p.text(kit.font, label, rect(kit.px(48), 0, w, h), TEXT, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    p.blit(dis.hDC, dis.rcItem.left, dis.rcItem.top);
}

/// Hide dotted focus rectangles (Windows 11 controls show their own focus).
pub unsafe fn hide_focus_rects(hwnd: HWND) {
    SendMessageW(hwnd, WM_CHANGEUISTATE, 0x0001 | (0x0001 << 16), 0); // UIS_SET, UISF_HIDEFOCUS
}
