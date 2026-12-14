//! Working with other programs' windows: finding the one to dock, measuring
//! it, sampling its colour, and moving it without ever blocking on a hung app.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::render::Dib;
use crate::util::{from_wide, wide};

pub unsafe fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32);
    from_wide(&buf)
}

pub unsafe fn title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    from_wide(&buf)
}

pub unsafe fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    pid
}

/// Full path of the program that owns `pid`.
pub unsafe fn exe_of_pid(pid: u32) -> String {
    let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if p.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut n) != 0;
    CloseHandle(p);
    if ok {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    }
}

pub unsafe fn exe_of(h: HWND) -> String {
    exe_of_pid(pid_of(h))
}

pub fn same_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || program_key(a) == program_key(b)
}

/// A folder named for a version: "app-1.0.9218", "1.2.3", "v2.4.0_x64".
fn is_version_dir(seg: &str) -> bool {
    let s = seg.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '-' || c == '_');
    let core: String = s.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    core.contains('.') && core.chars().next().is_some_and(|c| c.is_ascii_digit()) && core.len() >= 3
}

/// A program's path with its version folders taken out, so an app that
/// updates itself into a new folder (Discord, Slack, many Electron apps:
/// ...\\Discord\\app-1.0.9218\\Discord.exe) is still the same app.
pub fn program_key(path: &str) -> String {
    path.to_ascii_lowercase()
        .split(['\\', '/'])
        .filter(|s| !s.is_empty() && !is_version_dir(s))
        .collect::<Vec<_>>()
        .join("\\")
}

/// The path to start an app by. If the saved one is gone (the app updated
/// itself into a new version folder), the newest version beside it.
pub fn current_exe(exe: &str) -> String {
    let p = std::path::Path::new(exe);
    if p.exists() {
        return exe.to_string();
    }
    let (Some(file), Some(ver)) = (p.file_name(), p.parent()) else { return exe.to_string() };
    let Some(root) = ver.parent() else { return exe.to_string() };
    if !ver.file_name().is_some_and(|n| is_version_dir(&n.to_string_lossy())) {
        return exe.to_string();
    }
    let mut best: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            if !is_version_dir(&e.file_name().to_string_lossy()) {
                continue;
            }
            let cand = e.path().join(file);
            if let Ok(m) = std::fs::metadata(&cand) {
                let t = m.modified().unwrap_or(std::time::UNIX_EPOCH);
                if best.as_ref().map_or(true, |b| t > b.0) {
                    best = Some((t, cand));
                }
            }
        }
    }
    best.map(|b| b.1.to_string_lossy().to_string()).unwrap_or_else(|| exe.to_string())
}

/// A friendly name for a program: its description ("Discord"), else the file name.
pub fn product_name(exe: &str) -> String {
    let stem = std::path::Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "App".into());
    unsafe {
        let w = wide(exe);
        let size = GetFileVersionInfoSizeW(w.as_ptr(), null_mut());
        if size == 0 {
            return stem;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, size, data.as_mut_ptr() as *mut _) == 0 {
            return stem;
        }
        let mut p: *mut core::ffi::c_void = null_mut();
        let mut len = 0u32;
        let tq = wide("\\VarFileInfo\\Translation");
        let mut langs: Vec<(u16, u16)> = Vec::new();
        if VerQueryValueW(data.as_ptr() as *const _, tq.as_ptr(), &mut p, &mut len) != 0 && len >= 4 {
            let pairs = std::slice::from_raw_parts(p as *const u16, (len / 2) as usize);
            for c in pairs.chunks(2) {
                if c.len() == 2 {
                    langs.push((c[0], c[1]));
                }
            }
        }
        langs.push((0x0409, 0x04B0));
        for key in ["FileDescription", "ProductName"] {
            for (lang, cp) in &langs {
                let q = wide(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\{key}"));
                if VerQueryValueW(data.as_ptr() as *const _, q.as_ptr(), &mut p, &mut len) != 0 && len > 1 {
                    let s = from_wide(std::slice::from_raw_parts(p as *const u16, len as usize));
                    let s = s.trim().to_string();
                    if !s.is_empty() && s.len() <= 40 {
                        return s;
                    }
                }
            }
        }
        stem
    }
}

pub unsafe fn cloaked(h: HWND) -> bool {
    let mut c: u32 = 0;
    DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut c as *mut u32 as *mut _, 4) >= 0 && c != 0
}

