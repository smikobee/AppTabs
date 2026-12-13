//! Notifications on tabs: a badge when a docked app wants attention.
//!
//! Two signals, both readable without special permissions:
//! - the app flashing its taskbar button (Discord on a ping, Claude with
//!   "Draw attention on notifications" on): Windows reports it to shell-hook
//!   windows as HSHELL_FLASH;
//! - an unread count at the start of the window title, like "(3) Discord".

use super::*;

pub(crate) const HSHELL_REDRAW_: usize = 6;
pub(crate) const HSHELL_FLASH_: usize = 0x8006;
pub(crate) const HSHELL_ACTIVATED_: usize = 4;
pub(crate) const HSHELL_RUDE_ACTIVATED_: usize = 0x8004;

/// Diagnostics: every taskbar flash, and title changes of docked apps, to
/// `%APPDATA%\AppTabs\notify.log` (kept small). Turn off once badges work.
const NLOG: bool = false;

unsafe fn nlog(code: usize, h: HWND) {
    use std::io::Write;
    if !NLOG || h.is_null() {
        return;
    }
    let docked = dock_of(h);
    if code == HSHELL_REDRAW_ && docked.is_none() {
        return; // titles change all the time; only docked apps matter
    }
    let exe = target::exe_of(h);
    let exe = std::path::Path::new(&exe).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let line = format!(
        "t={t} {} {:?} {} class={} title=\"{}\" docked={:?} notify={}\n",
        if code == HSHELL_FLASH_ { "FLASH" } else { "title" },
        h,
        exe,
        target::class_name(h),
        target::title(h).chars().take(60).collect::<String>(),
        docked.map(|i| app().docks[i].e.name.clone()),
        app().set.notify
    );
    let path = settings::dir().join("notify.log");
    if std::fs::metadata(&path).map(|m| m.len() > 200_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}


/// How long a new notification's glow lasts (three soft pulses).
const PULSE_MS: f32 = 2400.0;

/// "(3) Discord" → 3. Also "[3]" and "3 ·" style prefixes.
pub(crate) fn parse_count(title: &str) -> u32 {
    let t = title.trim_start();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some(rest) = t.strip_prefix(open) {
            if let Some(end) = rest.find(close) {
                let n = rest[..end].trim().trim_end_matches('+');
                if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                    return n.parse().unwrap_or(0);
                }
            }
        }
    }
    0
}

/// The dock a window belongs to (the window itself, or the same process).
unsafe fn dock_of(h: HWND) -> Option<usize> {
    let a = app();
    if let Some(i) = a.docks.iter().position(|d| d.hwnd == h) {
        return Some(i);
    }
    let pid = target::pid_of(h);
    a.docks.iter().position(|d| d.alive() && d.pid == pid)
}

/// The count the badge shows (0 = none).
pub(crate) fn shown_count(d: &Dock) -> u32 {
    if app().set.notify_clear_open {
        if d.count > d.seen_count {
            d.count
        } else {
            0
        }
    } else {
        d.count
    }
}

pub(crate) fn has_badge(d: &Dock) -> bool {
    app().set.notify && (d.flash || shown_count(d) > 0)
}




/// Is any badge showing (so faded tabs wake just that tab)?
pub(crate) fn any_badge() -> bool {
    app().docks.iter().any(has_badge)
}

/// A message from the shell hook.
pub(crate) unsafe fn on_shell(code: usize, h: HWND) {
    if code == HSHELL_FLASH_ || code == HSHELL_REDRAW_ {
        nlog(code, h);
    }
    if !app().set.notify || h.is_null() {
        return;
    }
    match code {
        HSHELL_FLASH_ => {
            let Some(i) = dock_of(h) else { return };
            let a = app();
            // Already in front of you: nothing to flag.
            if a.open == Some(i) && target::pid_of(GetForegroundWindow()) == a.docks[i].pid {
                return;
            }
            let d = &mut a.docks[i];
            if !d.flash {
                d.flash = true;
                d.pulse_at = Some(Instant::now());
                crash::crumb(format!("{} wants attention", d.e.name));
                changed();
            }
        }
        HSHELL_REDRAW_ => {
            if let Some(i) = dock_of(h) {
                update_count(i);
            }
        }
        HSHELL_ACTIVATED_ | HSHELL_RUDE_ACTIVATED_ => {
            if let Some(i) = dock_of(h) {
                seen(i);
            }
        }
        _ => {}
    }
}

/// Re-read an app's unread count from its window title.
pub(crate) unsafe fn update_count(i: usize) {
    let a = app();
    let Some(d) = a.docks.get_mut(i) else { return };
    if !d.alive() {
        if d.count != 0 || d.flash {
            d.count = 0;
            d.flash = false;
            changed();
        }
        return;
    }
    let n = parse_count(&target::title(d.hwnd));
    if n != d.count {
        let more = n > d.count;
        d.count = n;
        if n < d.seen_count {
            d.seen_count = n;
        }
        if more && shown_count(d) > 0 {
            d.pulse_at = Some(Instant::now());
        }
        changed();
    }
}

