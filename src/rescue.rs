//! Windows stuck off screen: the ledger of parked windows, and bringing
//! back any that no tab holds.

use super::*;

// ------------------------------------------------- windows off screen ----

/// Every window AppTabs has sent to wait off screen, and where it came
/// from. Kept in `parked.txt` too, so after a crash or a forced quit the
/// next start can bring back any that nothing holds any more.
pub(crate) fn ledger_path() -> std::path::PathBuf {
    settings::dir().join("parked.txt")
}

pub(crate) fn ledger_save() {
    let a = app();
    let mut t = String::from("# AppTabs: windows waiting off screen. window|program|home x,y,w,h\n");
    for (h, exe, r) in &a.ledger {
        t.push_str(&format!("{}|{}|{},{},{},{}\n", h, exe, r.0, r.1, r.2, r.3));
    }
    let _ = std::fs::write(ledger_path(), t);
}

pub(crate) fn ledger_load() -> Vec<(isize, String, (i32, i32, i32, i32))> {
    read_file(&ledger_path())
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('|').collect();
            if f.len() != 3 {
                return None;
            }
            let n: Vec<i32> = f[2].split(',').filter_map(|v| v.trim().parse().ok()).collect();
            (n.len() == 4).then(|| Some((f[0].trim().parse().ok()?, f[1].to_string(), (n[0], n[1], n[2], n[3]))))?
        })
        .collect()
}

pub(crate) fn ledger_add(h: HWND, exe: &str, home: (i32, i32, i32, i32)) {
    let a = app();
    if !a.ledger.iter().any(|(x, _, _)| *x == h as isize) {
        a.ledger.push((h as isize, exe.to_string(), home));
        ledger_save();
    }
}

pub(crate) fn ledger_remove(h: HWND) {
    let a = app();
    let n = a.ledger.len();
    a.ledger.retain(|(x, _, _)| *x != h as isize);
    if a.ledger.len() != n {
        ledger_save();
    }
}

/// Put a window back on screen: at `home` if that's still on a display,
/// else centred on the tabs' display.
pub(crate) unsafe fn bring_back(h: HWND, home: Option<(i32, i32, i32, i32)>) {
    // Back to the app's own corner style.
    if IsWindow(h) != 0 {
        target::round_corners(h, false);
        restore_tool_window(h);
        target::taskbar_button(h, true);
    }
    ledger_remove(h);
    if IsWindow(h) == 0 {
        return;
    }
    let now = target::window_rect(h);
    let (x, y, w, hh) = home.unwrap_or((now.left, now.top, now.right - now.left, now.bottom - now.top));
    let r = RECT { left: x, top: y, right: x + w.max(200), bottom: y + hh.max(150) };
    let on_screen = home.is_some()
        && monitors().iter().any(|(m, _, _, _)| {
            let mut out: RECT = zeroed();
            IntersectRect(&mut out, m, &r) != 0 && (out.right - out.left) > 100 && (out.bottom - out.top) > 60
        });
    let r = if on_screen && w > 0 {
        r
    } else {
        let wk = app().work;
        let (w2, h2) = (w.max(600).min(wk.right - wk.left), hh.max(400).min(wk.bottom - wk.top));
        let (cx, cy) = ((wk.left + wk.right) / 2, (wk.top + wk.bottom) / 2);
        RECT { left: cx - w2 / 2, top: cy - h2 / 2, right: cx + w2 / 2, bottom: cy + h2 / 2 }
    };
    let (w2, h2) = rect_wh(&r);
    crash::crumb(format!("bring back window {:?}", h));
    target::place(h, HWND_NOTOPMOST, r.left, r.top, w2, h2, 0);
}

/// Is any of this window on one of these displays?
unsafe fn on_displays(h: HWND, mons: &[(RECT, RECT, bool, HMONITOR)]) -> bool {
    let v = target::visible_rect(h);
    mons.iter().any(|(m, _, _, _)| {
        let mut out: RECT = zeroed();
        IntersectRect(&mut out, m, &v) != 0 && (out.right - out.left) >= 40 && (out.bottom - out.top) >= 40
    })
}

/// Bring back windows stuck off screen that no tab holds: ones AppTabs
/// parked, and ones from docked apps' programs. With `any_program`, every
/// app window that's off all displays (the tray's "Bring back off-screen
/// windows").
pub(crate) unsafe fn rescue(any_program: bool) -> usize {
    let held: Vec<HWND> = app().docks.iter().filter(|d| d.alive()).map(|d| d.hwnd).collect();
    let mut n = 0;
    for (hv, exe, home) in app().ledger.clone() {
        let h = hv as HWND;
        // (Gone, or after a restart of Windows the same number now belongs
        // to some other program's window.)
        if IsWindow(h) == 0 || !target::same_path(&target::exe_of(h), &exe) {
            ledger_remove(h);
        } else if !held.contains(&h) {
            bring_back(h, Some(home));
            n += 1;
        }
    }
    let progs: Vec<String> = app().docks.iter().map(|d| d.e.exe.clone()).collect();
    let mons = monitors();
    let mut w = GetTopWindow(null_mut());
    while !w.is_null() {
        let next = GetWindow(w, GW_HWNDNEXT);
        if !held.contains(&w) && !is_ours(w) && IsIconic(w) == 0 && target::is_app_window(w) && !on_displays(w, &mons) {
            let ours = any_program || {
                let exe = target::exe_of(w);
                progs.iter().any(|p| target::same_path(p, &exe))
            };
            if ours {
                bring_back(w, None);
                n += 1;
            }
        }
        w = next;
    }
    n
}
