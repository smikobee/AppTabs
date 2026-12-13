//! Fading the tabs: when idle, or when windows cover them (and the mouse
//! polling that drives it, quick near the tabs and slow away from them).

use super::*;

/// "Fade when idle" and "Fade when windows cover them": the tabs stay on top, but fade away (fully,
/// or to a faint see-through) while another window covers them and the
/// mouse isn't near. They fade back in as the mouse comes close, or when
/// the windows over them move away. This sets where the fade is heading.
/// Diagnostics: why the tabs are (or aren't) faded, every 2 s, to
/// `%APPDATA%\AppTabs\fade.log`. Turn off once fading behaves.
pub(crate) const FLOG: bool = false;

pub(crate) unsafe fn fade_log() {
    use std::io::Write;
    if !FLOG {
        return;
    }
    let a = app();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let badges: Vec<String> = a
        .docks
        .iter()
        .filter(|d| crate::notify::has_badge(d))
        .map(|d| format!("{}(flash={} count={})", d.e.name, d.flash, d.count))
        .collect();
    let line = format!(
        "t={t} raised={} in_menu={} drag={} open={:?} mode={:?} covered={} idle_for={:.1}s alpha={:.2} goal={:.2} fading={} waking={} tab_dim={:.2} edge_shown={} poll_ms={} badges={:?}\n",
        a.raised,
        a.in_menu,
        a.drag.is_some(),
        a.open.map(|i| a.docks[i].e.name.clone()),
        a.mode,
        a.covered,
        a.last_used.elapsed().as_secs_f32(),
        a.edge_alpha,
        a.fade_goal,
        a.fade.is_some(),
        a.waking,
        a.tab_dim,
        a.edge_shown,
        a.poll_ms,
        badges
    );
    let path = settings::dir().join("fade.log");
    if std::fs::metadata(&path).map(|m| m.len() > 200_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

pub(crate) unsafe fn edge_layer() {
    let a = app();
    // With "only the tab under the mouse", the mouse near the tabs doesn't
    // bring them all back: just the one it's on (see `spot` below).
    let spot_on = a.set.spotlight;
    let open_busy = a.open.is_some() && a.mode != Mode::Hidden;
    let busy = (a.raised && !spot_on) || a.in_menu || a.drag.is_some() || (open_busy && !spot_on);
    if busy {
        a.last_used = Instant::now();
    }
    let covered = a.set.tabs_behind && a.covered;
    let idle = a.set.idle_fade && a.last_used.elapsed().as_secs_f32() >= a.set.idle_secs as f32;
    // Over a maximized app the tabs go all the way out (the mouse brings
    // them back, like any fade).
    if !busy && maximized_app_active() {
        a.waking = false;
        fade_to(0.0, 260.0);
        return;
    }
    // An app open: its tab stays lit, the rest faded (as if idle).
    let faded_by_open = spot_on && open_busy && !busy && (a.set.idle_fade || a.set.tabs_behind);
    let to = if busy || !(covered || idle || faded_by_open) {
        1.0
    } else if a.set.tuck_faint {
        a.set.faint_opacity as f32 / 100.0
    } else {
        0.0
    };
    // Fading for being idle is slow and calm; for a window coming over
    // them, a little quicker.
    // A notification wakes just its tab: the window goes fully visible and
    // the other tabs are drawn at the faded strength instead.
    let spot = if spot_on && (a.raised || open_busy) && to < 1.0 {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        crate::edge_hit(pt.x, pt.y)
    } else {
        None
    };
    let spot_moved = spot != a.spot || faded_by_open != a.spot_open;
    a.spot = spot;
    a.spot_open = faded_by_open;
    let wake = (a.set.notify && a.set.notify_wake && to < 1.0 && notify::any_badge()) || spot.is_some() || faded_by_open;
    if wake != a.waking || spot_moved || (wake && (a.tab_dim - to).abs() > 0.001) {
        a.waking = wake;
        a.tab_dim = to;
        a.fade = None;
        a.edge_alpha = if wake { 1.0 } else { to };
        a.fade_goal = a.edge_alpha;
        click_through(a.edge_alpha <= 0.001);
        paint_edge();
        apply_edge_alpha();
        return;
    }
    if wake {
        return;
    }
    fade_to(to, if covered { 320.0 } else { 900.0 });
}

pub(crate) fn edge_alpha_u8() -> u8 {
    (app().edge_alpha * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Start fading the tabs toward `to` (0–1). Fading in is quick, so the tabs
/// are there by the time the mouse arrives; fading out is gentle.
pub(crate) unsafe fn fade_to(to: f32, out_ms: f32) {
    let a = app();
    if (a.fade_goal - to).abs() < 0.001 {
        return;
    }
    a.fade_goal = to;
    let from = a.edge_alpha;
    let ms = if to > from { 150.0 } else { out_ms } * (to - from).abs().clamp(0.35, 1.0);
    if to > 0.0 {
        click_through(false);
    }
    a.fade = Some((from, to, Instant::now(), ms));
    request_frame();
}

/// One step of the fade, from the frame loop. True while still fading.
pub(crate) unsafe fn fade_step() -> bool {
    let a = app();
    let Some((from, to, start, ms)) = a.fade else { return false };
    let t = (start.elapsed().as_secs_f32() * 1000.0 / ms).min(1.0);
    let e = t * t * (3.0 - 2.0 * t);
    a.edge_alpha = from + (to - from) * e;
    if t >= 1.0 {
        a.edge_alpha = to;
        a.fade = None;
    }
    apply_edge_alpha();
    let a = app();
    if a.fade.is_none() && a.edge_alpha <= 0.001 {
        click_through(true); // fully gone: clicks go to the window underneath
    }
    a.fade.is_some()
}

/// Change only the tabs' overall opacity (the picture stays as it is).
pub(crate) unsafe fn apply_edge_alpha() {
    let a = app();
    if !a.edge_shown {
        return;
    }
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: edge_alpha_u8(),
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(a.edge_wnd, null_mut(), null(), null(), null_mut(), null(), 0, &blend, ULW_ALPHA);
    crate::glass_sync();
}

pub(crate) unsafe fn click_through(on: bool) {
    let w = app().edge_wnd;
    let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
    let want = if on { ex | WS_EX_TRANSPARENT } else { ex & !WS_EX_TRANSPARENT };
    if want != ex {
        SetWindowLongW(w, GWL_EXSTYLE, want as i32);
    }
}

/// Just the tabs (the edge window spans the whole edge mid-drag).
pub(crate) unsafe fn tabs_box() -> RECT {
    let a = app();
    if a.drag.is_some() {
        return a.edge_rect;
    }
    let cd = a.closed_depth();
    let a0 = a.docks.iter().map(|d| d.origin).min().unwrap_or(0);
    let a1 = a.docks.iter().map(|d| d.origin + d.len).max().unwrap_or(0);
    a.edge_box(cd, a0, a1)
}

/// The area where the mouse brings the tabs back: the tabs themselves,
/// plus a little margin around them (and right up to the screen edge).
pub(crate) unsafe fn near_tabs(pt: POINT) -> bool {
    let a = app();
    if !a.edge_shown || a.docks.is_empty() {
        return false;
    }
    let m = a.px(12);
    let mut r = tabs_box();
    r.left -= m;
    r.top -= m;
    r.right += m;
    r.bottom += m;
    PtInRect(&r, pt) != 0
}

/// Is any real window over the tabs? (Windows, dialogs, browsers; not the
/// desktop, the taskbar, invisible overlays, or apps on other desktops.)
pub(crate) unsafe fn tabs_covered() -> bool {
    let a = app();
    if !a.edge_shown || a.docks.is_empty() {
        return false;
    }
    let r = tabs_box();
    let mut w = GetTopWindow(null_mut());
    while !w.is_null() {
        if !is_ours(w) && IsWindowVisible(w) != 0 && IsIconic(w) == 0 {
            let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            let style = GetWindowLongW(w, GWL_STYLE) as u32;
            let v = target::visible_rect(w);
            let mut out: RECT = zeroed();
            // Overlays (game bars, recorders, GPU and screen tools) sit over
            // everything as see-through topmost windows: they don't count.
            let overlay = ex & WS_EX_LAYERED != 0 && (ex & WS_EX_TOPMOST != 0 || ex & WS_EX_NOACTIVATE != 0);
            let tool = ex & WS_EX_TOOLWINDOW != 0 || ex & WS_EX_NOACTIVATE != 0;
            if ex & WS_EX_TRANSPARENT == 0
                && !overlay
                && !tool
                && IntersectRect(&mut out, &v, &r) != 0
                && ((style & WS_CAPTION) == WS_CAPTION || target::is_app_window(w))
                && !target::cloaked(w)
                && !matches!(target::class_name(w).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
            {
                return true;
            }
        }
        w = GetWindow(w, GW_HWNDNEXT);
    }
    false
}

/// Quick mouse checks (30 ms) near the tabs, the + tab or the screen edge,
/// or while something is fading; slow ones (200 ms) otherwise.
pub(crate) unsafe fn pace_poll(pt: POINT) {
    let a = app();
    let mut fast = a.raised || a.fade.is_some() || a.plus_fade.is_some() || !a.plus_menu.is_null() || a.drag.is_some();
    if !fast {
        let m = a.px(160);
        let grow = |r: RECT| RECT { left: r.left - m, top: r.top - m, right: r.right + m, bottom: r.bottom + m };
        if a.edge_shown && !a.docks.is_empty() && PtInRect(&grow(tabs_box()), pt) != 0 {
            fast = true;
        } else if plus::rect().is_some_and(|r| PtInRect(&grow(r), pt) != 0) {
            fast = true;
        } else if a.set.edge_push {
            let w = a.work;
            let e = a.px(40);
            fast = match a.set.edge {
                Edge::Left => pt.x <= w.left + e,
                Edge::Right => pt.x >= w.right - e,
                Edge::Top => pt.y <= w.top + e,
                Edge::Bottom => pt.y >= w.bottom - e,
            };
        }
    }
    let ms = if fast { 30 } else { 200 };
    let a = app();
    if a.poll_ms != ms {
        a.poll_ms = ms;
        SetTimer(a.host, T_POLL, ms, None);
    }
}

/// Every 30 ms while a fade option or "Open on edge push" is
/// on: where's the mouse, and is anything over the tabs? Polling (rather
/// than a mouse hook) keeps working over admin windows and is never
/// switched off by Windows when the PC is busy.
pub(crate) unsafe fn poll_mouse() {
    if !ready() {
        return;
    }
    let mut pt = POINT { x: 0, y: 0 };
    if GetCursorPos(&mut pt) == 0 {
        return;
    }
    pace_poll(pt);
    if app().set.edge_push {
        edge_push_move(pt);
    }
    plus::poll(pt);
    let a = app();
    if !a.set.tabs_behind && !a.set.idle_fade && !a.set.hide_maximized {
        return;
    }
    a.poll_n = a.poll_n.wrapping_add(1);
    // Only when something changed (window events set the flag; a check
    // every 2 s catches anything they miss).
    if a.set.tabs_behind && a.covered_dirty {
        a.covered_dirty = false;
        let c = tabs_covered();
        app().covered = c;
    }
    let near = near_tabs(pt);
    let a = app();
    if near {
        a.raised = true;
        a.away_since = None;
    } else if a.raised {
        let since = *a.away_since.get_or_insert_with(Instant::now);
        if since.elapsed().as_millis() >= 350 {
            a.raised = false;
            a.away_since = None;
        }
    }
    edge_layer();
}
