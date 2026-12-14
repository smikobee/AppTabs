//! The + tab: a small floating button beside the tabs that fades in only
//! while the mouse is right where it lives, and opens a menu of open windows
//! to dock.
#![allow(static_mut_refs)]

use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::pill::{self, Colors, Pill};
use crate::render::{Canvas, Dib, Image, Mask};
use crate::settings::{ColourBy, Edge};
use crate::util::wide;
use crate::{app, target};

pub const PLUS_CLASS: &str = "AppTabsPlus";
pub const MENU_CLASS: &str = "AppTabsDockMenu";

const ACC: u32 = 0x6B4EFF;
const ACC_SOFT: u32 = 0xEFEBFF;
const INK: u32 = 0x18181B;
const SUB: u32 = 0x71717A;

/// The + tab's own pill, in the current theme: same thickness as the real
/// tabs (`tab_width`), same roundness and attached/floating look; its
/// length along the edge is the one thing you set for it (`plus_h`).
unsafe fn pill_shape() -> (Pill, i32) {
    let a = app();
    let f = crate::styled(Pill::new(a.k, 0.0, a.set.roundness, a.set.tab_width, a.set.plus_h));
    // Room at both ends for a floating pill's soft shadow (none when attached).
    let m = f.shade.ceil() as i32;
    (f.at(m as f32), m)
}

/// Where the + tab lives: right where a tab would sit, one tab gap past the
/// last tab (or before the first) — same depth off the edge as the real
/// tabs (flush when attached, lifted with their shadow when floating).
pub unsafe fn rect() -> Option<RECT> {
    let a = app();
    if !a.set.plus_tab || a.drag.is_some() {
        return None;
    }
    if !a.edge_shown && !a.docks.is_empty() {
        return None; // hidden (over a fullscreen app)
    }
    let w = a.work;
    let (f, m) = pill_shape();
    let depth = f.closed_depth().ceil() as i32 + 1;
    let long = f.tab_len().round().max(1.0) as i32;
    let gap = a.px(a.set.pill_gap);
    let vertical = matches!(a.set.edge, Edge::Left | Edge::Right);
    let (a0, a1) = if a.docks.is_empty() {
        let mid = if vertical { (w.top + w.bottom) / 2 } else { (w.left + w.right) / 2 };
        (mid, mid)
    } else {
        // (The tabs themselves, not their apps' panels, which can be far longer.)
        (a.docks.iter().map(|d| d.tab_span.0).min().unwrap_or(0), a.docks.iter().map(|d| d.tab_span.1).max().unwrap_or(0))
    };
    let (lo, hi) = if vertical { (w.top, w.bottom) } else { (w.left, w.right) };
    let s0 = if a.set.plus_after { a1 + gap } else { a0 - gap - long };
    // Kept on the screen if the tabs sit right at its end.
    let s0 = s0.clamp(lo, (hi - long).max(lo));
    let s1 = s0 + long;
    Some(a.edge_box(depth, s0 - m, s1 + m))
}

/// From the mouse poll: fade in while the mouse is on the + tab's spot (or
/// its menu is open), fade out otherwise.
pub unsafe fn poll(pt: POINT) {
    let a = app();
    let r = rect();
    let on = match r {
        Some(r) => PtInRect(&r, pt) != 0 || !a.plus_menu.is_null(),
        None => false,
    };
    if let Some(r) = r {
        if !crate::same_rect(&r, &a.plus_at) && a.plus_alpha > 0.0 {
            a.plus_at = r;
            paint();
        }
        a.plus_at = r;
    }
    fade_to(if on { 1.0 } else { 0.0 });
}

unsafe fn fade_to(to: f32) {
    let a = app();
    if (a.plus_goal - to).abs() < 0.001 {
        return;
    }
    a.plus_goal = to;
    let from = a.plus_alpha;
    let ms = if to > from { 140.0 } else { 260.0 };
    if to > 0.0 {
        click_through(false);
        paint();
    }
    a.plus_fade = Some((from, to, Instant::now(), ms));
    crate::request_frame();
}