/// Every 2 s: titles can change without the shell telling us.
pub(crate) unsafe fn refresh_all() {
    if !app().set.notify {
        return;
    }
    for i in 0..app().docks.len() {
        update_count(i);
    }
}

/// You've looked at the app (opened its tab, or it came to the front).
pub(crate) unsafe fn seen(i: usize) {
    let a = app();
    let Some(d) = a.docks.get_mut(i) else { return };
    let mut any = d.flash;
    d.flash = false;
    if a.set.notify_clear_open && d.seen_count != d.count {
        d.seen_count = d.count;
        any = true;
    }
    if any {
        changed();
    }
}

/// A badge appeared or went: repaint, and let fading tabs wake (or not).
unsafe fn changed() {
    paint_edge();
    edge_layer();
    request_frame();
}

/// The glow's strength right now for dock `i` (0..1), if it's pulsing.
pub(crate) fn glow(d: &Dock) -> f32 {
    if !app().set.notify_pulse {
        return 0.0;
    }
    let Some(t0) = d.pulse_at else { return 0.0 };
    let t = t0.elapsed().as_secs_f32() * 1000.0;
    if t >= PULSE_MS {
        return 0.0;
    }
    let phase = t / (PULSE_MS / 3.0);
    0.5 - 0.5 * (phase * std::f32::consts::TAU).cos()
}

/// One frame of the glow, from the frame loop. True while still pulsing.
pub(crate) unsafe fn pulse_frame() -> bool {
    let a = app();
    let mut any = false;
    let mut ended = false;
    for d in a.docks.iter_mut() {
        if let Some(t0) = d.pulse_at {
            if t0.elapsed().as_secs_f32() * 1000.0 < PULSE_MS && a.set.notify_pulse {
                any = true;
            } else {
                d.pulse_at = None;
                ended = true;
            }
        }
    }
    if any || ended {
        paint_edge();
    }
    any
}

/// Draw a dock's badge (and glow) onto the tabs' picture. `tab` is the tab's
/// rectangle in the picture; `inner` says which side faces the screen.
pub(crate) unsafe fn draw(c: &mut render::Canvas, d: &Dock, tab: (f32, f32, f32, f32)) {
    let a = app();
    let k = a.k;
    let (x, y, w, h) = tab;
    let g = glow(d);
    if g > 0.0 {
        let r = (w.min(h) / 2.0) * (a.set.roundness.clamp(20, 100) as f32 / 100.0);
        for (grow, alpha) in [(6.0, 0.10), (4.0, 0.18), (2.0, 0.30)] {
            let s = grow * k;
            c.fill_rrect(x - s, y - s, w + 2.0 * s, h + 2.0 * s, r + s, 0xFF5A5A, alpha * g);
        }
    }
    if !has_badge(d) {
        return;
    }
    let n = shown_count(d);
    let edge = a.set.edge;
    // On the tab's inner corner, at its start end.
    let (cx, cy) = match edge {
        Edge::Left => (x + w, y),
        Edge::Right => (x, y),
        Edge::Top => (x, y + h),
        Edge::Bottom => (x, y),
    };
    let ring = 2.0 * k;
    if a.set.notify_count && n > 0 {
        let label = if n > 99 { "99+".to_string() } else { n.to_string() };
        let tc = render::TextCtx::new("Inter", (11.0 * k).round() as i32, 700, 0);
        let tw = tc.width(&label) as f32;
        let bh = 18.0 * k;
        let bw = (tw + 10.0 * k).max(bh);
        let (bx, by) = (cx - bw / 2.0, cy - bh / 2.0);
        c.fill_rrect(bx - ring, by - ring, bw + 2.0 * ring, bh + 2.0 * ring, bh / 2.0 + ring, 0x2C3846, 0.9);
        c.fill_rrect(bx, by, bw, bh, bh / 2.0, 0xF23F43, 1.0);
        let m = tc.render(&[label], tw as i32 + 2, tc.height());
        c.mask(&m, (cx - m.w as f32 / 2.0).round() as i32, (cy - m.h as f32 / 2.0).round() as i32, 0xFFFFFF, 1.0);
    } else {
        let dd = 12.0 * k;
        c.fill_rrect(cx - dd / 2.0 - ring, cy - dd / 2.0 - ring, dd + 2.0 * ring, dd + 2.0 * ring, dd / 2.0 + ring, 0x2C3846, 0.9);
        c.fill_rrect(cx - dd / 2.0, cy - dd / 2.0, dd, dd, dd / 2.0, 0xF23F43, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::parse_count;
    #[test]
    fn counts_from_titles() {
        assert_eq!(parse_count("(3) Discord | #general"), 3);
        assert_eq!(parse_count("[12] Slack"), 12);
        assert_eq!(parse_count("(99+) Mail"), 99);
        assert_eq!(parse_count("Discord"), 0);
        assert_eq!(parse_count("(beta) App"), 0);
        assert_eq!(parse_count("Claude"), 0);
    }
}
