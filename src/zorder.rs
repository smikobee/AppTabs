//! Keeping an open app in front: above its panel, and above other windows
//! for apps that refuse "always on top" (Spotifast). Plus a z-order log.

use super::*;

/// Is `h` above `below` in the window order?
pub(crate) unsafe fn is_above(h: HWND, below: HWND) -> bool {
    let mut w = GetWindow(below, GW_HWNDPREV);
    for _ in 0..1024 {
        if w.is_null() {
            return false;
        }
        if w == h {
            return true;
        }
        w = GetWindow(w, GW_HWNDPREV);
    }
    false
}

/// The open app must sit on top of its panel. If it has slipped under it
/// (some apps turn off "always on top" for themselves when they're
/// activated), you'd see it through the panel's live picture but every
/// click would land on the panel. Put it back on top; if the app won't stay
/// Diagnostics: the window order above an open app, appended to
/// `%APPDATA%\AppTabs\zorder.log` (kept small).
/// Turn on to write `zorder2.log` (window order around an open app).
pub(crate) const ZLOG: bool = false;

#[allow(dead_code)]
pub(crate) unsafe fn zlog(tag: &str, i: usize) {
    if !ZLOG {
        return;
    }
    use std::io::Write;
    let a = app();
    let Some(d) = a.docks.get(i) else { return };
    let (h, panel) = (d.hwnd, a.panel);
    let info = |w: HWND| {
        let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
        let r = target::window_rect(w);
        let exe = target::exe_of(w);
        let exe = std::path::Path::new(&exe).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let t: String = target::title(w).chars().take(40).collect();
        format!(
            "{:>10?} {:<26} {:<20} top={} vis={} cloak={} ex={:08X} rect=({},{},{},{}) \"{}\"",
            w,
            target::class_name(w),
            exe,
            (ex & WS_EX_TOPMOST != 0) as u8,
            IsWindowVisible(w),
            target::cloaked(w) as u8,
            ex,
            r.left,
            r.top,
            r.right,
            r.bottom,
            t
        )
    };
    let mut out = format!("\n== {} {} ({:?}) mode={:?}\napp:   {}\npanel: {}\nabove the app, nearest first:\n", chrono_now(), tag, d.e.name, a.mode, info(h), info(panel));
    let mut w = GetWindow(h, GW_HWNDPREV);
    let mut n = 0;
    while !w.is_null() && n < 40 {
        if IsWindowVisible(w) != 0 {
            out.push_str(&format!("  {}{}\n", if w == panel { "[panel] " } else { "" }, info(w)));
            n += 1;
        }
        w = GetWindow(w, GW_HWNDPREV);
    }
    let path = settings::dir().join("zorder2.log");
    if std::fs::metadata(&path).map(|m| m.len() > 300_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(out.as_bytes());
    }
}

#[allow(dead_code)]
pub(crate) fn chrono_now() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("t={t}")
}

/// topmost, tuck the panel right under it instead.
pub(crate) unsafe fn keep_app_on_top(i: usize) {
    let a = app();
    if a.open != Some(i) || a.mode == Mode::Hidden || a.motion.running || a.placed.is_none() {
        return;
    }
    let (h, panel, pid) = (a.docks[i].hwnd, a.panel, a.docks[i].pid);
    if h.is_null() || IsWindow(h) == 0 {
        return;
    }
    let topmost = |w: HWND| GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
    if topmost(h) && is_above(h, panel) {
        return;
    }
    // Ask once per opening for it to stay on top (most apps do).
    if !a.tried_top {
        a.tried_top = true;
        target::place(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        if topmost(h) && is_above(h, panel) {
            return;
        }
        crash::crumb(format!("{} won't stay on top", app().docks[i].e.name));
    }
    // It won't (Spotifast turns it straight off). Is a real window over it?
    let app_r = target::visible_rect(h);
    let covered = {
        let mut x = GetWindow(h, GW_HWNDPREV);
        let mut hit = false;
        while !x.is_null() {
            // (Topmost windows are skipped, not a stop: invisible helper
            // windows can carry the flag while sitting among ordinary ones.)
            let ex = GetWindowLongW(x, GWL_EXSTYLE) as u32;
            let skip = x == panel
                || topmost(x)
                || is_ours(x)
                || IsWindowVisible(x) == 0
                || IsIconic(x) != 0
                || target::cloaked(x)
                || ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT) != 0;
            if !skip {
                let mut out: RECT = zeroed();
                let r = target::visible_rect(x);
                if IntersectRect(&mut out, &r, &app_r) != 0 {
                    hit = true;
                    break;
                }
            }
            x = GetWindow(x, GW_HWNDPREV);
        }
        hit
    };
    let focused = target::pid_of(GetForegroundWindow()) == pid;
    let decision = if focused || !covered { 1 } else { 2 };
    if app().last_decision != decision {
        app().last_decision = decision;
        zlog(&format!("decision {} (focused={focused} covered={covered})", if decision == 1 { "real window" } else { "live picture on top" }), i);
    }
    if focused || !covered {
        // Nothing over it (or it has focus, so it's in front): the real
        // window, with its panel right under it.
        if focused && covered {
            target::place(h, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }
        if !is_above(h, panel) || topmost(panel) {
            SetWindowPos(panel, h, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        // The other tabs step back too, or they'd sit over the app (they
        // go back on top when it closes).
        let edge = app().edge_wnd;
        if !is_above(panel, edge) || topmost(edge) {
            SetWindowPos(edge, panel, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    } else if !topmost(panel) {
        // Another app has focus and covers it, and Windows won't let us
        // raise it without taking focus. Show its live picture on top
        // instead; a click there brings the real app forward.
        SetWindowPos(panel, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}