/// The window's visible frame (without the invisible resize borders).
pub unsafe fn visible_rect(h: HWND) -> RECT {
    let mut r: RECT = zeroed();
    if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut RECT as *mut _, size_of::<RECT>() as u32) < 0
        || r.right <= r.left
    {
        GetWindowRect(h, &mut r);
    }
    r
}

pub unsafe fn window_rect(h: HWND) -> RECT {
    let mut r: RECT = zeroed();
    GetWindowRect(h, &mut r);
    r
}

/// How far the visible frame sits inside the window rect, per side.
pub unsafe fn frame_insets(h: HWND) -> (i32, i32, i32, i32) {
    let (w, v) = (window_rect(h), visible_rect(h));
    (v.left - w.left, v.top - w.top, w.right - v.right, w.bottom - v.bottom)
}

/// A top-level app window a person would Alt+Tab to.
pub unsafe fn is_app_window(h: HWND) -> bool {
    if IsWindowVisible(h) == 0 || cloaked(h) {
        return false;
    }
    if !GetWindow(h, GW_OWNER).is_null() {
        return false;
    }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW != 0 && ex & WS_EX_APPWINDOW == 0 {
        return false;
    }
    if title(h).trim().is_empty() {
        return false;
    }
    !matches!(class_name(h).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

unsafe fn top_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        (*(lp as *mut Vec<HWND>)).push(h);
        1
    }
    let mut v: Vec<HWND> = Vec::new();
    EnumWindows(Some(cb), &mut v as *mut Vec<HWND> as LPARAM);
    v
}

/// Windows that can be docked, front to back: (window, title, program).
pub unsafe fn dockable(skip_pid: u32, skip: &[HWND]) -> Vec<(HWND, String, String)> {
    top_windows()
        .into_iter()
        .filter(|&h| is_app_window(h) && pid_of(h) != skip_pid && !skip.contains(&h))
        .map(|h| (h, title(h), exe_of(h)))
        .filter(|(_, _, exe)| !exe.is_empty() && !exe.to_ascii_lowercase().ends_with("\\explorer.exe"))
        .collect()
}

/// Find a docked app's window again: same program, same window class. A
/// visible window wins; otherwise one hidden in the tray (Discord does that
/// when you close it).
pub unsafe fn find(exe: &str, class: &str) -> Option<HWND> {
    let mut best: Option<(i64, HWND)> = None;
    for h in top_windows() {
        if !class.is_empty() && class_name(h) != class {
            continue;
        }
        if !GetWindow(h, GW_OWNER).is_null() || !same_path(&exe_of(h), exe) {
            continue;
        }
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW != 0 && ex & WS_EX_APPWINDOW == 0 {
            continue;
        }
        // (A minimized window reports a tiny rect: use its normal size.)
        let r = if IsIconic(h) != 0 {
            let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
            wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(h, &mut wp) != 0 { wp.rcNormalPosition } else { window_rect(h) }
        } else {
            window_rect(h)
        };
        let area = ((r.right - r.left).max(0) as i64) * ((r.bottom - r.top).max(0) as i64);
        if area < 100 * 100 {
            continue;
        }
        let mut score = area.min(4_000_000);
        if IsWindowVisible(h) != 0 && !cloaked(h) {
            score += 100_000_000;
        }
        if !title(h).trim().is_empty() {
            score += 10_000_000;
        }
        if style & WS_THICKFRAME != 0 {
            score += 5_000_000;
        }
        if best.map_or(true, |(s, _)| score > s) {
            best = Some((score, h));
        }
    }
    best.map(|(_, h)| h)
}

/// Move/size another program's window. Never waits on an app that's hung.
pub unsafe fn place(h: HWND, after: HWND, x: i32, y: i32, w: i32, hgt: i32, mut flags: u32) {
    // Asked, not waited for: the app moves its window as soon as it can,
    // and a busy app (Discord can be, for seconds) never holds AppTabs up.
    flags |= SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    SetWindowPos(h, after, x, y, w, hgt, flags);
}

/// Bring a window to the front even when Windows' focus rules would refuse.
pub unsafe fn force_foreground(h: HWND) {
    if h.is_null() || IsWindow(h) == 0 {
        return;
    }
    if SetForegroundWindow(h) != 0 {
        return;
    }
    let fg = GetForegroundWindow();
    let fg_thread = GetWindowThreadProcessId(fg, null_mut());
    let me = GetCurrentThreadId();
    if fg_thread != 0 && fg_thread != me {
        AttachThreadInput(me, fg_thread, 1);
        BringWindowToTop(h);
        SetForegroundWindow(h);
        AttachThreadInput(me, fg_thread, 0);
    }
}