/// One fade step from the frame loop. True while still fading.
pub unsafe fn fade_step() -> bool {
    let a = app();
    let Some((from, to, start, ms)) = a.plus_fade else { return false };
    let t = (start.elapsed().as_secs_f32() * 1000.0 / ms).min(1.0);
    let e = t * t * (3.0 - 2.0 * t);
    a.plus_alpha = from + (to - from) * e;
    if t >= 1.0 {
        a.plus_alpha = to;
        a.plus_fade = None;
    }
    // The picture doesn't change while it fades: just its opacity (drawn
    // in full only to first appear).
    if IsWindowVisible(a.plus_wnd) == 0 {
        paint();
    } else {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (a.plus_alpha * 255.0).round().clamp(0.0, 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(a.plus_wnd, null_mut(), null(), null(), null_mut(), null(), 0, &blend, ULW_ALPHA);
    }
    let a = app();
    if a.plus_fade.is_none() && a.plus_alpha <= 0.001 {
        ShowWindow(a.plus_wnd, SW_HIDE);
        click_through(true);
    }
    a.plus_fade.is_some()
}

unsafe fn click_through(on: bool) {
    let w = app().plus_wnd;
    let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
    let want = if on { ex | WS_EX_TRANSPARENT } else { ex & !WS_EX_TRANSPARENT };
    if want != ex {
        SetWindowLongW(w, GWL_EXSTYLE, want as i32);
    }
}

/// A small plus-sign glyph, square, centred in its own image (so it can be
/// dropped onto any tab shape like a label).
fn plus_glyph(len: i32, bar: f32, col: u32) -> Image {
    let len = len.max(2);
    let (fw, fh) = (len as f32, len as f32);
    let mut data = vec![0u32; (len * len) as usize];
    {
        let mut c = Canvas::new(&mut data, len, len);
        c.fill_rrect(0.0, fh / 2.0 - bar / 2.0, fw, bar, bar / 2.0, col, 1.0);
        c.fill_rrect(fw / 2.0 - bar / 2.0, 0.0, bar, fh, bar / 2.0, col, 1.0);
    }
    Image { w: len, h: len, data }
}

/// Draw the + tab: the same pill as the real tabs (attached, floating, or
/// glass, at the chosen roundness and thickness), with a plus in the middle.
unsafe fn paint() {
    let a = app();
    let r = a.plus_at;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    let k = a.k;
    let edge = a.set.edge;
    let (f, _) = pill_shape();
    let len_box = if edge.is_side() { h } else { w } as f32;
    let menu = !a.plus_menu.is_null();
    // Lit up in the accent colour while its menu is open; otherwise the
    // same colour as a custom-coloured tab, or plain white.
    let fill = if menu {
        ACC
    } else if a.set.colour_by == ColourBy::Custom {
        a.set.colour_custom
    } else {
        0xFFFFFF
    };
    let col = Colors::from_fill(fill);
    let glass = a.set.glass && a.set.floating && !menu;
    let len = (f.dd.min(f.tab_len()) * 0.46).round() as i32;
    let bar = (1.8 * k).max(2.0).round();
    let ink = if menu { 0xFFFFFFu32 } else { col.text };
    let cross = plus_glyph(len, bar, ink);
    let label = if glass {
        // Coloured exactly like the tab names: drawn as name text, light or
        // dark the same way (Auto follows the tab beside it).
        let dark = match a.set.glass_text {
            1 => false,
            2 => true,
            _ => {
                let near = if a.set.plus_after { a.docks.iter().max_by_key(|d| d.tab_span.1) } else { a.docks.iter().min_by_key(|d| d.tab_span.0) };
                near.is_some_and(|d| d.dark_text)
            }
        };
        let mask = Mask { w: cross.w, h: cross.h, data: cross.data.iter().map(|p| (p >> 24) as u8).collect() };
        pill::make_glass_label(&Image::default(), &mask, 0, dark)
    } else {
        cross
    };
    let mut dib = Dib::new(w, h);
    {
        let (dw, dh) = (dib.w, dib.h);
        let mut c = Canvas::new(dib.pixels(), dw, dh);
        if glass {
            let tint = a.set.glass_tint.then_some(fill);
            pill::paint_glass(&mut c, &f, w, h, edge, len_box, tint, &label);
        } else {
            pill::paint_closed(&mut c, &f, w, h, edge, len_box, &col, &label);
        }
    }
    let alpha = (a.plus_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
    crate::render::present_layered(a.plus_wnd, &dib, r.left, r.top, w, h, 0, 0, alpha);
    if alpha > 0 {
        SetWindowPos(a.plus_wnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

pub unsafe extern "system" fn plus_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            1
        }
        WM_LBUTTONUP => {
            // (Clicking + while the menu is open closes the menu first, as it
            // loses focus: don't reopen it straight away.)
            let just_closed = CLOSED_AT.is_some_and(|t| t.elapsed().as_millis() < 300);
            if app().plus_menu.is_null() && !just_closed {
                open_menu();
            } else {
                close_menu();
            }
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

// ------------------------------------------------------------- menu ----

struct Menu {
    wins: Vec<(HWND, String, String)>, // window, app name, window title
    icons: Vec<HICON>,
    hot: Option<usize>,
    fonts: (HFONT, HFONT, HFONT),
}

static mut MENU: Option<Menu> = None;
static mut CLOSED_AT: Option<Instant> = None;

#[allow(static_mut_refs)]
unsafe fn menu() -> Option<&'static mut Menu> {
    MENU.as_mut()
}

unsafe fn row_h() -> i32 {
    app().px(46)
}
unsafe fn head_h() -> i32 {
    app().px(36)
}

unsafe fn open_menu() {
    let a = app();
    let skip: Vec<HWND> = a.docks.iter().map(|d| d.hwnd).collect();
    let found: Vec<(HWND, String, String)> = target::dockable(GetCurrentProcessId(), &skip).into_iter().take(12).collect();
    let icons: Vec<HICON> = found.iter().map(|(_, _, exe)| crate::icons::load(exe, 32).0).collect();
    let wins: Vec<(HWND, String, String)> = found.into_iter().map(|(h, title, exe)| (h, target::product_name(&exe), title)).collect();
    let font = |px: i32, weight: i32| crate::render::make_font("Inter", a.px(px), weight, CLEARTYPE_QUALITY as u32);
    MENU = Some(Menu { wins, icons, hot: None, fonts: (font(11, 600), font(13, 600), font(12, 400)) });
    let n = menu().unwrap().wins.len().max(1) as i32;
    let (w, hgt) = (a.px(280), a.px(8) + head_h() + n * row_h() + a.px(8));
    // Beside the + tab, away from the screen edge, kept on the screen.
    let p = a.plus_at;
    let gap = a.px(8);
    let wk = a.work;
    let (mut x, mut y) = match a.set.edge {
        Edge::Left => (p.right + gap, p.top),
        Edge::Right => (p.left - gap - w, p.top),
        Edge::Top => (p.left, p.bottom + gap),
        Edge::Bottom => (p.left, p.top - gap - hgt),
    };
    x = x.clamp(wk.left, (wk.right - w).max(wk.left));
    y = y.clamp(wk.top, (wk.bottom - hgt).max(wk.top));
    let cls = wide(MENU_CLASS);
    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, cls.as_ptr(), cls.as_ptr(), WS_POPUP, x, y, w, hgt, null_mut(), null_mut(), GetModuleHandleW(null()), null());
    if hwnd.is_null() {
        MENU = None;
        return;
    }
    // Rounded corners on Windows 11.
    let round: u32 = 2;
    DwmSetWindowAttribute(hwnd, 33, &round as *const u32 as *const _, 4);
    app().plus_menu = hwnd;
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    paint();
}

pub unsafe fn close_menu() {
    let a = app();
    if a.plus_menu.is_null() {
        return;
    }
    let h = std::mem::replace(&mut a.plus_menu, null_mut());
    DestroyWindow(h);
    CLOSED_AT = Some(Instant::now());
    if let Some(m) = MENU.take() {
        DeleteObject(m.fonts.0 as HGDIOBJ);
        DeleteObject(m.fonts.1 as HGDIOBJ);
        DeleteObject(m.fonts.2 as HGDIOBJ);
        for i in m.icons {
            if !i.is_null() {
                DestroyIcon(i);
            }
        }
    }
    paint();
}

unsafe fn item_at(y: i32) -> Option<usize> {
    let m = menu()?;
    let top = app().px(8) + head_h();
    if y < top {
        return None;
    }
    let n = ((y - top) / row_h()) as usize;
    (n < m.wins.len()).then_some(n)
}

unsafe fn text(dc: HDC, font: HFONT, s: &str, r: RECT, col: u32) {
    let old = SelectObject(dc, font as HGDIOBJ);
    SetTextColor(dc, (col >> 16 & 255) | (col & 0xFF00) | (col & 255) << 16);
    let w = wide(s);
    let mut r = r;
    DrawTextW(dc, w.as_ptr(), (w.len() - 1) as i32, &mut r, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
    SelectObject(dc, old);
}

unsafe fn paint_menu(h: HWND) {
    let Some(m) = menu() else { return };
    let a = app();
    let k = a.k;
    let mut rc: RECT = zeroed();
    GetClientRect(h, &mut rc);
    let (w, hh) = (rc.right, rc.bottom);
    let mut dib = Dib::new(w, hh);
    {
        let (dw, dh) = (dib.w, dib.h);
        let px = dib.pixels();
        px.fill(0xFFFFFFFF);
        let mut c = Canvas::new(px, dw, dh);
        if let Some(i) = m.hot {
            let y = (a.px(8) + head_h() + i as i32 * row_h()) as f32;
            c.fill_rrect(8.0 * k, y, w as f32 - 16.0 * k, row_h() as f32, 8.0 * k, ACC_SOFT, 1.0);
        }
    }
    let dc = dib.dc;
    SetBkMode(dc, TRANSPARENT as i32);
    text(dc, m.fonts.0, "DOCK AN OPEN APP", RECT { left: a.px(18), top: a.px(8), right: w - a.px(12), bottom: a.px(8) + head_h() }, SUB);
    if m.wins.is_empty() {
        let top = a.px(8) + head_h();
        text(dc, m.fonts.2, "No open windows to dock", RECT { left: a.px(18), top, right: w - a.px(12), bottom: top + row_h() }, SUB);
    }
    for (i, (hw, name, title)) in m.wins.iter().enumerate() {
        let top = a.px(8) + head_h() + i as i32 * row_h();
        let isz = a.px(22);
        let _ = hw;
        let icon = m.icons.get(i).copied().unwrap_or(null_mut());
        if !icon.is_null() {
            DrawIconEx(dc, a.px(18), top + (row_h() - isz) / 2, icon, isz, isz, 0, null_mut(), DI_NORMAL);
        }
        let tx = a.px(18) + isz + a.px(10);
        let mid = top + row_h() / 2;
        text(dc, m.fonts.1, name, RECT { left: tx, top: mid - a.px(18), right: w - a.px(14), bottom: mid + a.px(1) }, INK);
        text(dc, m.fonts.2, title, RECT { left: tx, top: mid, right: w - a.px(14), bottom: mid + a.px(17) }, SUB);
    }
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(h, &mut ps);
    BitBlt(wdc, 0, 0, w, hh, dc, 0, 0, SRCCOPY);
    EndPaint(h, &ps);
}

pub unsafe extern "system" fn menu_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
    match msg {
        WM_PAINT => {
            paint_menu(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            if let Some(m) = menu() {
                let hot = item_at(y);
                if hot != m.hot {
                    m.hot = hot;
                    InvalidateRect(h, null(), 0);
                }
            }
            0
        }
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            1
        }
        WM_LBUTTONUP => {
            let pick = item_at(y).and_then(|i| menu().map(|m| m.wins[i].0));
            close_menu();
            if let Some(w) = pick {
                crate::dock_window(w);
            }
            0
        }
        WM_KEYDOWN if wp as u32 == VK_ESCAPE as u32 => {
            close_menu();
            0
        }
        WM_ACTIVATE if (wp & 0xFFFF) as u32 == WA_INACTIVE => {
            // Clicked somewhere else.
            if !app().plus_menu.is_null() {
                PostMessageW(h, WM_CLOSE, 0, 0);
            }
            0
        }
        WM_CLOSE => {
            close_menu();
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}
