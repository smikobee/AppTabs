//! Glass tabs: a plain window just under the tabs, cut to their shapes, that
//! Windows itself blurs (the frosted effect of its own menus). The tabs drawn
//! on top are see-through, so what's behind them shows, blurred. Windows does
//! the blurring, so it costs AppTabs nothing per frame, and screenshots and
//! recordings still show the tabs.

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static WND: AtomicIsize = AtomicIsize::new(0);
/// What the window was last cut to (so an unchanged frame does nothing).
static LAST: AtomicU64 = AtomicU64::new(0);

const CLASS: &str = "AppTabsGlass";

unsafe extern "system" fn proc_(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = std::mem::zeroed();
            BeginPaint(h, &mut ps);
            EndPaint(h, &ps);
            0
        }
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        _ => DefWindowProcW(h, m, w, l),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[repr(C)]
struct Accent {
    state: u32,
    flags: u32,
    color: u32,
    anim: u32,
}

#[repr(C)]
struct CompAttr {
    attr: u32,
    data: *mut core::ffi::c_void,
    size: usize,
}

/// Ask Windows to blur whatever is behind `h`. (An older Windows call, but
/// still the one way to blur behind a plain window. Missing: no blur, the
/// tabs are just see-through.)
unsafe fn blur_behind(h: HWND) {
    let user = GetModuleHandleW(wide("user32.dll").as_ptr());
    let Some(f) = GetProcAddress(user, c"SetWindowCompositionAttribute".as_ptr() as *const u8) else {
        return;
    };
    let f: unsafe extern "system" fn(HWND, *mut CompAttr) -> BOOL = std::mem::transmute(f);
    let mut a = Accent { state: 3, flags: 0, color: 0, anim: 0 }; // 3: blur behind
    let mut d = CompAttr { attr: 19, data: &mut a as *mut _ as *mut _, size: std::mem::size_of::<Accent>() };
    f(h, &mut d);
    // Square corners: the cut-out shapes are the corners.
    let pref: u32 = 1;
    DwmSetWindowAttribute(h, 33, &pref as *const _ as *const _, 4);
}

unsafe fn wnd() -> HWND {
    let h = WND.load(Ordering::Relaxed) as HWND;
    if !h.is_null() {
        return h;
    }
    let hinst = GetModuleHandleW(null());
    let cls = wide(CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(proc_),
        hInstance: hinst,
        lpszClassName: cls.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassExW(&wc);
    let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT;
    let h = CreateWindowExW(ex, cls.as_ptr(), cls.as_ptr(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), hinst, null());
    if !h.is_null() {
        blur_behind(h);
        WND.store(h as isize, Ordering::Relaxed);
    }
    h
}

/// Hide the glass (setting off, tabs hidden or fading, a tab being dragged).
pub unsafe fn hide() {
    let h = WND.load(Ordering::Relaxed) as HWND;
    if !h.is_null() && IsWindowVisible(h) != 0 {
        ShowWindow(h, SW_HIDE);
    }
    LAST.store(0, Ordering::Relaxed);
}

/// Put the glass under the tabs: `area` is the tabs' window on screen,
/// `shapes` each tab's rectangle inside it with its corner radius.
pub unsafe fn show(area: RECT, shapes: &[(RECT, i32)], above: HWND) {
    let h = wnd();
    if h.is_null() || shapes.is_empty() {
        return hide();
    }
    let mut key: u64 = 1469598103934665603;
    for v in [area.left, area.top, area.right, area.bottom].into_iter().chain(shapes.iter().flat_map(|(r, k)| [r.left, r.top, r.right, r.bottom, *k])) {
        key = (key ^ v as u32 as u64).wrapping_mul(1099511628211);
    }
    if LAST.swap(key, Ordering::Relaxed) != key {
        let rgn = CreateRectRgn(0, 0, 0, 0);
        for (r, k) in shapes {
            let one = CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, k * 2, k * 2);
            CombineRgn(rgn, rgn, one, RGN_OR);
            DeleteObject(one);
        }
        // (Windows owns the region from here.)
        SetWindowRgn(h, rgn, 1);
        SetWindowPos(h, HWND_TOPMOST, area.left, area.top, area.right - area.left, area.bottom - area.top, SWP_NOACTIVATE);
    }
    // Just under the tabs.
    SetWindowPos(h, above, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
}