pub unsafe fn launch(exe: &str) {
    let exe = &current_exe(exe);
    let (verb, file) = (wide("open"), wide(exe));
    let dir = std::path::Path::new(exe).parent().map(|d| wide(&d.to_string_lossy()));
    ShellExecuteW(
        null_mut(),
        verb.as_ptr(),
        file.as_ptr(),
        null(),
        dir.as_ref().map_or(null(), |d| d.as_ptr()),
        SW_SHOWNORMAL,
    );
}

/// The middle colour of a set (by brightness), ignoring the odd outlier such
/// as a button or an avatar on the window's edge.
pub fn median_color(mut v: Vec<u32>) -> Option<u32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| crate::pill::luma(*a).partial_cmp(&crate::pill::luma(*b)).unwrap());
    Some(v[v.len() / 2])
}

/// Points 2 px inside the edges of a w×h frame: 12 along each side.
pub fn ring_points(w: i32, h: i32) -> Vec<(i32, i32)> {
    let mut pts = Vec::new();
    let i = 2.min(w / 2).min(h / 2);
    for n in 0..12 {
        let fx = w * (2 + n) / 15;
        let fy = h * (2 + n) / 15;
        pts.push((fx, i));
        pts.push((fx, h - 1 - i));
        pts.push((i, fy));
        pts.push((w - 1 - i, fy));
    }
    pts
}

/// The window's colour, from what it draws (works while it's off screen or
/// covered). None if the app wouldn't draw itself (all black).
pub unsafe fn sample_by_print(h: HWND) -> Option<u32> {
    if IsHungAppWindow(h) != 0 {
        return None;
    }
    let wr = window_rect(h);
    let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
    if ww < 20 || wh < 20 {
        return None;
    }
    let (il, it, ir, ib) = frame_insets(h);
    let dib = Dib::new(ww, wh);
    const PW_RENDERFULLCONTENT: u32 = 2;
    if PrintWindow(h, dib.dc, PW_RENDERFULLCONTENT) == 0 {
        return None;
    }
    GdiFlush();
    let (vw, vh) = (ww - il - ir, wh - it - ib);
    let px = dib.pixels_ref();
    let cols: Vec<u32> = ring_points(vw, vh)
        .into_iter()
        .filter_map(|(x, y)| px.get(((y + it) * ww + x + il) as usize).map(|p| p & 0xFFFFFF))
        .collect();
    if cols.iter().all(|&c| c == 0) {
        return None;
    }
    median_color(cols)
}


/// The shell's ITaskbarList (made once, on the worker thread, which uses it).
static TASKBAR: std::sync::atomic::AtomicPtr<core::ffi::c_void> = std::sync::atomic::AtomicPtr::new(null_mut());

/// ITaskbarList's methods, in order (IUnknown's three, then its own).
#[repr(C)]
struct TaskbarVtbl {
    _query: usize,
    _add_ref: usize,
    _release: usize,
    hr_init: unsafe extern "system" fn(*mut core::ffi::c_void) -> i32,
    add_tab: unsafe extern "system" fn(*mut core::ffi::c_void, HWND) -> i32,
    delete_tab: unsafe extern "system" fn(*mut core::ffi::c_void, HWND) -> i32,
}

unsafe fn taskbar() -> *mut core::ffi::c_void {
    use std::sync::atomic::Ordering;
    use windows_sys::core::GUID;
    use windows_sys::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    let cur = TASKBAR.load(Ordering::Relaxed);
    if !cur.is_null() {
        return cur;
    }
    // CLSID_TaskbarList and IID_ITaskbarList.
    let clsid = GUID { data1: 0x56FDF344, data2: 0xFD6D, data3: 0x11D0, data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90] };
    let iid = GUID { data1: 0x56FDF342, data2: 0xFD6D, data3: 0x11D0, data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90] };
    let mut p: *mut core::ffi::c_void = null_mut();
    if CoCreateInstance(&clsid, null_mut(), CLSCTX_INPROC_SERVER, &iid, &mut p) < 0 || p.is_null() {
        return null_mut();
    }
    let vt = *(p as *const *const TaskbarVtbl);
    ((*vt).hr_init)(p);
    TASKBAR.store(p, Ordering::Relaxed);
    p
}

/// Show or hide another app's window button on the taskbar (Alt+Tab is
/// unaffected). Windows may add it back later; callers repeat as needed.
/// Done on the worker: Explorer can be slow to answer.
pub unsafe fn taskbar_button(h: HWND, show: bool) {
    let hv = h as isize;
    crate::worker::run(hv, move || unsafe {
        let h = hv as HWND;
        let p = taskbar();
        if p.is_null() || IsWindow(h) == 0 {
            return;
        }
        let vt = *(p as *const *const TaskbarVtbl);
        if show {
            // (Never give a window hidden in the tray a button of its own.)
            if IsWindowVisible(h) != 0 {
                ((*vt).add_tab)(p, h);
            }
        } else {
            ((*vt).delete_tab)(p, h);
        }
    });
}

/// Mark another app's window as a "tool window" (left out of Alt+Tab and
/// the taskbar), or put its own style back. Windows only notices while the
/// window is hidden, so it's hidden for an instant (it waits off screen, so
/// nothing shows). Returns the style before, to restore later.
/// The change is made on the worker: it waits on the app to answer.
pub unsafe fn set_tool_window(h: HWND, style: Option<u32>) -> u32 {
    // (Reading a style never waits on the app.)
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    let hv = h as isize;
    crate::worker::run(hv, move || unsafe {
        let h = hv as HWND;
        if IsWindow(h) == 0 {
            return;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let want = match style {
            Some(orig) => (ex & !(WS_EX_TOOLWINDOW | WS_EX_APPWINDOW)) | (orig & (WS_EX_TOOLWINDOW | WS_EX_APPWINDOW)),
            None => (ex | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW,
        };
        if want == ex {
            return;
        }
        let shown = IsWindowVisible(h) != 0;
        if shown {
            ShowWindow(h, SW_HIDE);
        }
        SetWindowLongW(h, GWL_EXSTYLE, want as i32);
        SetWindowPos(h, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        if shown {
            ShowWindow(h, SW_SHOWNA);
        }
    });
    ex
}

/// Is this window marked as a tool window?
pub unsafe fn is_tool_window(h: HWND) -> bool {
    GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
}

/// Ask Windows 11 to round (or stop rounding) another app's window corners,
/// so square corners don't poke past the tab's rounded border. Harmless on
/// Windows 10, where it does nothing.
pub unsafe fn round_corners(h: HWND, on: bool) {
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    // 0 = Windows decides (the app's normal look), 2 = round.
    let pref: u32 = if on { 2 } else { 0 };
    windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const u32 as *const _, 4);
}

/// The window's colour as it is on screen right now (use only while it's
/// fully visible, e.g. sitting in its open folder on top of everything).
pub unsafe fn sample_on_screen(r: RECT) -> Option<u32> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w < 20 || h < 20 {
        return None;
    }
    let dc = GetDC(null_mut());
    let cols: Vec<u32> = ring_points(w, h)
        .into_iter()
        .map(|(x, y)| GetPixel(dc, r.left + x, r.top + y))
        .filter(|&c| c != CLR_INVALID)
        .map(|c| (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16) & 0xFF) // COLORREF is BGR
        .collect();
    ReleaseDC(null_mut(), dc);
    median_color(cols)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_ignores_outliers() {
        let mut v = vec![0x1E1F22; 40];
        v.extend([0xFFFFFF, 0x5865F2, 0xFFFFFF]);
        assert_eq!(median_color(v), Some(0x1E1F22));
        assert_eq!(median_color(vec![]), None);
    }

    #[test]
    fn ring_stays_inside() {
        for (x, y) in ring_points(300, 200) {
            assert!((0..300).contains(&x) && (0..200).contains(&y));
        }
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;
    #[test]
    fn updated_apps_still_match() {
        let a = r"C:\Users\Someone\AppData\Local\Discord\app-1.0.9218\Discord.exe";
        let b = r"C:\Users\Someone\AppData\Local\Discord\app-1.0.9221\Discord.exe";
        assert!(same_path(a, b));
        assert!(same_path(r"C:\X\1.2.3\a.exe", r"c:\x\1.3.0\A.EXE"));
        assert!(!same_path(a, r"C:\Users\Someone\AppData\Local\Slack\app-4.1.0\slack.exe"));
        assert!(!same_path(r"C:\Apps\Game2\run.exe", r"C:\Apps\Game3\run.exe"));
        assert!(!same_path(r"C:\A\b.exe", r"C:\A\c.exe"));
    }
}
