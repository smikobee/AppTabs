//! AppTabs: dock real app windows (Discord, Spotify, …) in folders that slide
//! out from the edge of the screen.
//!
//! Each docked app gets a folder tab on the screen edge, coloured like the
//! app's own window. Hover a tab (or click it, press the hotkey, or click the
//! app on the taskbar) and the folder slides out with the live app inside.
//!
//! How the app gets "inside" the folder: another program's window can't
//! become part of ours, so the folder is our own window and the app's real
//! window is lined up exactly inside it. While the folder slides, it shows a
//! live DWM thumbnail of the app (smooth, clipped to the folder); once it
//! stops, the real window is put in the same spot, on top, pixel for pixel.
//! While closed, the app's window waits just off screen (still on the
//! taskbar, still running).
//!
//! Layout of the code:
//! - `main.rs`     app state, windows, docking, animation, menus, tray
//! - `folder.rs`   the folder shape and colours (from SideDock's manila folder)
//! - `target.rs`   finding, measuring, sampling and moving other apps' windows
//! - `settings.rs` settings.ini and docked.txt
//! - `render.rs`   software renderer (shapes, smooth text, icons)
//! - `icons.rs`    pulling icons out of programs
//! - `crash.rs`    crash report (puts every docked window back first)

#![windows_subsystem = "windows"]

mod crash;
mod pill;
mod plus;
mod notify;
mod keys;
mod rescue;
mod visibility;
mod zorder;
mod fonts;
mod glass;
mod update;
mod worker;
#[allow(dead_code)] // shared with SideDock; not every helper is used here
mod icons;
#[allow(dead_code)]
mod render;
mod settings;
mod settings_ui;
mod target;
#[allow(dead_code)] // shared with SideDock
mod ui;
mod util;

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::{
    FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId, INFINITE};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use keys::*;
use pill::{Colors, Pill};
use rescue::*;
use visibility::*;
use zorder::*;
use render::{Dib, Image, TextCtx};
use settings::{DockEntry, Edge, Settings};
use util::*;

const HOST_CLASS: &str = "AppTabsHost";
const EDGE_CLASS: &str = "AppTabsEdge";
const PANEL_CLASS: &str = "AppTabsPanel";

const WM_TRAY: u32 = WM_APP + 1;
const WM_TOGGLE: u32 = WM_APP + 2;

// Timers on the host window (T_DWELL lives on the edge window).
/// While a folder is open: ~10×/s, decides when it should close.
const T_WATCH: usize = 2;
const T_DWELL: usize = 3;
const T_RELOAD: usize = 4;
/// Waiting for a docked app we just started to show its window.
const T_LAUNCH: usize = 5;
/// Shortly after a folder opens: sample the app's colour as it is on screen.
const T_SETTLE: usize = 6;
/// Debounced re-check after focus changes (fullscreen games hide the tabs).
const T_EDGE: usize = 7;
/// Fallback frame tick while a menu's own loop is running.
const T_FRAME: usize = 8;
/// After a docked app was minimized: put it back, waiting off screen.
const T_UNMIN: usize = 9;
/// Idle: draw folders ahead of time.
const T_PREWARM: usize = 10;
/// "Tabs behind windows": the mouse left the tabs; tuck them back behind.
const T_POLL: usize = 11;
/// "Open on edge push": the mouse has rested against the edge this long.
const T_PUSH: usize = 12;
/// Every 2 s: bring back windows stuck off screen.
const T_RESCUE: usize = 14;
/// The open app's tab sliding out (or back in).
const T_HL: usize = 20;
/// Update checks: a minute after starting, then once a day.
const T_UPDATE_FIRST: usize = 21;
const T_UPDATE_DAILY: usize = 22;
/// Posted (from a helper thread) once a restarted app has fully closed.
const WM_RESTARTED: u32 = WM_APP + 3;
/// An app ended from its tab's menu has gone (wParam = its process id).
const WM_ENDED: u32 = WM_APP + 7;
/// Updates: one found, one downloaded and ready (quit now), or the download failed.
const WM_UPDATE_FOUND: u32 = WM_APP + 20;
const WM_UPDATE_READY: u32 = WM_APP + 21;
const WM_UPDATE_FAILED: u32 = WM_APP + 22;
/// A double-tap of the close key (from the keyboard hook).
const WM_DOUBLE_TAP: u32 = WM_APP + 5;
/// The worker read a docked window's colour: wParam the window, lParam the colour.
const WM_COLOR_READ: u32 = WM_APP + 23;
/// The worker looked at the screen beside the glass tabs (see glass_text_check).
const WM_GLASS_READ: u32 = WM_APP + 24;

const HOTKEY_ID: i32 = 1;
/// Group shortcuts: ids GROUP_HOTKEY_ID + group index.
const GROUP_HOTKEY_ID: i32 = 100;
const GROUP_HOTKEYS: i32 = 64;
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "AppTabs";

/// Colour for a folder before its app has been sampled.
const DEFAULT_FILL: u32 = 0x3A3D44;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Closed, or sliding closed.
    Hidden,
    /// Opened by resting on its tab: closes when the mouse leaves.
    Hover,
    /// Opened on purpose (click, hotkey, taskbar) or clicked into: closes
    /// when focus moves to another app, on the hotkey, or a click on its tab.
    Pinned,
}

struct Dock {
    e: DockEntry,
    /// The app's window right now (null: not running / not found).
    hwnd: HWND,
    pid: u32,
    colors: Colors,
    /// The most prominent colour in the app's logo (worked out once).
    logo: Option<u32>,
    logo_done: bool,
    /// Where its tab sits along the edge (start, end), screen pixels.
    tab_span: (i32, i32),
    /// Notifications: taskbar flash, unread count from the title, the count
    /// when you last looked, and when the glow started.
    flash: bool,
    count: u32,
    seen_count: u32,
    pulse_at: Option<Instant>,
    /// Icon + name, upright, at the current scale.
    label: Image,
    /// Glass tabs: dark name (the background beside it is light).
    dark_text: bool,
    /// How far its tab is pushed out by the highlight, 0..1 (animated).
    hl_t: f32,
    /// Pill shape, its tab at this folder's spot in the stack.
    f: Pill,
    /// Pill start along the edge (screen px), its length along the edge,
    /// and its depth out from the edge when open.
    origin: i32,
    len: i32,
    depth: i32,
    /// The app's size inside the folder (visible frame, px), and the saved
    /// size it was worked out from.
    inner: (i32, i32),
    laid: (i32, i32),
    /// Draw order on the edge: higher is in front (the last one used).
    z: u64,
    closed: Option<(u64, Vec<u32>)>,
    /// The open panel, drawn ahead of time: (key, pixels).
    open_pics: Option<(u64, Vec<u32>)>,
}

impl Dock {
    fn new(e: DockEntry) -> Dock {
        Dock {
            colors: Colors::from_fill(e.color.unwrap_or(DEFAULT_FILL)),
            logo: None,
            logo_done: false,
            tab_span: (0, 0),
            flash: false,
            count: 0,
            seen_count: 0,
            pulse_at: None,
            e,
            hwnd: null_mut(),
            pid: 0,
            label: Image::default(),
            dark_text: false,
            hl_t: 0.0,
            f: Pill::new(1.0, 16.0, 60, 22, 56),
            origin: 0,
            len: 1,
            depth: 1,
            inner: (1, 1),
            laid: (0, 0),
            z: 0,
            closed: None,
            open_pics: None,
        }
    }
    fn alive(&self) -> bool {
        !self.hwnd.is_null() && unsafe { IsWindow(self.hwnd) } != 0
    }
}

struct Motion {
    p: f32,
    from: f32,
    to: f32,
    start: Instant,
    dur_ms: f32,
    running: bool,
}

struct App {
    host: HWND,
    edge_wnd: HWND,
    panel: HWND,
    set: Settings,
    settings_text: String,
    docked_text: String,
    k: f32,
    work: RECT,
    hmon: HMONITOR,
    /// Corrections made since the folder opened (an app that insists on its
    /// own size or position isn't fought forever).
    fixes: u32,
    font_px: i32,
    docks: Vec<Dock>,
    zc: u64,
    /// The folder that is open or sliding.
    open: Option<usize>,
    mode: Mode,
    motion: Motion,
    thumb: isize,
    panel_rect: RECT,
    frame: Option<Dib>,
    edge_rect: RECT,
    edge_shown: bool,
    hover: Option<usize>,
    tracking: bool,
    want_frame: bool,
    last_frame: Instant,
    outside_since: Option<Instant>,
    prev_fg: HWND,
    /// Where we put the app's visible frame when the folder came to rest.
    placed: Option<RECT>,
    pending_launch: Option<(usize, Instant)>,
    last_close: Instant,
    app_icon: HICON,
    /// The same at full size (Alt+Tab, the Settings window's taskbar button).
    app_icon_big: HICON,
    taskbar_created: u32,
    in_menu: bool,
    /// What the current layout was worked out from (see apply_settings).
    layout_key: Option<String>,
    /// Where the stack of tabs starts along the edge, and the gap between tabs.
    stack: (i32, i32),
    /// A tab being dragged to a new place in the stack.
    drag: Option<Drag>,
    /// "Tabs behind windows": the tabs are in front right now (mouse near).
    raised: bool,
    /// Windows sent to wait off screen, and where they came from.
    ledger: Vec<(isize, String, (i32, i32, i32, i32))>,
    /// Docked windows made tool windows (hidden from Alt+Tab), with the
    /// style they had before.
    tool_orig: std::collections::HashMap<isize, u32>,
    /// App icons already loaded, by program and size.
    icon_cache: std::collections::HashMap<(String, i32), Image>,
    /// Faded tabs woken for a notification: the tabs are drawn one by one
    /// (the notified one full, the rest at `tab_dim`) instead of fading the
    /// whole window.
    waking: bool,
    tab_dim: f32,
    /// Faded tabs: the one under the mouse, shown in full.
    pub(crate) spot: Option<usize>,
    /// An app is open and the other tabs are kept faded: its tab stays lit.
    pub(crate) spot_open: bool,
    /// The shell hook's message (taskbar flashes and title changes).
    shell_msg: u32,
    /// Something moved, opened or closed: check what covers the tabs.
    covered_dirty: bool,
    /// The mouse check's current pace (ms): quick near the tabs, slow away.
    poll_ms: u32,
    /// The + tab's window, its menu (if open), and its fade.
    plus_wnd: HWND,
    plus_menu: HWND,
    plus_alpha: f32,
    plus_goal: f32,
    plus_fade: Option<(f32, f32, Instant, f32)>,
    plus_at: RECT,
    /// When the mouse left the tabs' area (tabs behind windows).
    away_since: Option<Instant>,
    /// The last time the tabs were in use (mouse near, an app open): the
    /// idle fade counts from here.
    last_used: Instant,
    /// Some other window overlaps the tabs.
    covered: bool,
    poll_n: u32,
    /// The tabs' fade: current opacity 0–1, the fade in progress
    /// (from, to, start, ms), and where it's heading.
    edge_alpha: f32,
    fade: Option<(f32, f32, Instant, f32)>,
    fade_goal: f32,
    /// Since when Esc has been held down (hold 3 s to close the open app).
    esc_since: Option<Instant>,
    /// A mouse button was down at the last check (to catch new presses).
    was_down: bool,
    /// A grey tab's first click (for double-click to start it), and whether
    /// starting a not-running app is allowed (only by that double-click).
    grey_click: Option<(usize, Instant)>,
    /// The open app is being moved or resized by hand.
    sizing: Option<Instant>,
    launch_ok: bool,
    /// Asked the open app to stay on top already (once per opening).
    tried_top: bool,
    last_decision: u8,
    /// Scroll-wheel movement not yet turned into a switch.
    wheel: i32,
    /// "Open on edge push": the mouse is pressed against the edge here.
    pushing: bool,
    /// Window class of whatever had focus before the current window (tells a
    /// taskbar click or Alt+Tab apart from Windows passing focus on by itself).
    prev_fg_class: String,
    groups: Vec<settings::Group>,
    groups_text: String,
    /// Apps started by a group launch: dock them when their window shows,
    /// without opening them.
    quiet: Vec<(usize, Instant)>,
    /// Glass tabs: each tab's shape in the tabs' window (for the glass under them).
    glass_shapes: Vec<(RECT, i32)>,
    /// The tab drawn highlighted (set the moment an app starts opening,
    /// cleared the moment it starts closing).
    hl_tab: Option<usize>,
    /// Last frame of the tab slide.
    hl_last: Option<Instant>,
    /// Hide-when-away: since when the mouse has been away from the open app
    /// (and nothing typed), and the last input time and mouse spot seen.
    idle_away: Option<Instant>,
    idle_input: (u32, POINT),
}

/// Dragging a tab along the edge to reorder the stack.
struct Drag {
    /// The dock being dragged.
    i: usize,
    /// Where the press started (along the edge), and the cursor's offset from
    /// the tab's start, so the tab never jumps to the cursor.
    press: i32,
    grab: i32,
    /// Past the small movement that tells a drag from a click.
    active: bool,
    /// Let go: everything glides into its final place.
    settling: bool,
    /// The order the stack would have if dropped now (dock indices).
    order: Vec<usize>,
    /// Where each dock's tab is drawn right now (along the edge, by dock index).
    vis: Vec<f32>,
}

static APP: AtomicPtr<App> = AtomicPtr::new(null_mut());

/// The app state. Everything runs on the one UI thread.
fn app() -> &'static mut App {
    unsafe { &mut *APP.load(Ordering::Relaxed) }
}
fn ready() -> bool {
    !APP.load(Ordering::Relaxed).is_null()
}

impl App {
    fn px(&self, v: i32) -> i32 {
        ((v as f32) * self.k).round() as i32
    }
    fn pad(&self) -> i32 {
        if self.set.no_border {
            0
        } else {
            self.px(self.set.padding)
        }
    }
    /// Fade mode: tabs stay on the edge, the app fades in beside them.
    fn fade(&self) -> bool {
        self.set.open_fade || self.fixed()
    }
    /// One shared spot for every app, and it has been set.
    fn fixed(&self) -> bool {
        self.set.fixed_area && self.set.area.2 > 0 && self.set.area.3 > 0
    }
    /// That spot on screen, kept on the screen.
    /// The shared spot, holding an app of this size (kept on the screen).
    fn area_rect(&self, w: i32, h: i32) -> RECT {
        let (x, y, _, _) = self.set.area;
        let wk = self.work;
        let w = w.clamp(100, wk.right - wk.left);
        let h = h.clamp(100, wk.bottom - wk.top);
        let left = (wk.left + x).clamp(wk.left, wk.right - w);
        let top = (wk.top + y).clamp(wk.top, wk.bottom - h);
        RECT { left, top, right: left + w, bottom: top + h }
    }
    /// Fade mode: how far from the screen edge the app's box starts (past
    /// the tabs, with a small gap).
    fn fade_off(&self) -> i32 {
        self.closed_depth() + self.px(6)
    }
    /// Depth of the closed edge box.
    fn closed_depth(&self) -> i32 {
        self.docks.first().map_or(1, |d| d.f.closed_depth().ceil() as i32 + 1)
    }
    /// A box `depth` deep against the edge, spanning `a0..a1` along it.
    fn edge_box(&self, depth: i32, a0: i32, a1: i32) -> RECT {
        let w = self.work;
        match self.set.edge {
            Edge::Right => RECT { left: w.right - depth, top: a0, right: w.right, bottom: a1 },
            Edge::Left => RECT { left: w.left, top: a0, right: w.left + depth, bottom: a1 },
            Edge::Top => RECT { left: a0, top: w.top, right: a1, bottom: w.top + depth },
            Edge::Bottom => RECT { left: a0, top: w.bottom - depth, right: a1, bottom: w.bottom },
        }
    }
    /// The last used dock.
    fn recent(&self) -> Option<usize> {
        (0..self.docks.len()).max_by_key(|&i| self.docks[i].z)
    }
}

fn same_rect(a: &RECT, b: &RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

fn rect_wh(r: &RECT) -> (i32, i32) {
    (r.right - r.left, r.bottom - r.top)
}

fn hash(parts: &[u64]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for p in parts {
        h ^= *p;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn read_file(p: &std::path::Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

// ------------------------------------------------------------ settings ----

fn save_settings() {
    let a = app();
    a.settings_text = settings::to_text(&a.set);
    let _ = std::fs::write(settings::settings_path(), &a.settings_text);
}

fn save_groups() {
    let a = app();
    a.groups_text = settings::groups_to_text(&a.groups);
    let _ = std::fs::write(settings::groups_path(), &a.groups_text);
}

fn save_docked() {
    let a = app();
    let list: Vec<DockEntry> = a.docks.iter().map(|d| d.e.clone()).collect();
    a.docked_text = settings::docked_to_text(&list);
    let _ = std::fs::write(settings::docked_path(), &a.docked_text);
}

unsafe fn apply_settings() {
    let a = app();
    UnregisterHotKey(a.host, HOTKEY_ID);
    for n in 0..GROUP_HOTKEYS {
        UnregisterHotKey(a.host, GROUP_HOTKEY_ID + n);
    }
    update_mouse_hook();
    recolor_all();
    sync_taskbar();
    sync_alttab();
    let a = app();
    // (Not while Settings is open: its shortcut boxes have to receive the keys.)
    if !settings_ui::is_open() {
        if let Some((mods, vk)) = settings::parse_hotkey(&a.set.hotkey) {
            RegisterHotKey(a.host, HOTKEY_ID, mods, vk);
        }
        for (n, g) in a.groups.iter().enumerate().take(GROUP_HOTKEYS as usize) {
            if let Some((mods, vk)) = settings::parse_hotkey(&g.hotkey) {
                RegisterHotKey(a.host, GROUP_HOTKEY_ID + n as i32, mods, vk);
            }
        }
    }
    // Only a change to where or how big things are needs the folders redone;
    // timing and motion just apply to the next slide.
    let s = &a.set;
    let key = format!(
        "{:?}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        s.edge, s.monitor, s.position, s.padding, s.font, s.font_size, s.font_weight, s.roundness, s.pill_names, s.tab_width, s.tab_height, s.pill_gap, s.floating, s.float_gap, s.plus_tab, s.plus_after, s.plus_h,
        s.hide_fullscreen,
    ) + &format!("|{}|{}|{}|{}", s.glass, s.glass_tint, s.glass_text, s.highlight);
    if a.layout_key.as_deref() == Some(key.as_str()) {
        return;
    }
    a.layout_key = Some(key);
    close_now(false);
    layout();
    paint_edge();
}

/// Someone edited settings.ini or docked.txt by hand.
unsafe fn reload_from_disk() {
    let s_text = read_file(&settings::settings_path());
    if !s_text.trim().is_empty() && s_text != app().settings_text {
        let a = app();
        a.settings_text = s_text.clone();
        a.set = settings::parse(&s_text);
        apply_settings();
        settings_ui::reload_values();
    }
    let g_text = read_file(&settings::groups_path());
    if g_text != app().groups_text {
        let a = app();
        a.groups = settings::parse_groups(&g_text);
        a.groups_text = g_text;
        a.layout_key = None; // re-register the group shortcuts
        apply_settings();
        settings_ui::refresh_lists();
    }
    let d_text = read_file(&settings::docked_path());
    if d_text != app().docked_text {
        close_now(false);
        let a = app();
        a.docked_text = d_text.clone();
        let mut old: Vec<Dock> = std::mem::take(&mut a.docks);
        for e in settings::parse_docked(&d_text) {
            let mut d = Dock::new(e);
            if let Some(pos) = old.iter().position(|o| target::same_path(&o.e.exe, &d.e.exe) && o.e.class == d.e.class) {
                let o = old.remove(pos);
                d.hwnd = o.hwnd;
                d.pid = o.pid;
                d.z = o.z;
            }
            a.docks.push(d);
        }
        // Apps that were removed from the file go back to where they were.
        for o in old.iter().filter(|o| o.alive()) {
            send_home(o);
        }
        for i in 0..app().docks.len() {
            if !app().docks[i].alive() {
                find_and_adopt(i);
            }
        }
        app().quiet.clear();
        layout();
        paint_edge();
        settings_ui::refresh_lists();
    }
}

// -------------------------------------------------------------- layout ----

/// All displays, left to right: (monitor rect, work area, is primary, handle).
unsafe fn monitors() -> Vec<(RECT, RECT, bool, HMONITOR)> {
    unsafe extern "system" fn cb(h: HMONITOR, _dc: HDC, _r: *mut RECT, lp: LPARAM) -> BOOL {
        (*(lp as *mut Vec<HMONITOR>)).push(h);
        1
    }
    let mut hs: Vec<HMONITOR> = Vec::new();
    EnumDisplayMonitors(null_mut(), null(), Some(cb), &mut hs as *mut Vec<HMONITOR> as LPARAM);
    let mut out: Vec<(RECT, RECT, bool, HMONITOR)> = hs
        .iter()
        .map(|&h| {
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(h, &mut mi);
            (mi.rcMonitor, mi.rcWork, mi.dwFlags & MONITORINFOF_PRIMARY != 0, h)
        })
        .collect();
    out.sort_by_key(|(r, _, _, _)| (r.left, r.top));
    out
}

/// The tab label font, at the current scale.
/// A tab in the chosen style (attached to the edge, or floating off it).
fn styled(f: Pill) -> Pill {
    let a = app();
    if a.set.floating {
        f.floating(a.k, a.set.float_gap)
    } else {
        f
    }
}

fn text_ctx() -> TextCtx {
    let a = app();
    TextCtx::new(&a.set.font, a.font_px.max(1), a.set.font_weight, 0)
}

/// Rebuild one dock's label (icon + name) at the current scale and colour.
unsafe fn make_label(d: &mut Dock, tc: &TextCtx, k: f32) {
    // The icon grows with the tab (16 px on a default 22 px wide tab).
    let set = &app().set;
    let icon_px = (set.tab_width as f32 * 0.72).min(set.tab_height as f32 - 12.0).clamp(10.0, 64.0);
    let size = icon_px / 16.0;
    let isz = (icon_px * k).round() as i32;
    // Icons come from disk once per program and size, then from memory.
    let key = (d.e.exe.to_ascii_lowercase(), isz);
    let icon = match app().icon_cache.get(&key) {
        Some(img) => img.clone(),
        None => {
            let (hicon, _) = icons::load(&d.e.exe, isz);
            let img = if hicon.is_null() {
                Image::default()
            } else {
                let img = render::icon_image(hicon, isz);
                DestroyIcon(hicon);
                img
            };
            app().icon_cache.insert(key, img.clone());
            img
        }
    };
    if !d.logo_done {
        d.logo_done = true;
        let (big, _) = icons::load(&d.e.exe, 48);
        if !big.is_null() {
            d.logo = pill::logo_colour(&render::icon_image(big, 48).data);
            DestroyIcon(big);
        }
    }
    d.colors = if d.alive() { Colors::from_fill(fill_of(d, set)) } else { pill::inactive_colors() };
    let name = if d.e.name.trim().is_empty() { "App".to_string() } else { d.e.name.trim().to_string() };
    // Icon-only tabs show no name (unless the app has no icon).
    let named = set.pill_names || icon.w == 0;
    let text = if named {
        let tw = tc.width(&name) + 2;
        tc.render(&[name], tw, tc.height())
    } else {
        render::Mask::default()
    };
    d.label = if set.glass && set.floating {
        // On glass: white names with a soft shadow, readable on any background.
        let dark = match set.glass_text {
            1 => false,
            2 => true,
            _ => d.dark_text,
        };
        pill::make_glass_label(&icon, &text, (6.0 * k * size).round() as i32, dark)
    } else {
        pill::make_label(&icon, &text, (6.0 * k * size).round() as i32, d.colors.text)
    };
    if !d.alive() {
        pill::grey_out(&mut d.label, 0.55);
    }
}

/// Work out where everything goes: the display, the scale, each folder's size
/// and its spot in the stack of tabs.
unsafe fn layout() {
    let mons = monitors();
    let a = app();
    let sel = a.set.monitor;
    let chosen = if sel >= 1 && (sel as usize) <= mons.len() {
        Some(mons[sel as usize - 1])
    } else {
        mons.iter().copied().find(|m| m.2).or(mons.first().copied())
    };
    let Some((_, work, _, hmon)) = chosen else { return };
    a.work = work;
    a.hmon = hmon;
    let (mut dx, mut dy) = (96u32, 96u32);
    GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    a.k = (dx as f32 / 96.0).max(1.0);
    a.font_px = (a.set.font_size as f32 * a.k).round() as i32;
    let k = a.k;
    let tc = text_ctx();
    for d in a.docks.iter_mut() {
        make_label(d, &tc, k);
    }

    let edge = a.set.edge;
    let pad = a.pad();
    let (lo, hi) = if edge.is_side() { (work.top, work.bottom) } else { (work.left, work.right) };
    let across = if edge.is_side() { work.right - work.left } else { work.bottom - work.top };
    let span = hi - lo;
    let gap = a.px(a.set.pill_gap);
    let (round, tw, th) = (a.set.roundness, a.set.tab_width, a.set.tab_height);
    let folders: Vec<Pill> = a.docks.iter().map(|d| styled(Pill::new(k, d.label.w as f32, round, tw, th))).collect();
    // Whole-pixel tab lengths, so every gap between tabs is exactly the same.
    let lens: Vec<i32> = folders.iter().map(|f| f.tab_len().round() as i32).collect();
    let total: i32 = lens.iter().sum::<i32>() + gap * (lens.len().max(1) as i32 - 1);
    // Every tab must sit inside its own folder, clear of its corners. Rather
    // than nudging single tabs (which made the gaps uneven), the whole stack
    // moves as one so that's always true.
    let (head, tail) = folders.first().map_or((0, 0), |f| (f.start.ceil() as i32, f.pr.ceil() as i32 + 1));
    // Room for the + tab at its end of the stack, so it never sits over a
    // tab or past the end of the screen (e.g. behind the taskbar).
    let reserve = if a.set.plus_tab { gap + a.px(a.set.plus_h).max(8) } else { 0 };
    let (lo_r, hi_r) = if a.set.plus_after { (lo, hi - reserve) } else { (lo + reserve, hi) };
    let free = (hi_r - lo_r - total).max(0);
    let mut start = lo_r + free * a.set.position / 100;
    start = start.min(hi_r - tail - total).max(lo_r + head);
    a.stack = (start, gap);
    let margin = a.px(24);
    let mut at = start;
    for ((d, f), tab_len) in a.docks.iter_mut().zip(folders).zip(lens) {
        // Tabs start just past the folder's corner.
        let min_start = f.start;
        // The app's size, kept within the display.
        let max_across = across - 2 * pad - f.closed_depth().ceil() as i32 - f.sep as i32 - margin;
        let max_along = span - 2 * pad;
        let (w, h) = (d.e.w.max(200), d.e.h.max(200));
        let (ia, il) = if edge.is_side() { (w, h) } else { (h, w) };
        let (ia, il) = (ia.min(max_across).max(100), il.min(max_along).max(100));
        d.inner = if edge.is_side() { (ia, il) } else { (il, ia) };
        if a.set.fixed_area && a.set.area.2 > 0 && a.set.area.3 > 0 {
            // Fixed spot: each app keeps its own size there.
            d.inner = (d.e.w.clamp(100, work.right - work.left), d.e.h.clamp(100, work.bottom - work.top));
        }
        d.laid = (d.e.w, d.e.h);
        // (Floating: the panel and its pill sit `sep` apart, inside `depth`.)
        d.depth = ia + 2 * pad + f.sep as i32;
        // A very short app gets a folder long enough to carry its tab.
        d.len = (il + 2 * pad).max(min_start.ceil() as i32 + tab_len + tail);
        // Each tab at its own spot along the edge; the folder hangs from it.
        let tab_at = at;
        d.tab_span = (tab_at, tab_at + tab_len);
        let origin = (tab_at - min_start as i32).clamp(lo, (hi - d.len).max(lo));
        let local = (tab_at - origin) as f32;
        d.f = f.at(local);
        d.origin = origin;
        d.closed = None;
        d.open_pics = None;
        at += tab_len + gap;
    }
    if !a.host.is_null() {
        SetTimer(a.host, T_PREWARM, 300, None);
    }
}

// ------------------------------------------------------------- drawing ----

/// The closed folder picture for a dock (cached).
fn closed_pixels(i: usize) -> &'static [u32] {
    let a = app();
    let edge = a.set.edge;
    let cd = a.closed_depth();
    let (glass, tint) = (a.set.glass && a.set.floating, a.set.glass_tint);
    let flip = a.set.flip_label;
    let d = &mut a.docks[i];
    let key = hash(&[
        edge as u64,
        cd as u64,
        d.len as u64,
        d.f.start.to_bits() as u64,
        d.f.tw.to_bits() as u64,
        d.f.round.to_bits() as u64,
        d.colors.fill as u64,
        d.label.w as u64,
        d.label.h as u64,
        d.label.data.iter().fold(0u64, |h, &p| h.wrapping_mul(31).wrapping_add(p as u64)),
        glass as u64,
        tint as u64,
        flip as u64,
    ]);
    if d.closed.as_ref().map(|c| c.0) != Some(key) {
        let (w, h) = pill::box_size(edge, cd, d.len);
        let mut px = vec![0u32; (w * h) as usize];
        let lab = pill::label_for_edge(&d.label, edge, flip);
        let c = &mut render::Canvas::new(&mut px, w, h);
        if glass {
            pill::paint_glass(c, &d.f, w, h, edge, d.len as f32, tint.then_some(d.colors.fill), &lab);
        } else {
            pill::paint_closed(c, &d.f, w, h, edge, d.len as f32, &d.colors, &lab);
        }
        d.closed = Some((key, px));
    }
    &d.closed.as_ref().unwrap().1
}

/// Redraw the edge: every closed folder, back to front (the last used in front).
unsafe fn paint_edge() {
    let a = app();
    if a.drag.as_ref().is_some_and(|d| d.active) {
        return paint_edge_moving();
    }
    let hide = a.docks.is_empty() || fullscreen_app_active() && a.open.is_none();
    if hide {
        ShowWindow(a.edge_wnd, SW_HIDE);
        glass::hide();
        a.edge_shown = false;
        return;
    }
    let cd = a.closed_depth();
    let edge = a.set.edge;
    let a0 = a.docks.iter().map(|d| d.origin).min().unwrap_or(0);
    let a1 = a.docks.iter().map(|d| d.origin + d.len).max().unwrap_or(1);
    // (Room on the inner side for notification badges and glows.)
    let extra = if a.set.notify { a.px(14) } else { 0 };
    // The open app's tab stands out this much further (tabs on the edge).
    let hl = if a.set.highlight && a.fade() { a.px(8) } else { 0 };
    let r = a.edge_box(cd + extra + hl, a0, a1);
    let (w, h) = rect_wh(&r);
    // (One picture, kept: repaints during animations just clear it.)
    static mut EDGE_DIB: Option<Dib> = None;
    #[allow(static_mut_refs)]
    let dib = Dib::reuse(&mut EDGE_DIB, w, h);
    let mut order: Vec<usize> = (0..a.docks.len()).filter(|&i| Some(i) != a.open || a.fade()).collect();
    order.sort_by_key(|&i| a.docks[i].z);
    let (ox, oy) = match edge {
        Edge::Right => (extra + hl, 0),
        Edge::Bottom => (0, extra + hl),
        _ => (0, 0),
    };
    let lift_of = |i: usize| -> (i32, i32) {
        let t = app().docks[i].hl_t;
        if hl == 0 || t <= 0.0 {
            return (0, 0);
        }
        // Ease out: quick to start, settling gently.
        let e = 1.0 - (1.0 - t).powi(3);
        let o = (hl as f32 * e).round() as i32;
        match edge {
            Edge::Left => (o, 0),
            Edge::Right => (-o, 0),
            Edge::Top => (0, o),
            Edge::Bottom => (0, -o),
        }
    };
    let mut shapes: Vec<(RECT, i32)> = Vec::new();
    {
        let px = dib.pixels();
        let mut c = render::Canvas::new(px, w, h);
        for &i in &order {
            let (len, origin) = (app().docks[i].len, app().docks[i].origin);
            let (bw, bh) = pill::box_size(edge, cd, len);
            let src = closed_pixels(i);
            let (x, y) = if edge.is_side() { (ox, origin - a0 + oy) } else { (origin - a0 + ox, oy) };
            let (lx, ly) = lift_of(i);
            let (x, y) = (x + lx, y + ly);
            // Woken for a notification: the others stay faded.
            let a = app();
            let alpha = if a.waking && !notify::has_badge(&a.docks[i]) && a.spot != Some(i) && !(a.spot_open && a.open == Some(i)) { a.tab_dim } else { 1.0 };
            // Set free: its tab is see-through until it's docked again.
            let alpha = if a.docks[i].e.free { alpha * 0.45 } else { alpha };
            c.blit_raw(src, bw, bh, x, y, alpha);
            // Attached tabs grow out of the edge when pushed out: stretch the
            // tab's edge side across the gap, so it stays joined to the edge.
            if !a.set.floating && (lx != 0 || ly != 0) {
                let (cw, ch) = (w, h);
                let o = lx.abs().max(ly.abs());
                let a8 = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
                let mut put = |dx: i32, dy: i32, p: u32| {
                    if dx < 0 || dy < 0 || dx >= cw || dy >= ch {
                        return;
                    }
                    let sa = ((p >> 24) * a8) / 255;
                    if sa == 0 {
                        return;
                    }
                    let sc = |sh: u32| (((p >> sh) & 255) * a8 / 255) & 255;
                    let di = (dy * cw + dx) as usize;
                    let d = c.px[di];
                    let dc = |sh: u32| ((d >> sh) & 255) * (255 - sa) / 255;
                    c.px[di] = (sa + dc(24)).min(255) << 24 | (sc(16) + dc(16)).min(255) << 16 | (sc(8) + dc(8)).min(255) << 8 | (sc(0) + dc(0)).min(255);
                };
                match edge {
                    Edge::Left => (0..bh).for_each(|yy| (0..o).for_each(|k| put(x - o + k, y + yy, src[(yy * bw) as usize]))),
                    Edge::Right => (0..bh).for_each(|yy| (0..o).for_each(|k| put(x + bw + k, y + yy, src[(yy * bw + bw - 1) as usize]))),
                    Edge::Top => (0..bw).for_each(|xx| (0..o).for_each(|k| put(x + xx, y - o + k, src[xx as usize]))),
                    Edge::Bottom => (0..bw).for_each(|xx| (0..o).for_each(|k| put(x + xx, y + bh + k, src[((bh - 1) * bw + xx) as usize]))),
                }
            }
        }
        for &i in &order {
            let d = &app().docks[i];
            // The pill itself, in this picture.
            let shape_into = &mut shapes;
            let (bw, bh) = pill::box_size(edge, cd, d.len);
            let (x, y) = if edge.is_side() { (ox, d.origin - a0 + oy) } else { (d.origin - a0 + ox, oy) };
            let (x, y) = (x + lift_of(i).0, y + lift_of(i).1);
            let f = &d.f;
            let p0 = pill::edge_xy(edge, bw as f32, bh as f32, f.lift, f.start);
            let p1 = pill::edge_xy(edge, bw as f32, bh as f32, f.lift + f.dd, f.tw);
            let tab = (x as f32 + p0.0.min(p1.0), y as f32 + p0.1.min(p1.1), (p1.0 - p0.0).abs(), (p1.1 - p0.1).abs());
            shape_into.push((
                RECT { left: tab.0.round() as i32, top: tab.1.round() as i32, right: (tab.0 + tab.2).round() as i32, bottom: (tab.1 + tab.3).round() as i32 },
                f.round.round() as i32,
            ));
            notify::draw(&mut c, d, tab);
        }
    }
    let a = app();
    a.edge_rect = r;
    render::present_layered(a.edge_wnd, &dib, r.left, r.top, w, h, 0, 0, edge_alpha_u8());
    a.glass_shapes = shapes;
    glass_sync();
    if !a.edge_shown {
        SetWindowPos(a.edge_wnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        a.edge_shown = true;
        if a.open.is_some() {
            SetWindowPos(a.panel, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        edge_layer();
        glass_sync();
    }
}

/// Glass tabs: the blurred glass under them follows the tabs, and is only
/// there while the tabs are fully shown (it can't fade with them).
pub(crate) unsafe fn glass_sync() {
    let a = app();
    let dragging = a.drag.as_ref().is_some_and(|d| d.active);
    // Off for now: Windows blurs the whole strip, not just the tabs.
    const BLUR: bool = false;
    if BLUR && a.set.glass && a.set.floating && a.edge_shown && a.edge_alpha >= 0.99 && !dragging && !a.glass_shapes.is_empty() {
        glass::show(a.edge_rect, &a.glass_shapes, a.edge_wnd);
    } else {
        glass::hide();
    }
}

// ------------------------------------------------- tabs behind windows ----

/// Is this point pressed against the screen edge, along the stack of tabs?
unsafe fn at_edge(pt: POINT) -> bool {
    let a = app();
    if a.docks.is_empty() {
        return false;
    }
    let w = a.work;
    let (on_edge, along) = match a.set.edge {
        Edge::Right => (pt.x >= w.right - 1, pt.y),
        Edge::Left => (pt.x <= w.left, pt.y),
        Edge::Top => (pt.y <= w.top, pt.x),
        Edge::Bottom => (pt.y >= w.bottom - 1, pt.x),
    };
    let (start, gap) = a.stack;
    let total: i32 = (0..a.docks.len()).map(tab_len).sum::<i32>() + gap * (a.docks.len() as i32 - 1);
    let m = a.px(40);
    on_edge && along >= start - m && along <= start + total + m
}

/// "Open on edge push": start (or stop) the countdown as the mouse moves.
unsafe fn edge_push_move(pt: POINT) {
    let a = app();
    let pushing = at_edge(pt) && a.open.is_none() && a.drag.is_none();
    if pushing && !a.pushing {
        SetTimer(a.host, T_PUSH, a.set.open_delay.max(1) as u32, None);
    } else if !pushing && a.pushing {
        KillTimer(a.host, T_PUSH);
    }
    a.pushing = pushing;
}

/// The mouse stayed against the edge: open the tab nearest to it.
unsafe fn edge_push_fire() {
    let a = app();
    KillTimer(a.host, T_PUSH);
    a.pushing = false;
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    if !at_edge(pt) || a.open.is_some() || (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 {
        return;
    }
    let p = along(pt) as f32;
    let nearest = (0..a.docks.len()).min_by_key(|&j| ((tab_at(j) as f32 + tab_len(j) as f32 / 2.0 - p).abs() * 10.0) as i64);
    if let Some(i) = nearest {
        open(i, Mode::Hover);
    }
}

/// Scroll over the tabs: flip to the next (down) or previous (up) app.
unsafe fn scroll_tabs(delta: i32, under: Option<usize>) {
    let a = app();
    if !a.set.scroll_switch || a.docks.is_empty() {
        return;
    }
    a.wheel += delta;
    if a.wheel.abs() < 120 {
        return;
    }
    let dir = if a.wheel < 0 { 1 } else { -1 };
    a.wheel = 0;
    let n = a.docks.len() as i32;
    let open_now = a.open.filter(|_| a.mode != Mode::Hidden);
    // From the open app, or (nothing open) start at the tab under the mouse.
    let next = match (open_now, under) {
        (Some(i), _) => ((i as i32 + dir).rem_euclid(n)) as usize,
        (None, Some(u)) => u,
        (None, None) => a.recent().unwrap_or(0),
    };
    let mode = match open_now {
        Some(_) if a.mode == Mode::Pinned => Mode::Pinned,
        _ if a.set.open_by.hover() => Mode::Hover,
        _ => Mode::Pinned,
    };
    if Some(next) != open_now {
        open(next, mode);
    }
}

/// Apps waiting to be started again (by program path) once they've closed.
static RESTARTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Middle-click on a tab: close the app, or restart it.
unsafe fn middle_click(i: usize) {
    let a = app();
    let Some(d) = a.docks.get(i) else { return };
    let action = a.set.middle_click;
    if action == settings::MiddleClick::Nothing || !d.alive() {
        return;
    }
    crash::crumb(format!("middle-click {} ({action:?})", d.e.name));
    let (h, pid, exe) = (d.hwnd, d.pid, d.e.exe.clone());
    if a.open == Some(i) {
        close_now(false);
    }
    PostMessageW(h, WM_CLOSE, 0, 0);
    if action == settings::MiddleClick::Restart {
        // Wait (off the UI thread) for it to close; end it if it won't (some
        // apps only hide in the tray); then have the UI thread start it again.
        let host = app().host as usize;
        std::thread::spawn(move || {
            use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
            let p = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid);
            if !p.is_null() {
                if WaitForSingleObject(p, 4000) != WAIT_OBJECT_0 {
                    TerminateProcess(p, 0);
                    WaitForSingleObject(p, 3000);
                }
                CloseHandle(p);
            }
            if let Ok(mut q) = RESTARTS.lock() {
                q.push(exe);
            }
            PostMessageW(host as HWND, WM_RESTARTED, 0, 0);
        });
    }
}

/// A restarted app has closed: start it again, docking it quietly.
unsafe fn relaunch_finished() {
    let list: Vec<String> = RESTARTS.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
    for exe in list {
        if let Some(i) = app().docks.iter().position(|d| target::same_path(&d.e.exe, &exe)) {
            app().docks[i].hwnd = null_mut();
            recolor(i);
            target::launch(&exe);
            app().quiet.push((i, Instant::now()));
            SetTimer(app().host, T_LAUNCH, 400, None);
        }
    }
}

/// Watch the mouse only while an option needs it.
unsafe fn update_mouse_hook() {
    let a = app();
    let on = a.set.tabs_behind || a.set.edge_push || a.set.idle_fade || a.set.plus_tab || a.set.hide_maximized;
    if on {
        SetTimer(a.host, T_POLL, 30, None);
        a.poll_ms = 30;
    } else {
        KillTimer(a.host, T_POLL);
        a.poll_ms = 0;
    }
    a.covered_dirty = true;
    a.raised = false;
    a.away_since = None;
    a.last_used = Instant::now();
    let c = a.set.tabs_behind && tabs_covered();
    app().covered = c;
    edge_layer();
}

/// The Theme page's preview: your tabs (up to four) as they look on a right
/// screen edge with the current settings, in a w×h picture.
pub fn preview_tabs(w: i32, h: i32) -> Vec<u32> {
    let a = app();
    let mut px = vec![0u32; (w.max(1) * h.max(1)) as usize];
    if a.docks.is_empty() || w <= 0 || h <= 0 {
        return px;
    }
    let k = a.k;
    let gap = a.px(a.set.pill_gap);
    let shown: Vec<usize> = (0..a.docks.len().min(4)).collect();
    let shapes: Vec<Pill> = shown
        .iter()
        .map(|&i| {
            styled(Pill::new(k, a.docks[i].label.w as f32, a.set.roundness, a.set.tab_width, a.set.tab_height))
        })
        .collect();
    let lens: Vec<i32> = shapes.iter().map(|f| f.tab_len().round() as i32).collect();
    let total: i32 = lens.iter().sum::<i32>() + gap * (lens.len() as i32 - 1);
    let mut at = ((h - total) / 2).max(0);
    let mut placed: Vec<(usize, Pill)> = Vec::new();
    for (n, f) in shapes.into_iter().enumerate() {
        placed.push((shown[n], f.at(at as f32)));
        at += lens[n] + gap;
    }
    // Back to front, like on the edge.
    placed.sort_by_key(|(i, _)| a.docks[*i].z);
    let cd = placed.first().map_or(1, |(_, f)| f.closed_depth().ceil() as i32 + 1);
    let mut c = render::Canvas::new(&mut px, w, h);
    for (i, f) in placed {
        let d = &a.docks[i];
        let lab = pill::label_for_edge(&d.label, Edge::Right, false);
        let mut sub = vec![0u32; (cd * h) as usize];
        pill::paint_closed(&mut render::Canvas::new(&mut sub, cd, h), &f, cd, h, Edge::Right, h as f32, &d.colors, &lab);
        c.blit_raw(&sub, cd, h, w - cd, 0, 1.0);
    }
    px
}

/// Which closed folder is at this screen point (front-most first)?
pub(crate) unsafe fn edge_hit(x: i32, y: i32) -> Option<usize> {
    let a = app();
    let cd = a.closed_depth();
    let edge = a.set.edge;
    let mut order: Vec<usize> = (0..a.docks.len()).filter(|&i| Some(i) != a.open || a.mode == Mode::Hidden).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(a.docks[i].z));
    for i in order {
        let d = &a.docks[i];
        let r = a.edge_box(cd, d.origin, d.origin + d.len);
        let (w, h) = rect_wh(&r);
        let (s, v) = pill::edge_sv(edge, w as f32, h as f32, (x - r.left) as f32 + 0.5, (y - r.top) as f32 + 0.5);
        if d.f.inside_closed(s, v, d.len as f32) {
            return Some(i);
        }
        // Floating tabs: the gap between the screen edge and the tab counts
        // too, so pushing the mouse against the edge finds it.
        if d.f.is_floating() && s >= 0.0 && s <= d.f.lift + d.f.dd && v >= d.f.start && v <= d.f.tw {
            return Some(i);
        }
    }
    None
}

/// Is this point on the open folder's tab?
unsafe fn on_open_tab(x: i32, y: i32) -> bool {
    let a = app();
    let Some(i) = a.open else { return false };
    let d = &a.docks[i];
    if a.fade() {
        // (Its tab stayed on the edge.)
        let r = a.edge_box(a.closed_depth(), d.origin, d.origin + d.len);
        let (w, h) = rect_wh(&r);
        let (s, v) = pill::edge_sv(a.set.edge, w as f32, h as f32, (x - r.left) as f32 + 0.5, (y - r.top) as f32 + 0.5);
        return d.f.inside_closed(s, v, d.len as f32);
    }
    let r = a.panel_rect;
    let (w, h) = rect_wh(&r);
    let (s, v) = pill::edge_sv(a.set.edge, w as f32, h as f32, (x - r.left) as f32 + 0.5, (y - r.top) as f32 + 0.5);
    s > d.depth as f32 && d.f.inside_open(s, v, d.depth as f32, d.len as f32)
}

/// Fade mode: the app's box beside the tabs (the border around the app,
/// nothing else), on screen.
fn fade_rect(i: usize) -> RECT {
    let a = app();
    if a.fixed() {
        let (iw, ih) = a.docks[i].inner;
        let mut r = a.area_rect(iw, ih);
        let pad = a.pad();
        r.left -= pad;
        r.top -= pad;
        r.right += pad;
        r.bottom += pad;
        return r;
    }
    let d = &a.docks[i];
    let ia = if a.set.edge.is_side() { d.inner.0 } else { d.inner.1 };
    let off = a.fade_off();
    let mut r = a.edge_box(off + ia + 2 * a.pad(), d.origin, d.origin + d.len);
    match a.set.edge {
        Edge::Left => r.left += off,
        Edge::Right => r.right -= off,
        Edge::Top => r.top += off,
        Edge::Bottom => r.bottom -= off,
    }
    r
}

/// Fade mode's picture: just the border around the app (a rounded box in
/// the tab's colour), or nothing at all with borders off.
fn draw_fade_pics(i: usize) {
    let a = app();
    let (w, h) = rect_wh(&fade_rect(i));
    let pad = a.pad();
    let d = &mut a.docks[i];
    let key = hash(&[1, w as u64, h as u64, pad as u64, d.colors.fill as u64, d.f.round.to_bits() as u64]);
    if d.open_pics.as_ref().map(|c| c.0) == Some(key) {
        return;
    }
    let mut px = vec![0u32; (w.max(1) * h.max(1)) as usize];
    if pad > 0 {
        let round = d.f.round.min(w.min(h) as f32 / 2.0);
        render::Canvas::new(&mut px, w, h).fill_rrect(0.0, 0.0, w as f32, h as f32, round, d.colors.fill, 1.0);
    }
    d.open_pics = Some((key, px));
}

/// Draw the open folder for dock `i` (cached until the folder changes).
unsafe fn prepare_open(i: usize) {
    let a = app();
    let d = &a.docks[i];
    let bd = d.depth + d.f.closed_depth().ceil() as i32 + 1;
    a.panel_rect = if a.fade() { fade_rect(i) } else { a.edge_box(bd, d.origin, d.origin + d.len) };
    draw_open_pics(i);
}

/// The open folder picture (and its front cover) for dock `i`, drawn once and
/// kept until the folder changes, so opening never waits on drawing.
fn draw_open_pics(i: usize) {
    let a = app();
    let edge = a.set.edge;
    let cd = a.closed_depth();
    if a.fade() {
        return draw_fade_pics(i);
    }
    let flip = a.set.flip_label;
    let d = &mut a.docks[i];
    let bd = d.depth + d.f.closed_depth().ceil() as i32 + 1;
    let (w, h) = pill::box_size(edge, bd, d.len);
    let key = hash(&[
        edge as u64,
        cd as u64,
        bd as u64,
        d.len as u64,
        d.f.start.to_bits() as u64,
        d.f.tw.to_bits() as u64,
        d.f.round.to_bits() as u64,
        d.colors.fill as u64,
        d.label.w as u64,
        d.label.h as u64,
        d.label.data.iter().fold(0u64, |h, &p| h.wrapping_mul(31).wrapping_add(p as u64)),
        flip as u64,
    ]);
    if d.open_pics.as_ref().map(|c| c.0) == Some(key) {
        return;
    }
    let lab = pill::label_for_edge(&d.label, edge, flip);
    let mut px = vec![0u32; (w * h) as usize];
    pill::paint_open(&mut render::Canvas::new(&mut px, w, h), &d.f, w, h, edge, d.depth as f32, d.len as f32, &d.colors, &lab);
    d.open_pics = Some((key, px));
    // Pictures are big (an app's full size): keep only the recent ones.
    let a = app();
    for j in 0..a.docks.len() {
        if j != i && a.docks[j].open_pics.is_some() && !keeps_picture(j) {
            a.docks[j].open_pics = None;
        }
    }
}

/// How many apps keep their open picture ready (the most recently used).
const PICTURES_KEPT: usize = 3;

/// Does app `i` keep its open picture ready? The open one and the most
/// recently used few do; others are drawn when needed.
fn keeps_picture(i: usize) -> bool {
    let a = app();
    if a.open == Some(i) {
        return true;
    }
    let z = a.docks[i].z;
    a.docks.iter().filter(|d| d.z > z).count() < PICTURES_KEPT
}

/// Draw the folders ahead of time, one per tick, while nothing else happens.
unsafe fn prewarm() {
    let a = app();
    if a.motion.running {
        return; // try again next tick
    }
    for i in 0..a.docks.len() {
        if app().docks[i].open_pics.is_none() && keeps_picture(i) {
            draw_open_pics(i);
            return;
        }
    }
    KillTimer(app().host, T_PREWARM);
}

/// Copy `src` (w×h) into `dst` shifted by (sx, sy); everything else cleared.
/// A straight copy, much cheaper than blending every pixel each frame.
fn copy_shifted(dst: &mut [u32], src: &[u32], w: i32, h: i32, sx: i32, sy: i32) {
    dst.fill(0);
    let (x0, x1) = (sx.max(0), (w + sx).min(w));
    if x1 <= x0 {
        return;
    }
    for y in 0..h {
        let ys = y - sy;
        if ys < 0 || ys >= h {
            continue;
        }
        let d = (y * w + x0) as usize;
        let s0 = (ys * w + x0 - sx) as usize;
        let n = (x1 - x0) as usize;
        dst[d..d + n].copy_from_slice(&src[s0..s0 + n]);
    }
}

/// Where the app's visible frame goes, in panel coordinates, when the folder
/// is all the way open.
fn inner_rect_local(i: usize) -> RECT {
    let a = app();
    let d = &a.docks[i];
    let (w, h) = rect_wh(&a.panel_rect);
    // (Floating panels sit `lift` off the screen edge.)
    let pad = a.pad() as f32;
    let lift = if a.fade() { 0.0 } else { d.f.lift };
    let (ia, il) = if a.set.edge.is_side() { (d.inner.0, d.inner.1) } else { (d.inner.1, d.inner.0) };
    let p0 = pill::edge_xy(a.set.edge, w as f32, h as f32, lift + pad, pad);
    let p1 = pill::edge_xy(a.set.edge, w as f32, h as f32, lift + pad + ia as f32, pad + il as f32);
    RECT {
        left: p0.0.min(p1.0).round() as i32,
        top: p0.1.min(p1.1).round() as i32,
        right: p0.0.max(p1.0).round() as i32,
        bottom: p0.1.max(p1.1).round() as i32,
    }
}

/// Where the app's visible frame goes on screen.
fn inner_rect_screen(i: usize) -> RECT {
    let a = app();
    let mut r = inner_rect_local(i);
    offset_rect(&mut r, a.panel_rect.left, a.panel_rect.top);
    r
}

fn offset_rect(r: &mut RECT, dx: i32, dy: i32) {
    r.left += dx;
    r.right += dx;
    r.top += dy;
    r.bottom += dy;
}

/// One frame of the open folder at the current slide position, with the
/// live app thumbnail moving with it.
unsafe fn present_open() {
    let a = app();
    let Some(i) = a.open else { return };
    let edge = a.set.edge;
    let (w, h) = rect_wh(&a.panel_rect);
    let d = &a.docks[i];
    let p = a.motion.p;
    let fade = a.fade();
    let travel = if fade { 0.0 } else { d.depth as f32 };
    let off = (travel * (1.0 - p)).round() as i32;
    let alpha = if fade { (p.clamp(0.0, 1.0) * 255.0).round() as u8 } else { 255 };
    // Slide toward the screen edge.
    let (sx, sy) = match edge {
        Edge::Right => (off, 0),
        Edge::Left => (-off, 0),
        Edge::Top => (0, -off),
        Edge::Bottom => (0, off),
    };
    if a.frame.as_ref().map(|f| (f.w, f.h)) != Some((w, h)) {
        a.frame = Some(Dib::new(w, h));
    }
    let mut frame = a.frame.take().unwrap();
    if let Some((_, open_px)) = &d.open_pics {
        let px = frame.pixels();
        if open_px.len() == px.len() {
            copy_shifted(px, open_px, w, h, sx, sy);
        }
    }
    let r = a.panel_rect;
    render::present_layered(a.panel, &frame, r.left, r.top, w, h, 0, 0, alpha);
    a.frame = Some(frame);

    // The thumbnail: the app where it is in the panel right now, clipped to
    // the panel.
    if a.thumb != 0 {
        let mut dest = inner_rect_local(i);
        offset_rect(&mut dest, sx, sy);
        let clip = RECT { left: 0, top: 0, right: w, bottom: h };
        let vis = RECT {
            left: dest.left.max(clip.left),
            top: dest.top.max(clip.top),
            right: dest.right.min(clip.right),
            bottom: dest.bottom.min(clip.bottom),
        };
        let mut props: DWM_THUMBNAIL_PROPERTIES = zeroed();
        props.dwFlags = DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY;
        props.opacity = alpha;
        props.fSourceClientAreaOnly = 0;
        let h_t = a.docks[i].hwnd;
        if vis.right > vis.left && vis.bottom > vis.top && !h_t.is_null() {
            let (il, it, _, _) = target::frame_insets(h_t);
            props.fVisible = 1;
            props.rcDestination = vis;
            props.rcSource = RECT {
                left: vis.left - dest.left + il,
                top: vis.top - dest.top + it,
                right: vis.right - dest.left + il,
                bottom: vis.bottom - dest.top + it,
            };
        } else {
            props.fVisible = 0;
        }
        DwmUpdateThumbnailProperties(a.thumb, &props);
    }
}

// ----------------------------------------------------------- the apps ----

/// Just off every display: where a docked app waits while its folder is
/// closed. The spot is chosen so the dock's own display is still the nearest
/// one, so apps don't rescale for another display's DPI while they wait.
unsafe fn park_point(w: i32, h: i32) -> (i32, i32) {
    let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    let a = app();
    let m = a.work;
    let cands = [
        (vx + vw + 100, m.top),
        (vx - w - 100, m.top),
        (m.left, vy + vh + 100),
        (m.left, vy - h - 100),
    ];
    for &(x, y) in &cands {
        let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
        if a.hmon.is_null() || MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) == a.hmon {
            return (x, y);
        }
    }
    cands[0]
}

/// Send an app's window to wait off screen, at its folder size.
unsafe fn park(i: usize) {
    let a = app();
    let d = &a.docks[i];
    if !d.alive() || d.e.free {
        return;
    }
    let h = d.hwnd;
    ledger_add(h, &d.e.exe, d.e.home);
    let (il, it, ir, ib) = target::frame_insets(h);
    let (iw, ih) = d.inner;
    let (ww, wh) = (iw + il + ir, ih + it + ib);
    let (x, y) = park_point(ww, wh);
    if IsIconic(h) != 0 || IsZoomed(h) != 0 {
        // Restore it straight to the waiting spot, without showing it on
        // screen, then into the back at its size. On the worker, in that
        // order: restoring waits on the app.
        let hv = h as isize;
        worker::run(hv, move || unsafe {
            let h = hv as HWND;
            let mut wp: WINDOWPLACEMENT = zeroed();
            wp.length = size_of::<WINDOWPLACEMENT>() as u32;
            GetWindowPlacement(h, &mut wp);
            let (w, hh) = rect_wh(&wp.rcNormalPosition);
            wp.rcNormalPosition = RECT { left: x, top: y, right: x + w, bottom: y + hh };
            wp.showCmd = SW_SHOWNOACTIVATE as u32;
            wp.flags = 0;
            SetWindowPlacement(h, &wp);
            target::place(h, HWND_BOTTOM, x, y, ww, wh, 0);
        });
        return;
    }
    // Already waiting there at that size: just make sure it's at the back
    // (no need to wait on the app, which makes opening start sooner).
    let now = target::window_rect(h);
    if IsIconic(h) == 0 && same_rect(&now, &RECT { left: x, top: y, right: x + ww, bottom: y + wh }) {
        target::place(h, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        return;
    }
    // At the very back of the window order: when some other window closes
    // (a command palette, a dialog), Windows hands focus to the next window
    // in line, and that must never be an app waiting off screen.
    target::place(h, HWND_BOTTOM, x, y, ww, wh, 0);
}

/// Put an app's window back where it was before it was docked.
unsafe fn send_home(d: &Dock) {
    bring_back(d.hwnd, Some(d.e.home));
}

/// Every docked app back where it was (quitting, logging off, crashing).
fn restore_all() {
    if !ready() {
        return;
    }
    unsafe {
        let a = app();
        if a.thumb != 0 {
            DwmUnregisterThumbnail(a.thumb);
            a.thumb = 0;
        }
        for d in a.docks.iter().filter(|d| d.alive()) {
            send_home(d);
        }
    }
    // Taskbar buttons and styles are put back on the worker: let it finish
    // (unless an app has stopped answering) before AppTabs goes.
    worker::drain(2500);
}

/// Use this window for dock `i` from now on.
unsafe fn adopt(i: usize, h: HWND) {
    // Switching to another of the app's windows: the old one mustn't be
    // left waiting off screen.
    let old = app().docks[i].hwnd;
    if !old.is_null() && old != h && IsWindow(old) != 0 && app().open != Some(i) {
        let home = app().docks[i].e.home;
        bring_back(old, Some(home));
    }
    // Round corners while docked, so they sit inside the tab's border.
    // (Not a free app: it's an ordinary window until docked again.)
    let free = app().docks[i].e.free;
    if !free {
        target::round_corners(h, true);
        if app().set.hide_taskbar {
            target::taskbar_button(h, false);
        }
    }
    let a = app();
    let d = &mut a.docks[i];
    d.hwnd = h;
    d.pid = target::pid_of(h);
    // The app may have updated itself into a new folder: remember where it
    // lives now (here and in its groups), so it starts from there next time.
    let now = target::exe_of(h);
    if !now.is_empty() && !now.eq_ignore_ascii_case(&d.e.exe) && target::same_path(&now, &d.e.exe) {
        let old = std::mem::replace(&mut d.e.exe, now.clone());
        crash::crumb(format!("{} moved: {old} -> {now}", d.e.name));
        save_docked();
        let a = app();
        let mut changed = false;
        for g in a.groups.iter_mut() {
            for m in g.members.iter_mut() {
                if target::same_path(m, &now) && !m.eq_ignore_ascii_case(&now) {
                    *m = now.clone();
                    changed = true;
                }
            }
        }
        if changed {
            save_groups();
        }
    }
    let a = app();
    let d = &mut a.docks[i];
    if d.e.color.is_none() {
        read_color_later(h);
    }
    // Running now: back to its own colour.
    recolor(i);
    if app().open != Some(i) {
        park(i);
    }
}

unsafe fn find_and_adopt(i: usize) -> bool {
    let d = &app().docks[i];
    match target::find(&d.e.exe, &d.e.class) {
        Some(h) => {
            adopt(i, h);
            true
        }
        None => false,
    }
}

/// Read a window's colour on the worker (it has to ask the app to draw
/// itself, which a busy app can take seconds to do); the tab takes it when
/// it arrives (WM_COLOR_READ).
unsafe fn read_color_later(h: HWND) {
    let (hv, host) = (h as isize, app().host as isize);
    worker::run(hv, move || unsafe {
        if let Some(c) = target::sample_by_print(hv as HWND) {
            PostMessageW(host as HWND, WM_COLOR_READ, hv as usize, c as isize);
        }
    });
}

unsafe fn set_color(i: usize, c: u32) {
    let a = app();
    let d = &mut a.docks[i];
    if d.e.color == Some(c) {
        return;
    }
    d.e.color = Some(c);
    save_docked();
    recolor(i);
}

/// A tab's fill: the app's own choice, else the one in Settings → Theme.
/// The fill the tab shows now: grey while the app isn't running.
fn shown_fill(d: &Dock, s: &settings::Settings) -> u32 {
    if d.alive() {
        fill_of(d, s)
    } else {
        pill::inactive_colors().fill
    }
}

fn fill_of(d: &Dock, s: &settings::Settings) -> u32 {
    use settings::ColourBy;
    let window = d.e.color.unwrap_or(DEFAULT_FILL);
    let pick = |by: ColourBy, custom: u32| match by {
        ColourBy::Window => window,
        ColourBy::Logo => d.logo.unwrap_or(window),
        ColourBy::Custom => custom,
    };
    match d.e.colour_by {
        Some(by) => pick(by, d.e.custom.unwrap_or(s.colour_custom)),
        None => pick(s.colour_by, s.colour_custom),
    }
}

/// Repaint dock `i` if its colour changed. True if it did.
unsafe fn recolor_one(i: usize) -> bool {
    let a = app();
    let fill = shown_fill(&a.docks[i], &a.set);
    let d = &mut a.docks[i];
    if d.colors.fill == fill {
        return false;
    }
    d.closed = None;
    d.open_pics = None;
    let tc = text_ctx();
    make_label(d, &tc, a.k);
    true
}

unsafe fn recolor(i: usize) {
    if recolor_one(i) {
        repaint_after_recolor();
    }
}

/// After a colour change in Settings: repaint every tab whose colour moved.
pub unsafe fn recolor_all() {
    let mut any = false;
    for i in 0..app().docks.len() {
        any |= recolor_one(i);
    }
    if any {
        repaint_after_recolor();
    }
}

unsafe fn repaint_after_recolor() {
    paint_edge();
    let a = app();
    if let Some(i) = a.open {
        if a.mode != Mode::Hidden && a.motion.p >= 1.0 && !a.motion.running {
            prepare_open(i);
            present_open();
        }
    }
    settings_ui::invalidate();
}

/// Dock a window: it gets a folder of its own and slides into it.
unsafe fn dock_window(h: HWND) {
    let a = app();
    if a.docks.iter().any(|d| d.hwnd == h) {
        return;
    }
    if IsZoomed(h) != 0 || IsIconic(h) != 0 {
        ShowWindow(h, SW_RESTORE);
    }
    let exe = target::exe_of(h);
    if exe.is_empty() {
        return;
    }
    let wr = target::window_rect(h);
    let vr = target::visible_rect(h);
    let (vw, vh) = rect_wh(&vr);
    let e = DockEntry {
        name: target::product_name(&exe),
        exe,
        class: target::class_name(h),
        w: vw,
        h: vh,
        home: (wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top),
        color: None,
        colour_by: None,
        custom: None,
        free: false,
    };
    crash::crumb(format!("dock {}", e.name));
    a.docks.push(Dock::new(e));
    let i = a.docks.len() - 1;
    a.docks[i].hwnd = h;
    a.docks[i].pid = target::pid_of(h);
    read_color_later(h);
    save_docked();
    close_now(false);
    layout();
    park(i);
    paint_edge();
    settings_ui::refresh_lists();
    open(i, Mode::Pinned);
}

/// Give a docked app's tab a new name.
unsafe fn rename_dock(i: usize, name: &str) {
    let name = name.trim();
    if i >= app().docks.len() || name.is_empty() || app().docks[i].e.name == name {
        return;
    }
    crash::crumb(format!("rename {} -> {name}", app().docks[i].e.name));
    app().docks[i].e.name = name.to_string();
    save_docked();
    close_now(false);
    layout();
    paint_edge();
    settings_ui::refresh_lists();
}

/// Undock: the window goes back where it was and the tab goes away.
unsafe fn undock(i: usize) {
    if i >= app().docks.len() {
        return;
    }
    crash::crumb(format!("undock {}", app().docks[i].e.name));
    if app().open == Some(i) {
        close_now(false);
    }
    let d = app().docks.remove(i);
    if d.alive() {
        send_home(&d);
        target::force_foreground(d.hwnd);
    }
    let a = app();
    if let Some((j, t)) = a.pending_launch {
        a.pending_launch = match j.cmp(&i) {
            std::cmp::Ordering::Less => Some((j, t)),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some((j - 1, t)),
        };
    }
    save_docked();
    layout();
    paint_edge();
    settings_ui::refresh_lists();
}

// ------------------------------------------------------- open / close ----

/// Ask for animation frames until things settle (see the main loop).
unsafe fn request_frame() {
    let a = app();
    if !a.want_frame {
        a.want_frame = true;
        if !a.motion.running {
            a.last_frame = Instant::now() - std::time::Duration::from_millis(16);
        }
        SetTimer(a.host, T_FRAME, 15, None);
    }
}

unsafe fn start_anim(to: f32) {
    let a = app();
    let base = if to > a.motion.p { a.set.open_ms } else { a.set.close_ms } as f32;
    let mo = &mut a.motion;
    mo.dur_ms = base * (to - mo.p).abs().clamp(0.25, 1.0);
    mo.from = mo.p;
    mo.to = to;
    mo.start = Instant::now();
    mo.running = true;
    request_frame();
}

unsafe fn anim_frame() {
    let a = app();
    a.want_frame = false;
    let now = Instant::now();
    let dt = (now - a.last_frame).as_secs_f32().clamp(0.001, 0.05);
    a.last_frame = now;
    let dragging = app().drag.is_some() && drag_frame(dt);
    let fading = fade_step();
    let fading = plus::fade_step() || fading;
    let fading = notify::pulse_frame() || fading;
    let dragging = dragging || fading;
    let a = app();
    let mo = &mut a.motion;
    if !mo.running {
        if dragging {
            a.want_frame = true;
        } else {
            KillTimer(a.host, T_FRAME);
        }
        return;
    }
    let t = if mo.dur_ms <= 0.0 { 1.0 } else { mo.start.elapsed().as_secs_f32() * 1000.0 / mo.dur_ms };
    mo.p = mo.from + (mo.to - mo.from) * settings::ease(a.set.motion, t);
    let done = t >= 1.0;
    if done {
        mo.p = mo.to;
        mo.running = false;
    }
    present_open();
    let a = app();
    if done {
        if !dragging {
            KillTimer(a.host, T_FRAME);
        }
        if a.motion.to <= 0.0 {
            finish_close();
        } else {
            finish_open();
        }
    }
    let a = app();
    if !done || dragging {
        a.want_frame = true;
    }
}

// ------------------------------------------------------------ dragging ----

/// The along-the-edge coordinate of a screen point.
fn along(pt: POINT) -> i32 {
    if app().set.edge.is_side() {
        pt.y
    } else {
        pt.x
    }
}

/// Where dock `i`'s tab starts along the edge, as laid out.
fn tab_at(i: usize) -> i32 {
    let d = &app().docks[i];
    d.origin + d.f.start.round() as i32
}

fn tab_len(i: usize) -> i32 {
    app().docks[i].f.tab_len().round() as i32
}

/// Where each tab would start (by dock index) if the stack were in `order`.
fn slots(order: &[usize]) -> Vec<f32> {
    let (start, gap) = app().stack;
    let mut out = vec![0.0; app().docks.len()];
    let mut at = start;
    for &j in order {
        out[j] = at as f32;
        at += tab_len(j) + gap;
    }
    out
}

/// The order with `i` dropped where its tab currently is (`pos`, its start).
fn order_for(order: &[usize], i: usize, pos: f32) -> Vec<usize> {
    let others: Vec<usize> = order.iter().copied().filter(|&j| j != i).collect();
    let mid = pos + tab_len(i) as f32 / 2.0;
    let mut best = (f32::MAX, others.clone());
    for k in 0..=others.len() {
        let mut o = others.clone();
        o.insert(k, i);
        let s = slots(&o);
        let dist = (s[i] + tab_len(i) as f32 / 2.0 - mid).abs();
        if dist < best.0 {
            best = (dist, o);
        }
    }
    best.1
}

/// Pressed on a tab: maybe a click, maybe the start of a drag.
unsafe fn drag_press(i: usize, pt: POINT) {
    let n = app().docks.len();
    let vis = (0..n).map(|j| tab_at(j) as f32).collect();
    let p = along(pt);
    app().drag = Some(Drag { i, press: p, grab: p - tab_at(i), active: false, settling: false, order: (0..n).collect(), vis });
}

/// The mouse moved with the button down.
unsafe fn drag_move(pt: POINT) {
    let a = app();
    let threshold = a.px(5);
    let Some(d) = a.drag.as_mut() else { return };
    if d.settling || d.active {
        return; // frames read the cursor themselves
    }
    if (along(pt) - d.press).abs() >= threshold {
        d.active = true;
        crash::crumb(format!("drag {}", a.docks[d.i].e.name));
        KillTimer(a.edge_wnd, T_DWELL);
        if a.open.is_some() {
            close_now(false);
        }
        request_frame();
    }
}

/// Let go: a click opens the app; a drag drops the tab into its new place.
/// A click on a grey tab: the second click of a double-click starts the app.
unsafe fn grey_tab_click(i: usize) {
    let a = app();
    let quick = a.grey_click.is_some_and(|(j, t)| j == i && t.elapsed().as_millis() <= GetDoubleClickTime() as u128);
    if quick {
        a.grey_click = None;
        a.launch_ok = true;
        crash::crumb(format!("double-click: start {}", a.docks[i].e.name));
        open(i, Mode::Pinned);
    } else {
        a.grey_click = Some((i, Instant::now()));
    }
}

/// A click on a running app's tab: the second of a quick pair sets the app
/// free (or docks it again). True when that happened.
unsafe fn tab_double_click(i: usize) -> bool {
    let a = app();
    let quick = a.grey_click.is_some_and(|(j, t)| j == i && t.elapsed().as_millis() <= GetDoubleClickTime() as u128);
    if !quick {
        a.grey_click = Some((i, Instant::now()));
        return false;
    }
    a.grey_click = None;
    if a.docks[i].e.free {
        dock_again(i);
    } else {
        set_free(i);
    }
    true
}

/// Let the app go as an ordinary window, right where it's showing: move it,
/// resize it, snap it; AppTabs leaves it alone until it's docked again.
unsafe fn set_free(i: usize) {
    if !app().docks[i].alive() {
        return;
    }
    if app().open != Some(i) {
        open(i, Mode::Pinned);
    }
    if app().open == Some(i) {
        // End the slide where the app belongs, and hand over: no picture,
        // no folder, just the window.
        let a = app();
        a.motion.running = false;
        KillTimer(a.host, T_FRAME);
        put_in_place(i);
        finish_close();
    }
    let h = app().docks[i].hwnd;
    app().docks[i].e.free = true;
    save_docked();
    crash::crumb(format!("set {} free", app().docks[i].e.name));
    SetWindowPos(h, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    restore_tool_window(h);
    target::taskbar_button(h, true);
    target::force_foreground(h);
    paint_edge();
}

/// Back into its tab, the way it was (its docked size is as it was).
unsafe fn dock_again(i: usize) {
    if !app().docks[i].e.free {
        return;
    }
    app().docks[i].e.free = false;
    save_docked();
    crash::crumb(format!("docked {} again", app().docks[i].e.name));
    let d = &app().docks[i];
    if d.alive() {
        let h = d.hwnd;
        target::round_corners(h, true);
        if app().set.hide_taskbar {
            target::taskbar_button(h, false);
        }
        park(i);
        sync_alttab();
    }
    paint_edge();
}

/// "End app" from a tab's menu: ask it to close; if it's still running a
/// couple of seconds later (apps that hide in the tray), end it. Its tab
/// then turns grey.
unsafe fn end_app(i: usize) {
    let a = app();
    let Some(d) = a.docks.get(i) else { return };
    if !d.alive() {
        return;
    }
    crash::crumb(format!("end {}", d.e.name));
    let (h, pid) = (d.hwnd, d.pid);
    if a.open == Some(i) {
        close_now(false);
    }
    PostMessageW(h, WM_CLOSE, 0, 0);
    let host = app().host as usize;
    std::thread::spawn(move || {
        use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
        let p = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid);
        if !p.is_null() {
            if WaitForSingleObject(p, 2500) != WAIT_OBJECT_0 {
                TerminateProcess(p, 0);
                WaitForSingleObject(p, 3000);
            }
            CloseHandle(p);
        }
        PostMessageW(host as HWND, WM_ENDED, pid as usize, 0);
    });
}

unsafe fn drag_release(cancel: bool) {
    let a = app();
    let Some(d) = a.drag.as_mut() else { return };
    if d.settling {
        return;
    }
    if !d.active {
        let i = d.i;
        a.drag = None;
        if !cancel {
            if !app().docks[i].alive() && !find_and_adopt(i) {
                grey_tab_click(i);
            } else if tab_double_click(i) {
                // (handled: set free, or docked again)
            } else if app().docks[i].e.free || app().set.open_by.click() {
                open(i, Mode::Pinned);
            }
        }
        return;
    }
    let order = if cancel { (0..a.docks.len()).collect() } else { d.order.clone() };
    let changed = order.iter().enumerate().any(|(k, &j)| k != j);
    if changed {
        // Reorder the docks (and everything indexed by them), then lay out:
        // every tab now has its final spot to glide to.
        let mut old: Vec<Option<Dock>> = std::mem::take(&mut a.docks).into_iter().map(Some).collect();
        a.docks = order.iter().map(|&j| old[j].take().unwrap()).collect();
        d.vis = order.iter().map(|&j| d.vis[j]).collect();
        d.i = order.iter().position(|&j| j == d.i).unwrap_or(0);
        d.order = (0..a.docks.len()).collect();
        if let Some((j, t)) = a.pending_launch {
            a.pending_launch = order.iter().position(|&o| o == j).map(|n| (n, t));
        }
        crash::crumb("drag: new order".to_string());
        save_docked();
        layout();
    }
    if let Some(d) = app().drag.as_mut() {
        d.settling = true;
        d.order = (0..app().docks.len()).collect();
    }
    request_frame();
}

/// One frame of a drag: the dragged tab is exactly under the cursor, the
/// others glide toward their new spots. Returns whether to keep going.
unsafe fn drag_frame(dt: f32) -> bool {
    let a = app();
    let Some(d) = a.drag.as_mut() else { return false };
    if !d.active {
        return false;
    }
    let i = d.i;
    let targets: Vec<f32>;
    if d.settling {
        targets = (0..a.docks.len()).map(|j| tab_at(j) as f32).collect();
    } else {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let (start, gap) = a.stack;
        let total: i32 = (0..a.docks.len()).map(tab_len).sum::<i32>() + gap * (a.docks.len() as i32 - 1);
        let pos = ((along(pt) - d.grab) as f32).clamp(start as f32, (start + total - tab_len(i)) as f32);
        d.vis[i] = pos;
        d.order = order_for(&d.order, i, pos);
        targets = slots(&d.order);
    }
    // Ease every other tab toward its spot: a smooth exponential glide that
    // adapts to the frame rate and never overshoots.
    let ease = 1.0 - (-dt * 20.0).exp();
    let mut moving = false;
    for (j, &t) in targets.iter().enumerate() {
        if j == i && !d.settling {
            continue;
        }
        let v = &mut d.vis[j];
        *v += (t - *v) * ease;
        if (t - *v).abs() < 0.35 {
            *v = t;
        } else {
            moving = true;
        }
    }
    if d.settling && !moving {
        a.drag = None;
        paint_edge();
        return false;
    }
    paint_edge_moving();
    true
}

/// The edge mid-drag: every closed tab where it's drawn right now, the
/// dragged one on top.
unsafe fn paint_edge_moving() {
    glass::hide();
    let a = app();
    let Some(d) = a.drag.as_ref() else { return };
    let cd = a.closed_depth();
    let edge = a.set.edge;
    let w = a.work;
    let (a0, a1) = if edge.is_side() { (w.top, w.bottom) } else { (w.left, w.right) };
    let r = a.edge_box(cd, a0, a1);
    let (bw, bh) = rect_wh(&r);
    let mut order: Vec<usize> = (0..a.docks.len()).filter(|&j| j != d.i).collect();
    order.sort_by_key(|&j| a.docks[j].z);
    order.push(d.i);
    let shifts: Vec<i32> = (0..a.docks.len()).map(|j| d.vis[j].round() as i32 - tab_at(j)).collect();
    let mut dib = Dib::new(bw, bh);
    {
        let mut c = render::Canvas::new(dib.pixels(), bw, bh);
        for j in order {
            let (len, origin) = (app().docks[j].len, app().docks[j].origin);
            let (pw, ph) = pill::box_size(edge, cd, len);
            let src = closed_pixels(j);
            let o = origin + shifts[j] - a0;
            let (x, y) = if edge.is_side() { (0, o) } else { (o, 0) };
            c.blit_raw(src, pw, ph, x, y, 1.0);
        }
    }
    let a = app();
    a.edge_rect = r;
    render::present_layered(a.edge_wnd, &dib, r.left, r.top, bw, bh, 0, 0, edge_alpha_u8());
}

/// Open dock `i`'s folder.
unsafe fn open(i: usize, mode: Mode) {
    // Set free: it's an ordinary window now. A click brings it forward.
    if app().docks.get(i).is_some_and(|d| d.e.free) {
        if mode == Mode::Pinned && app().docks[i].alive() {
            target::force_foreground(app().docks[i].hwnd);
        }
        return;
    }
    if i >= app().docks.len() {
        return;
    }
    crash::crumb(format!("open {} ({mode:?})", app().docks[i].e.name));
    notify::seen(i);
    let a = app();
    if a.open == Some(i) {
        if a.mode == Mode::Hidden {
            // It was sliding closed: slide back out.
            a.mode = mode;
            a.outside_since = None;
            start_anim(1.0);
            SetTimer(a.host, T_WATCH, 30, None);
        } else if mode == Mode::Pinned && a.mode == Mode::Hover {
            a.mode = Mode::Pinned;
            target::force_foreground(a.docks[i].hwnd);
        }
        return;
    }
    if a.open.is_some() {
        close_now(false);
    }
    if !app().docks[i].alive() && !find_and_adopt(i) {
        // Not running (a grey tab): only a double-click starts it, not a
        // hover, a single click or the shortcut.
        if !std::mem::take(&mut app().launch_ok) {
            return;
        }
        // Start it, and open once its window shows up.
        let a = app();
        target::launch(&a.docks[i].e.exe);
        a.pending_launch = Some((i, Instant::now()));
        SetTimer(a.host, T_LAUNCH, 400, None);
        return;
    }
    // Highlighted at once, before asking the app to move (some apps, like
    // Discord, take a moment to answer).
    let hl = if mode == Mode::Hidden { None } else { Some(i) };
    if app().hl_tab != hl {
        app().hl_tab = hl;
        start_hl();
    }
    let a = app();
    let h = a.docks[i].hwnd;
    a.zc += 1;
    a.docks[i].z = a.zc;
    // Waiting off screen, at the folder's size, and visible (apps that hide
    // in the tray hide their window).
    park(i);
    if IsWindowVisible(h) == 0 {
        ShowWindowAsync(h, SW_SHOWNA);
    }
    // The edge with this folder in front: the panel's first frame is exactly that.
    paint_edge();
    prepare_open(i);
    let a = app();
    a.open = Some(i);
    a.motion.p = 0.0;
    a.motion.running = false;
    let mut thumb: isize = 0;
    if DwmRegisterThumbnail(a.panel, h, &mut thumb) >= 0 {
        a.thumb = thumb;
    }
    present_open();
    let a = app();
    ShowWindow(a.panel, SW_SHOWNOACTIVATE);
    SetWindowPos(a.panel, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    // (Mode first: the open app's tab may be drawn highlighted.)
    app().mode = mode;
    paint_edge(); // now without it: the panel has taken over
    let a = app();
    a.prev_fg = GetForegroundWindow();
    a.outside_since = None;
    a.idle_away = None;
    a.placed = None;
    a.fixes = 0;
    a.tried_top = false;
    a.last_decision = 0;
    start_anim(1.0);
    SetTimer(a.host, T_WATCH, 30, None);
}

/// The folder is all the way open: put the real app on top of its thumbnail.
unsafe fn finish_open() {
    let a = app();
    let Some(i) = a.open else { return };
    let h = a.docks[i].hwnd;
    if h.is_null() || IsWindow(h) == 0 {
        return close_now(false);
    }
    put_in_place(i);
    zlog("opened", i);
    keep_app_on_top(i);
    if app().mode == Mode::Pinned {
        target::force_foreground(h);
    }
    SetTimer(app().host, T_SETTLE, 250, None);
}

unsafe fn put_in_place(i: usize) {
    let h = app().docks[i].hwnd;
    let r = inner_rect_screen(i);
    let (il, it, ir, ib) = target::frame_insets(h);
    let (w, hh) = rect_wh(&r);
    target::place(h, HWND_TOPMOST, r.left - il, r.top - it, w + il + ir, hh + it + ib, SWP_SHOWWINDOW);
    app().placed = Some(r);
}

/// Close the open folder (sliding unless `animate` is false). The app goes
/// back to waiting off screen; its thumbnail slides in with the folder.
unsafe fn close(animate: bool, refocus: bool) {
    let a = app();
    let Some(i) = a.open else { return };
    if a.mode == Mode::Hidden {
        if !animate && a.motion.running {
            a.motion.running = false;
            a.motion.p = 0.0;
            finish_close();
        }
        return;
    }
    crash::crumb(format!("close {}", a.docks[i].e.name));
    zlog(&format!("closing (animate={animate}, refocus={refocus})"), i);
    let a = app();
    a.mode = Mode::Hidden;
    a.placed = None;
    KillTimer(a.host, T_WATCH);
    KillTimer(a.host, T_SETTLE);
    let h = a.docks[i].hwnd;
    let alive = a.docks[i].alive();
    let fg = GetForegroundWindow();
    let had_focus = alive && !fg.is_null() && target::pid_of(fg) == a.docks[i].pid;
    if alive {
        // Remember a new size if the app was resized in its folder.
        let vr = target::visible_rect(h);
        let (vw, vh) = rect_wh(&vr);
        let d = &mut app().docks[i];
        if IsIconic(h) == 0 && (vw, vh) != d.inner && vw > 100 && vh > 100 {
            d.e.w = vw;
            d.e.h = vh;
            save_docked();
        }
        park(i);
    }
    let a = app();
    if had_focus && refocus {
        // Typing shouldn't keep going into an app that's off screen.
        let prev = a.prev_fg;
        let back = if !prev.is_null() && IsWindow(prev) != 0 && IsWindowVisible(prev) != 0 && target::pid_of(prev) != a.docks[i].pid {
            prev
        } else {
            GetShellWindow()
        };
        target::force_foreground(back);
    }
    let a = app();
    a.last_close = Instant::now();
    if animate && a.motion.p > 0.0 {
        if app().hl_tab.take().is_some() {
            start_hl();
        }
        start_anim(0.0);
    } else {
        a.motion.running = false;
        a.motion.p = 0.0;
        present_open();
        finish_close();
    }
}

unsafe fn close_now(refocus: bool) {
    close(false, refocus);
}

/// The close slide ended: hand over to the edge in the same instant.
unsafe fn finish_close() {
    let a = app();
    if a.open.is_none() {
        return;
    }
    let i = a.open.unwrap();
    a.open = None;
    if a.hl_tab.take().is_some() {
        start_hl();
    }
    // A resized app changes its folder (and maybe the stack).
    let size_changed = {
        let d = &a.docks[i];
        (d.e.w, d.e.h) != d.laid
    };
    if size_changed {
        layout();
    }
    paint_edge();
    let a = app();
    ShowWindow(a.panel, SW_HIDE);
    // (The tabs may have stepped back behind an app that won't stay on top.)
    SetWindowPos(a.edge_wnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    if a.thumb != 0 {
        DwmUnregisterThumbnail(a.thumb);
        a.thumb = 0;
    }
}

/// Hotkey / tray click / a second launch: toggle the last used app.
unsafe fn toggle() {
    let a = app();
    if a.open.is_some() && a.mode != Mode::Hidden {
        close(true, true);
    } else if let Some(i) = a.recent() {
        open(i, Mode::Pinned);
    } else {
        tray_menu(None);
    }
}

/// Is this one of our own windows?
unsafe fn is_ours(w: HWND) -> bool {
    !w.is_null() && target::pid_of(w) == GetCurrentProcessId()
}

/// Is the mouse over the open folder or something of its app (a popup, a menu)?
unsafe fn cursor_with_app() -> bool {
    let a = app();
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let mut r = a.panel_rect;
    if a.fade() {
        // (Its tab is on the edge, beside the app: that counts too.)
        if let Some(i) = a.open {
            let d = &a.docks[i];
            let tab = a.edge_box(a.closed_depth(), d.origin, d.origin + d.len);
            UnionRect(&mut r, &a.panel_rect.clone(), &tab);
        }
    }
    let slack = a.px(8);
    r.left -= slack;
    r.top -= slack;
    r.right += slack;
    r.bottom += slack;
    if PtInRect(&r, pt) != 0 {
        return true;
    }
    let Some(i) = a.open else { return false };
    let under = WindowFromPoint(pt);
    !under.is_null() && target::pid_of(GetAncestor(under, GA_ROOT)) == a.docks[i].pid
}

/// Is the mouse over one of AppTabs' own windows (the tabs, Settings, a menu)?
unsafe fn cursor_on_ours() -> bool {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let under = WindowFromPoint(pt);
    if under.is_null() {
        return false;
    }
    let root = GetAncestor(under, GA_ROOT);
    // (The taskbar counts too: clicking there is handled when focus moves.)
    is_ours(root) || matches!(target::class_name(root).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// Runs every 30 ms while a folder is open.
unsafe fn watch() {
    update_key_hook();
    let a = app();
    let Some(i) = a.open else {
        KillTimer(a.host, T_WATCH);
        return;
    };
    // A new press of any mouse button (it went down since the last check).
    let any_down = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|&k| (GetAsyncKeyState(k as i32) as u16 & 0x8000) != 0);
    let pressed = any_down && !a.was_down;
    a.was_down = any_down;
    if a.mode == Mode::Hidden || a.motion.running || a.in_menu {
        return;
    }
    if !a.docks[i].alive() {
        return close_now(false);
    }
    if let Some(t) = a.sizing {
        // (If Windows never says you let go, carry on after a while.)
        let held = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
        if held || t.elapsed().as_secs() < 3 {
            return;
        }
        a.sizing = None;
    }
    keep_app_on_top(i);
    let a = app();
    let mouse_down = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
    // Holding Esc for 3 seconds slides the app away (a quick press still
    // reaches the app as usual).
    if a.set.close_key == settings::CloseKey::HoldEsc && (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0 {
        let since = *a.esc_since.get_or_insert_with(Instant::now);
        if since.elapsed().as_millis() >= a.set.esc_secs as u128 * 1000 {
            a.esc_since = None;
            crash::crumb("closed by holding Esc".to_string());
            return close(true, true);
        }
    } else {
        a.esc_since = None;
    }
    // Hide when away: the mouse off the app for a while, and no typing.
    if a.set.away_hide_secs > 0 && a.mode != Mode::Hidden {
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        GetLastInputInfo(&mut li);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // (Input with the mouse standing still: a key, so you're typing.)
        let typed = li.dwTime != a.idle_input.0 && pt.x == a.idle_input.1.x && pt.y == a.idle_input.1.y;
        a.idle_input = (li.dwTime, pt);
        if mouse_down || cursor_with_app() || typed {
            a.idle_away = None;
        } else {
            let since = *a.idle_away.get_or_insert_with(Instant::now);
            if since.elapsed().as_secs() as i32 >= a.set.away_hide_secs {
                a.idle_away = None;
                crash::crumb("hidden: mouse away".to_string());
                return close(true, false);
            }
        }
    }
    match a.mode {
        Mode::Hover if a.set.hover_click_away => {
            // Stays while the mouse wanders; a click somewhere else closes it.
            if mouse_down && !cursor_with_app() {
                return close(true, false);
            }
        }
        Mode::Hover => {
            if mouse_down || cursor_with_app() {
                a.outside_since = None;
            } else {
                let since = *a.outside_since.get_or_insert_with(Instant::now);
                if since.elapsed().as_millis() as i32 >= a.set.close_delay {
                    return close(true, false);
                }
            }
        }
        Mode::Pinned => {
            let fg = GetForegroundWindow();
            if !fg.is_null() && !is_ours(fg) && target::pid_of(fg) != a.docks[i].pid {
                return close(true, false);
            }
            // A click somewhere else closes it too, even when that doesn't
            // move focus (the window clicked already had it, because the
            // app never quite got it).
            if pressed && !cursor_with_app() && !cursor_on_ours() {
                return close(true, false);
            }
        }
        Mode::Hidden => {}
    }
    // Something other than your hands moved it (the app itself, a snap
    // shortcut): put it back, twice at most, never fighting it.
    if let Some(want) = app().placed {
        if mouse_down {
            return;
        }
        let h = app().docks[i].hwnd;
        if IsIconic(h) != 0 {
            return;
        }
        let now = target::visible_rect(h);
        if same_rect(&now, &want) || app().fixes >= 2 {
            return;
        }
        app().fixes += 1;
        put_in_place(i);
    }
}

/// You let go after resizing (or moving) the open app. Keep the new size,
/// shrunk to what fits on screen, and open the tab again the normal way, so
/// the window, its picture and the folder all match.
/// Watches for a docked app that has stopped responding, and writes down
/// what AppTabs did just before (hang.log in the settings folder), once per
/// hang. Only reads: it never touches the app.
/// Glass tabs with automatic name colour: look at the screen just beside
/// each tab (outside AppTabs' own windows) and use dark names where it's
/// light, light names where it's dark. A few pixels every 2 seconds.
unsafe fn glass_text_check() {
    let a = app();
    if !(a.set.glass && a.set.floating && a.set.glass_text == 0 && a.edge_shown) || a.docks.is_empty() {
        return;
    }
    let r = a.edge_rect;
    let a0 = a.docks.iter().map(|d| d.origin).min().unwrap_or(0);
    let gap = a.px(6);
    // Where to look, per tab; the looking (slow screen reads) is done on the
    // worker, and the answer comes back as WM_GLASS_READ.
    let spots: Vec<(isize, [(i32, i32); 3])> = a
        .docks
        .iter()
        .map(|d| {
            let at = |t: f32| {
                let along = d.origin - a0 + (d.len as f32 * t) as i32;
                match a.set.edge {
                    Edge::Left => (r.right + gap, r.top + along),
                    Edge::Right => (r.left - gap, r.top + along),
                    Edge::Top => (r.left + along, r.bottom + gap),
                    Edge::Bottom => (r.left + along, r.top - gap),
                }
            };
            (d.hwnd as isize, [at(0.25), at(0.5), at(0.75)])
        })
        .collect();
    let host = a.host as isize;
    worker::run(0, move || unsafe {
        let dc = GetDC(null_mut());
        if dc.is_null() {
            return;
        }
        let mut out = Vec::with_capacity(spots.len());
        for (key, pts) in spots {
            let (mut lum, mut n) = (0.0f32, 0);
            for (x, y) in pts {
                let c = GetPixel(dc, x, y);
                if c == u32::MAX {
                    continue; // (CLR_INVALID: off screen)
                }
                let (rr, gg, bb) = ((c & 255) as f32, ((c >> 8) & 255) as f32, ((c >> 16) & 255) as f32);
                lum += (0.2126 * rr + 0.7152 * gg + 0.0722 * bb) / 255.0;
                n += 1;
            }
            if n > 0 {
                out.push((key, lum / n as f32));
            }
        }
        ReleaseDC(null_mut(), dc);
        *GLASS_READ.lock().unwrap() = out;
        PostMessageW(host as HWND, WM_GLASS_READ, 0, 0);
    });
}

/// The worker's last look beside each glass tab: (window, brightness 0–1).
static GLASS_READ: std::sync::Mutex<Vec<(isize, f32)>> = std::sync::Mutex::new(Vec::new());

/// Light or dark names for glass tabs, from the worker's look.
unsafe fn glass_text_apply() {
    let read = std::mem::take(&mut *GLASS_READ.lock().unwrap());
    let mut changed = false;
    for d in app().docks.iter_mut() {
        let Some(&(_, lum)) = read.iter().find(|(k, _)| *k == d.hwnd as isize) else { continue };
        // (A little hysteresis, so it doesn't flicker on in-between colours.)
        let dark = if d.dark_text { lum > 0.52 } else { lum > 0.62 };
        if dark != d.dark_text {
            d.dark_text = dark;
            changed = true;
        }
    }
    if changed {
        let a = app();
        let (k, tc) = (a.k, text_ctx());
        for d in app().docks.iter_mut() {
            make_label(d, &tc, k);
        }
        paint_edge();
    }
}

/// Start (or keep going) the highlighted tab sliding to where it should be.
unsafe fn start_hl() {
    let a = app();
    a.hl_last = Some(Instant::now());
    SetTimer(a.host, T_HL, 15, None);
    hl_tick();
}

/// One frame: each tab's push-out moves toward its target (about 160 ms
/// end to end), then the tabs are redrawn.
unsafe fn hl_tick() {
    let a = app();
    let now = Instant::now();
    let dt = a.hl_last.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(0.0).min(0.05);
    a.hl_last = Some(now);
    let step = dt / 0.16;
    let target = a.hl_tab;
    let mut moving = false;
    for (i, d) in a.docks.iter_mut().enumerate() {
        let want = if Some(i) == target { 1.0 } else { 0.0 };
        if d.hl_t < want {
            d.hl_t = (d.hl_t + step).min(want);
        } else if d.hl_t > want {
            d.hl_t = (d.hl_t - step).max(want);
        }
        moving |= d.hl_t != want;
    }
    paint_edge();
    if !moving {
        KillTimer(app().host, T_HL);
        app().hl_last = None;
    }
}

unsafe fn hang_check() {
    thread_local! {
        static HUNG: std::cell::RefCell<Vec<isize>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let a = app();
    for (i, d) in a.docks.iter().enumerate() {
        if !d.alive() {
            continue;
        }
        let key = d.hwnd as isize;
        let hung = IsHungAppWindow(d.hwnd) != 0;
        let known = HUNG.with(|h| h.borrow().contains(&key));
        if hung && !known {
            HUNG.with(|h| h.borrow_mut().push(key));
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(settings::dir().join("hang.log")) {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs()).unwrap_or(0);
                let _ = writeln!(
                    f,
                    "\n== {} stopped responding (unix time {t}) | open tab: {:?} mode {:?} | it is open: {} | fade {} fixed {} | taskbar hidden {} alt-tab hidden {}",
                    d.e.name,
                    a.open.map(|o| a.docks[o].e.name.clone()),
                    a.mode,
                    a.open == Some(i),
                    a.fade(),
                    a.fixed(),
                    a.set.hide_taskbar,
                    a.set.hide_alttab
                );
                for c in crash::recent() {
                    let _ = writeln!(f, "   {c}");
                }
            }
        } else if !hung && known {
            HUNG.with(|h| h.borrow_mut().retain(|&k| k != key));
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(settings::dir().join("hang.log")) {
                let _ = writeln!(f, "-- {} is responding again", d.e.name);
            }
        }
    }
}

unsafe fn resized(i: usize) {
    let h = app().docks[i].hwnd;
    if IsIconic(h) != 0 || IsZoomed(h) != 0 {
        return;
    }
    let now = target::visible_rect(h);
    let (w, hh) = rect_wh(&now);
    if app().set.fixed_area {
        // Fixed spot. Resized: that size is this app's, remembered. Moved:
        // the spot moves, for every app.
        if w < 100 || hh < 100 {
            return put_in_place(i);
        }
        if (w, hh) != app().docks[i].inner {
            let d = &mut app().docks[i];
            d.e.w = w;
            d.e.h = hh;
            save_docked();
            crash::crumb(format!("{} resized to {w}x{hh} (its own size)", d.e.name));
        } else {
            let wk = app().work;
            app().set.area = (now.left - wk.left, now.top - wk.top, w, hh);
            let _ = std::fs::write(settings::settings_path(), settings::to_text(&app().set));
            crash::crumb(format!("fixed spot moved to {},{}", now.left, now.top));
        }
        close_now(false);
        layout();
        paint_edge();
        park(i);
        open(i, Mode::Pinned);
        return;
    }
    let old = app().docks[i].inner;
    if (w, hh) == old || w < 100 || hh < 100 {
        // Only moved: back into its folder.
        crash::crumb(format!("moved {} by hand", app().docks[i].e.name));
        put_in_place(i);
        return;
    }
    crash::crumb(format!("resized {} to {w}x{hh}", app().docks[i].e.name));
    close_now(false);
    {
        let d = &mut app().docks[i];
        d.e.w = w;
        d.e.h = hh;
    }
    // Remember the size you dragged it to, exactly. (If it's too big for
    // this screen it's shown as big as fits, and gets its full size back on
    // a bigger one.)
    save_docked();
    layout();
    paint_edge();
    park(i);
    open(i, Mode::Pinned);
}

/// Shortly after opening: take the app's colour from the screen (the most
/// faithful reading, now it's on top) and repaint the folder if it changed.
unsafe fn settle() {
    KillTimer(app().host, T_SETTLE);
    let a = app();
    let Some(i) = a.open else { return };
    let Some(r) = a.placed else { return };
    if a.mode == Mode::Hidden {
        return;
    }
    let Some(c) = target::sample_on_screen(r) else { return };
    if app().docks[i].e.color == Some(c) {
        return;
    }
    set_color(i, c);
    prepare_open(i);
    present_open();
}

/// Launch a group: every app in it that isn't running starts, and docks
/// into its tab (waiting there, not opened) as soon as its window shows.
unsafe fn launch_group(g: usize) {
    let Some(group) = app().groups.get(g).cloned() else { return };
    crash::crumb(format!("launch group {}", group.name));
    for exe in &group.members {
        let Some(i) = app().docks.iter().position(|d| target::same_path(&d.e.exe, exe)) else { continue };
        if app().docks[i].alive() || find_and_adopt(i) || app().quiet.iter().any(|q| q.0 == i) {
            continue;
        }
        target::launch(exe);
        app().quiet.push((i, Instant::now()));
    }
    if !app().quiet.is_empty() {
        SetTimer(app().host, T_LAUNCH, 400, None);
    }
}

/// Group-launched apps whose windows are up now: dock them quietly.
unsafe fn poll_quiet() {
    let mut keep = Vec::new();
    for (i, since) in std::mem::take(&mut app().quiet) {
        if i >= app().docks.len() || app().docks[i].alive() || since.elapsed().as_secs() > 45 {
            continue;
        }
        let e = &app().docks[i].e;
        match target::find(&e.exe, &e.class) {
            Some(h) if IsWindowVisible(h) != 0 => {
                adopt(i, h);
                settings_ui::invalidate();
            }
            _ => keep.push((i, since)),
        }
    }
    app().quiet = keep;
}

/// A started app is up: dock and open its window.
unsafe fn poll_launch() {
    poll_quiet();
    let a = app();
    let Some((i, since)) = a.pending_launch else {
        if a.quiet.is_empty() {
            KillTimer(a.host, T_LAUNCH);
        }
        return;
    };
    if i >= a.docks.len() || since.elapsed().as_secs() > 30 {
        a.pending_launch = None;
        if a.quiet.is_empty() {
            KillTimer(a.host, T_LAUNCH);
        }
        return;
    }
    let e = &a.docks[i].e;
    if let Some(h) = target::find(&e.exe, &e.class) {
        if IsWindowVisible(h) != 0 {
            a.pending_launch = None;
            if a.quiet.is_empty() {
                KillTimer(a.host, T_LAUNCH);
            }
            adopt(i, h);
            open(i, Mode::Pinned);
        }
    }
}

/// Docked apps that got minimized go back to waiting off screen (still on
/// the taskbar, so a click there opens the folder).
unsafe fn unminimize() {
    KillTimer(app().host, T_UNMIN);
    for i in 0..app().docks.len() {
        let d = &app().docks[i];
        if d.alive() && IsIconic(d.hwnd) != 0 && app().open != Some(i) {
            park(i);
        }
    }
}

// ------------------------------------------------------ system events ----

/// Focus, minimize and window show/hide/destroy events from every app. Only
/// a few compare equal to a docked window; everything else returns at once.
unsafe extern "system" fn on_event(_hook: HWINEVENTHOOK, event: u32, h: HWND, obj: i32, child: i32, _thread: u32, _time: u32) {
    if event == 0x0014 || event == 0x0015 {
        ALT_TAB_AT.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
        return;
    }
    if !ready() || h.is_null() {
        return;
    }
    // Something moved, opened, closed or changed focus: recheck what covers
    // the tabs (at the next mouse check).
    app().covered_dirty = true;
    match event {
        EVENT_SYSTEM_FOREGROUND => on_foreground(h),
        EVENT_SYSTEM_MOVESIZESTART => {
            if let Some(i) = app().open {
                if app().docks[i].hwnd == h {
                    // You're dragging the open app's edge or title bar: hands
                    // off until you let go.
                    app().sizing = Some(Instant::now());
                }
            }
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            if app().sizing.take().is_some() {
                if let Some(i) = app().open {
                    if app().docks[i].hwnd == h {
                        resized(i);
                    }
                }
            }
        }
        EVENT_OBJECT_LOCATIONCHANGE if obj == OBJID_WINDOW && child == 0 => {
            if h == GetForegroundWindow() {
                SetTimer(app().host, T_EDGE, 120, None);
            }
        }
        EVENT_SYSTEM_MINIMIZESTART => {
            let a = app();
            if let Some(i) = a.docks.iter().position(|d| d.hwnd == h) {
                if a.open == Some(i) && a.mode != Mode::Hidden {
                    // The app's minimize button while it's open: don't send it
                    // to the taskbar, just slide the tab closed. Put it back
                    // in place first so the slide shows the app, not a blank.
                    // (Asked, not waited for: the app restores itself as soon
                    // as it can, then moves; both go to it in this order.)
                    ShowWindowAsync(h, SW_SHOWNOACTIVATE);
                    put_in_place(i);
                    close(true, true);
                    return;
                }
                if a.open == Some(i) {
                    close_now(false);
                }
                SetTimer(app().host, T_UNMIN, 350, None);
            }
        }
        EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE if obj == OBJID_WINDOW && child == 0 => {
            let a = app();
            if let Some(i) = a.docks.iter().position(|d| d.hwnd == h) {
                if a.open == Some(i) && a.mode != Mode::Hidden {
                    close_now(false);
                }
                if event == EVENT_OBJECT_DESTROY {
                    app().docks[i].hwnd = null_mut();
                    // A free app that closes docks normally next time.
                    if std::mem::take(&mut app().docks[i].e.free) {
                        save_docked();
                    }
            recolor(i);
                    settings_ui::invalidate();
                }
            }
        }
        EVENT_OBJECT_SHOW if obj == OBJID_WINDOW && child == 0 => {
            // A docked app that wasn't running just opened its window: take it.
            // Also when the window it holds has gone hidden for good: apps
            // like Discord show a small updater window first, hide it, then
            // open the real one.
            let a = app();
            // Only a real app window (titled, not a tool or helper window)
            // replaces a hidden one: music players hide to the tray while
            // their background windows come and go.
            let real = target::is_app_window(h);
            let lost = |d: &Dock| !d.alive() || (real && d.hwnd != h && IsWindowVisible(d.hwnd) == 0);
            if !a.docks.iter().any(|d| lost(d)) {
                return;
            }
            if !GetWindow(h, GW_OWNER).is_null() || GetAncestor(h, GA_ROOT) != h || a.docks.iter().any(|d| d.hwnd == h) {
                return;
            }
            let class = target::class_name(h);
            let cands: Vec<usize> = (0..a.docks.len()).filter(|&i| lost(&a.docks[i]) && a.docks[i].e.class == class).collect();
            if cands.is_empty() {
                return;
            }
            let exe = target::exe_of(h);
            if let Some(&i) = cands.iter().find(|&&i| target::same_path(&app().docks[i].e.exe, &exe)) {
                if app().pending_launch.map(|p| p.0) == Some(i) {
                    return; // poll_launch opens it
                }
                if let Some(best) = target::find(&exe, &class) {
                    if best == h {
                        adopt(i, h);
                        settings_ui::invalidate();
                        // Started by a group launch: just dock it, don't open it.
                        let quiet = app().quiet.iter().position(|q| q.0 == i);
                        if let Some(n) = quiet {
                            app().quiet.remove(n);
                        } else {
                            open(i, Mode::Pinned);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

unsafe fn on_foreground(h: HWND) {
    let a = app();
    SetTimer(a.host, T_EDGE, 250, None); // re-check fullscreen
    watch_focused_app(h);
    // An app with a badge came to the front: you've seen it.
    let pid = target::pid_of(h);
    if let Some(i) = app().docks.iter().position(|d| d.alive() && d.pid == pid) {
        notify::seen(i);
    }
    let a = app();
    let prev_class = std::mem::replace(&mut a.prev_fg_class, target::class_name(h));
    let prev_win = LAST_FG.swap(h as isize, std::sync::atomic::Ordering::Relaxed) as HWND;
    if is_ours(h) || a.in_menu {
        return;
    }
    let pid = target::pid_of(h);
    if let Some(i) = a.open {
        if a.mode != Mode::Hidden {
            if pid == a.docks[i].pid {
                // Clicked into the app: it stays until focus goes elsewhere.
                a.mode = Mode::Pinned;
                return;
            }
            if a.mode == Mode::Pinned || a.set.hover_click_away {
                close(true, false);
            }
        }
    }
    // A docked app came to the front. Open its folder only if you asked for
    // it (taskbar, Alt+Tab, its tray icon, Start or search). If Windows just
    // passed focus to it by itself, pass focus on to a window you can see.
    let a = app();
    if let Some(i) = a.docks.iter().position(|d| d.hwnd == h) {
        if a.open != Some(i) || a.mode == Mode::Hidden {
            // Switched to it from a window that's still there (Alt+Tab
            // on Windows 11 sends no other signal). When Windows passes
            // focus on by itself, the window before was closed, hidden or
            // minimized.
            let switched = a.set.open_on_alttab
                && !prev_win.is_null()
                && prev_win != h
                && !is_ours(prev_win)
                && IsWindow(prev_win) != 0
                && IsWindowVisible(prev_win) != 0
                && IsIconic(prev_win) == 0;
            let yes = switched || asked_for(&prev_class);
            if yes {
                open(i, Mode::Pinned);
            } else {
                crash::crumb(format!("ignored focus to {} (from {prev_class})", a.docks[i].e.name));
                target::force_foreground(visible_window_below(h));
            }
        }
    }
}

/// Follow the focused app's window moves and resizes, so a video or game
/// going fullscreen inside the same window (F11, a player's fullscreen
/// button) hides the tabs too. Hooked to that one app only, so it costs
/// nothing while other things move.
unsafe fn watch_focused_app(h: HWND) {
    static HOOK: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());
    let old = HOOK.swap(null_mut(), Ordering::Relaxed);
    if !old.is_null() {
        UnhookWinEvent(old as HWINEVENTHOOK);
    }
    if h.is_null() || is_ours(h) || !app().set.hide_fullscreen {
        return;
    }
    let mut pid = 0u32;
    let thread = GetWindowThreadProcessId(h, &mut pid);
    if thread == 0 {
        return;
    }
    let hook = SetWinEventHook(
        EVENT_OBJECT_LOCATIONCHANGE,
        EVENT_OBJECT_LOCATIONCHANGE,
        null_mut(),
        Some(on_event),
        pid,
        thread,
        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
    );
    HOOK.store(hook as *mut core::ffi::c_void, Ordering::Relaxed);
}

/// Did the person bring a window forward on purpose? True when focus came
/// from the taskbar, the Alt+Tab switcher, the tray, Start or search, or the
/// mouse is on the taskbar, or Alt is held.
fn now_ms() -> u64 {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// The window that last came to the front.
static LAST_FG: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

static ALT_TAB_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

unsafe fn asked_for(prev_class: &str) -> bool {
    let t = ALT_TAB_AT.load(std::sync::atomic::Ordering::Relaxed);
    let alt_tabbed = t != 0 && now_ms().saturating_sub(t) < 1500;
    if alt_tabbed || prev_class == "MultitaskingViewFrame" || prev_class == "TaskSwitcherWnd" || prev_class == "XamlExplorerHostIslandWindow" {
        return app().set.open_on_alttab;
    }
    const SHELL: [&str; 10] = [
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "XamlExplorerHostIslandWindow",
        "MultitaskingViewFrame",
        "TaskSwitcherWnd",
        "TaskListThumbnailWnd",
        "NotifyIconOverflowWindow",
        "TopLevelWindowForOverflowXamlIsland",
        "Windows.UI.Core.CoreWindow",
        "ForegroundStaging",
    ];
    if SHELL.contains(&prev_class) {
        return true;
    }
    if GetAsyncKeyState(VK_MENU as i32) < 0 {
        return true;
    }
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let under = WindowFromPoint(pt);
    !under.is_null() && matches!(target::class_name(GetAncestor(under, GA_ROOT)).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// The first ordinary on-screen app window behind `h` (not a docked one
/// waiting off screen), or the desktop.
unsafe fn visible_window_below(h: HWND) -> HWND {
    let docked: Vec<HWND> = app().docks.iter().map(|d| d.hwnd).collect();
    let mons = monitors();
    let mut w = GetWindow(GetTopWindow(null_mut()), GW_HWNDFIRST);
    while !w.is_null() {
        if w != h && !docked.contains(&w) && !is_ours(w) && target::is_app_window(w) && IsIconic(w) == 0 {
            let r = target::window_rect(w);
            let on_screen = mons.iter().any(|(m, _, _, _)| {
                let mut out: RECT = zeroed();
                IntersectRect(&mut out, m, &r) != 0
            });
            if on_screen {
                return w;
            }
        }
        w = GetWindow(w, GW_HWNDNEXT);
    }
    GetShellWindow()
}

/// True only for real fullscreen apps (games, F11 views, presentations).
/// Only counts when it's on the tabs' own display, and only while "Hide tabs
/// over fullscreen apps" is on.
unsafe fn fullscreen_app_active() -> bool {
    let a = app();
    if !a.set.hide_fullscreen {
        return false;
    }
    let fg = GetForegroundWindow();
    if fg.is_null() || is_ours(fg) || (!a.hmon.is_null() && MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) != a.hmon) {
        return false;
    }
    // (Windows' own "busy" signal also fires with no fullscreen app at all,
    // so only a focused window that really fills its display counts.)
    if (GetWindowLongW(fg, GWL_STYLE) as u32 & WS_CAPTION) == WS_CAPTION {
        return false;
    }
    if matches!(target::class_name(fg).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
        return false;
    }
    let r = target::window_rect(fg);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi);
    let m = mi.rcMonitor;
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

/// Docked apps' taskbar buttons: hidden or shown, per the setting.
/// Docked apps in or out of Alt+Tab, per the setting. Only while their tab
/// is closed (they wait off screen, so the instant hide/show is invisible).
unsafe fn sync_alttab() {
    let want = app().set.hide_taskbar && app().set.hide_alttab;
    for i in 0..app().docks.len() {
        let a = app();
        let d = &a.docks[i];
        if !d.alive() || a.open == Some(i) || IsWindowVisible(d.hwnd) == 0 {
            continue;
        }
        let h = d.hwnd;
        let key = h as isize;
        if want && !d.e.free {
            if !target::is_tool_window(h) {
                let before = target::set_tool_window(h, None);
                app().tool_orig.entry(key).or_insert(before);
            }
        } else if let Some(orig) = app().tool_orig.remove(&key) {
            target::set_tool_window(h, Some(orig));
        }
    }
}

/// Put a released window's own style back (if AppTabs changed it).
pub(crate) unsafe fn restore_tool_window(h: HWND) {
    if let Some(orig) = app().tool_orig.remove(&(h as isize)) {
        target::set_tool_window(h, Some(orig));
    }
}

unsafe fn sync_taskbar() {
    use std::sync::atomic::AtomicBool;
    static WAS_HIDDEN: AtomicBool = AtomicBool::new(false);
    let hide = app().set.hide_taskbar;
    // Buttons only come back when the option is switched off, not on every
    // settings change.
    let was = WAS_HIDDEN.swap(hide, Ordering::Relaxed);
    if !hide && !was {
        return;
    }
    for i in 0..app().docks.len() {
        let d = &app().docks[i];
        if d.alive() {
            target::taskbar_button(d.hwnd, !hide || d.e.free);
        }
    }
}

/// Is the app you're using maximized on the tabs' display (and that option on)?
unsafe fn maximized_app_active() -> bool {
    let a = app();
    if !a.set.hide_maximized {
        return false;
    }
    let fg = GetForegroundWindow();
    if fg.is_null() || is_ours(fg) || IsZoomed(fg) == 0 {
        return false;
    }
    a.hmon.is_null() || MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) == a.hmon
}

// --------------------------------------------------------------- menus ----

fn menu_add(m: HMENU, id: usize, text: &str, checked: bool, enabled: bool) {
    let t = wide(text);
    let flags = MF_STRING | if checked { MF_CHECKED } else { 0 } | if enabled { 0 } else { MF_GRAYED };
    unsafe { AppendMenuW(m, flags, id, t.as_ptr()) };
}

fn menu_sep(m: HMENU) {
    unsafe { AppendMenuW(m, MF_SEPARATOR, 0, null()) };
}

fn menu_sub(m: HMENU, sub: HMENU, text: &str) {
    let t = wide(text);
    unsafe { AppendMenuW(m, MF_POPUP, sub as usize, t.as_ptr()) };
}

unsafe fn run_menu(m: HMENU) -> usize {
    let a = app();
    a.in_menu = true;
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(a.host);
    let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, 0, a.host, null()) as usize;
    PostMessageW(a.host, WM_NULL, 0, 0);
    DestroyMenu(m);
    let a = app();
    a.in_menu = false;
    // The menu took focus; give it back to an open app.
    if let (Some(i), Mode::Pinned) = (a.open, a.mode) {
        if cmd == 0 {
            target::force_foreground(a.docks[i].hwnd);
        }
    }
    cmd
}

const CMD_OPEN: usize = 1;
const CMD_UNDOCK_THIS: usize = 2;
const CMD_STARTUP: usize = 3;
const CMD_SETTINGS: usize = 4;
const CMD_QUIT: usize = 5;
const CMD_FULLSCREEN: usize = 6;
const CMD_BEHIND: usize = 7;
const CMD_IDLE: usize = 8;
const CMD_RESCUE: usize = 9;
const CMD_MAXIMIZED: usize = 10;
const CMD_END_THIS: usize = 60;
const CMD_FREE_THIS: usize = 61;
const CMD_UPDATE: usize = 62;
const CMD_OPEN_BY: usize = 40; // + 0..2
const CMD_EDGE: usize = 10; // + 0..3
const CMD_MONITOR: usize = 20; // + 0..16
const CMD_DOCK: usize = 1000; // + window index
const CMD_UNDOCK: usize = 2000; // + dock index
const CMD_GROUP: usize = 3000; // + group index

/// The tray menu, and the right-click menu on a tab (`on` = that dock).
unsafe fn tray_menu(on: Option<usize>) {
    let m = CreatePopupMenu();
    if let Some((v, _)) = update::FOUND.lock().ok().and_then(|f| f.clone()) {
        menu_add(m, CMD_UPDATE, &format!("Update to {v}"), false, true);
        menu_sep(m);
    }
    if let Some(i) = on {
        let name = app().docks[i].e.name.clone();
        menu_add(m, CMD_OPEN, &format!("Open {}", name.replace('&', "&&")), false, true);
        menu_add(m, CMD_UNDOCK_THIS, "Undock", false, true);
        let free = app().docks[i].e.free;
        menu_add(m, CMD_FREE_THIS, if free { "Dock again" } else { "Set free for now" }, false, free || app().docks[i].alive());
        menu_add(m, CMD_END_THIS, "End process", false, app().docks[i].alive());
        menu_sep(m);
    }
    let (dm, wins) = dock_submenu();
    menu_sub(m, dm, "Dock a window");
    // (On a tab, Undock above is for that tab: no list of every app.)
    if on.is_none() && !app().docks.is_empty() {
        menu_sub(m, undock_submenu(), "Undock");
    }
    if !app().groups.is_empty() {
        let gm = CreatePopupMenu();
        for (n, g) in app().groups.iter().enumerate().take(64) {
            let hk = settings::parse_hotkey(&g.hotkey).map(|_| format!("\t{}", g.hotkey)).unwrap_or_default();
            menu_add(gm, CMD_GROUP + n, &format!("{}{}", g.name.replace('&', "&&"), hk), false, true);
        }
        menu_sub(m, gm, "Launch group");
    }
    menu_sep(m);
    // Quick options: everyday switches, one level down.
    let q = CreatePopupMenu();
    let s = app().set.clone();
    let em = CreatePopupMenu();
    for (n, e) in Edge::ALL.iter().enumerate() {
        let label = match e {
            Edge::Left => "Left",
            Edge::Right => "Right",
            Edge::Top => "Top",
            Edge::Bottom => "Bottom",
        };
        menu_add(em, CMD_EDGE + n, label, s.edge == *e, true);
    }
    menu_sub(q, em, "Screen edge");
    let mons = monitors();
    if mons.len() > 1 {
        let mm = CreatePopupMenu();
        menu_add(mm, CMD_MONITOR, "Main display", s.monitor == 0, true);
        for n in 0..mons.len().min(16) {
            menu_add(mm, CMD_MONITOR + 1 + n, &format!("Display {}", n + 1), s.monitor == n as i32 + 1, true);
        }
        menu_sub(q, mm, "Display");
    }
    let om = CreatePopupMenu();
    for (n, (o, label)) in [(settings::OpenBy::Hover, "Hover"), (settings::OpenBy::Click, "Click"), (settings::OpenBy::Both, "Hover or click")].iter().enumerate() {
        menu_add(om, CMD_OPEN_BY + n, label, s.open_by == *o, true);
    }
    menu_sub(q, om, "Open tabs by");
    menu_sep(q);
    menu_add(q, CMD_IDLE, "Fade when idle", s.idle_fade, true);
    menu_add(q, CMD_BEHIND, "Fade under windows", s.tabs_behind, true);
    menu_add(q, CMD_FULLSCREEN, "Hide over fullscreen", s.hide_fullscreen, true);
    menu_add(q, CMD_MAXIMIZED, "Hide over maximized", s.hide_maximized, true);
    menu_sep(q);
    menu_add(q, CMD_RESCUE, "Bring back off-screen windows", false, true);
    menu_sub(m, q, "Quick options");
    menu_add(m, CMD_SETTINGS, "Settings…", false, true);
    menu_sep(m);
    menu_add(m, CMD_QUIT, "Quit", false, true);

    let cmd = run_menu(m);
    crash::crumb(format!("menu: command {cmd}"));
    match cmd {
        0 => {}
        CMD_OPEN => {
            if let Some(i) = on {
                // (Choosing Open from the menu is deliberate: it may start the app.)
                app().launch_ok = true;
                open(i, Mode::Pinned);
            }
        }
        CMD_UNDOCK_THIS => {
            if let Some(i) = on {
                undock(i);
            }
        }
        CMD_FREE_THIS => {
            if let Some(i) = on {
                if app().docks[i].e.free {
                    dock_again(i);
                } else {
                    set_free(i);
                }
            }
        }
        CMD_END_THIS => {
            if let Some(i) = on {
                end_app(i);
            }
        }
        CMD_STARTUP => set_startup(!startup_enabled()),
        c if (CMD_OPEN_BY..CMD_OPEN_BY + 3).contains(&c) => {
            app().set.open_by = settings::OpenBy::ALL[c - CMD_OPEN_BY];
            save_settings();
            settings_ui::reload_values();
        }
        CMD_RESCUE => {
            rescue(true);
        }
        CMD_IDLE => {
            let a = app();
            a.set.idle_fade = !a.set.idle_fade;
            save_settings();
            apply_settings();
            settings_ui::reload_values();
        }
        CMD_BEHIND => {
            let a = app();
            a.set.tabs_behind = !a.set.tabs_behind;
            save_settings();
            apply_settings();
            settings_ui::reload_values();
        }
        CMD_FULLSCREEN => {
            let a = app();
            a.set.hide_fullscreen = !a.set.hide_fullscreen;
            save_settings();
            apply_settings();
            watch_focused_app(GetForegroundWindow());
            settings_ui::reload_values();
        }
        CMD_MAXIMIZED => {
            let a = app();
            a.set.hide_maximized = !a.set.hide_maximized;
            save_settings();
            apply_settings();
            settings_ui::reload_values();
        }
        CMD_SETTINGS => settings_ui::open(),
        CMD_UPDATE => update::install(app().host as isize, WM_UPDATE_READY, WM_UPDATE_FAILED),
        CMD_QUIT => {
            DestroyWindow(app().host);
        }
        c if (CMD_EDGE..CMD_EDGE + 4).contains(&c) => {
            app().set.edge = Edge::ALL[c - CMD_EDGE];
            save_settings();
            apply_settings();
            settings_ui::reload_values();
        }
        c if (CMD_MONITOR..CMD_MONITOR + 17).contains(&c) => {
            app().set.monitor = (c - CMD_MONITOR) as i32;
            save_settings();
            apply_settings();
            settings_ui::reload_values();
        }
        c if (CMD_GROUP..CMD_GROUP + 64).contains(&c) => launch_group(c - CMD_GROUP),
        c => pick_dock_or_undock(c, &wins),
    }
}

/// "Dock a window": every open app window, newest first.
unsafe fn dock_submenu() -> (HMENU, Vec<(HWND, String, String)>) {
    let skip: Vec<HWND> = app().docks.iter().map(|d| d.hwnd).collect();
    let wins = target::dockable(GetCurrentProcessId(), &skip);
    let dm = CreatePopupMenu();
    if wins.is_empty() {
        menu_add(dm, 0, "No open windows to dock", false, false);
    }
    for (n, (_, title, exe)) in wins.iter().enumerate().take(30) {
        let prog = std::path::Path::new(exe).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let mut t: String = title.chars().take(50).collect();
        if title.chars().count() > 50 {
            t.push('…');
        }
        menu_add(dm, CMD_DOCK + n, &format!("{}\t{}", t.replace('&', "&&"), prog.replace('&', "&&")), false, true);
    }
    (dm, wins)
}

unsafe fn undock_submenu() -> HMENU {
    let um = CreatePopupMenu();
    if app().docks.is_empty() {
        menu_add(um, 0, "No docked apps", false, false);
    }
    for (n, d) in app().docks.iter().enumerate() {
        menu_add(um, CMD_UNDOCK + n, &d.e.name.replace('&', "&&"), false, true);
    }
    um
}

unsafe fn pick_dock_or_undock(c: usize, wins: &[(HWND, String, String)]) {
    if (CMD_DOCK..CMD_DOCK + 30).contains(&c) {
        if let Some((h, _, _)) = wins.get(c - CMD_DOCK) {
            if IsWindow(*h) != 0 {
                dock_window(*h);
            }
        }
    } else if (CMD_UNDOCK..CMD_UNDOCK + 1000).contains(&c) {
        undock(c - CMD_UNDOCK);
    }
}

/// Settings' "Preview": the last used app peeks out, then slides back once
/// the mouse is away (it's on the Preview button), showing both directions.
unsafe fn preview() {
    let a = app();
    let Some(i) = a.recent() else { return };
    if a.open.is_some() {
        close_now(false);
    }
    a.last_close = Instant::now() - std::time::Duration::from_secs(5);
    open(i, Mode::Hover);
}

// ---------------------------------------------------------------- tray ----

unsafe fn tray(add: bool) {
    let a = app();
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = a.host;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = a.app_icon;
    let tip: Vec<u16> = concat!("AppTabs ", env!("CARGO_PKG_VERSION")).encode_utf16().collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &nid);
}

// ------------------------------------------------------------- startup ----

fn startup_enabled() -> bool {
    unsafe {
        let (key, name) = (wide(RUN_KEY), wide(RUN_VALUE));
        let mut hk: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_READ, &mut hk) != 0 {
            return false;
        }
        let ok = RegQueryValueExW(hk, name.as_ptr(), null(), null_mut(), null_mut(), null_mut()) == 0;
        RegCloseKey(hk);
        ok
    }
}

/// "Start with Windows" was set up under the old name: move it to AppTabs.
fn migrate_startup() {
    unsafe {
        let (key, old) = (wide(RUN_KEY), wide("AppDock"));
        let mut hk: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_READ | KEY_SET_VALUE, &mut hk) != 0 {
            return;
        }
        let had = RegQueryValueExW(hk, old.as_ptr(), null(), null_mut(), null_mut(), null_mut()) == 0;
        if had {
            RegDeleteValueW(hk, old.as_ptr());
        }
        RegCloseKey(hk);
        if had {
            set_startup(true);
        }
    }
}

fn set_startup(on: bool) {
    unsafe {
        let (key, name) = (wide(RUN_KEY), wide(RUN_VALUE));
        let mut hk: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_SET_VALUE, &mut hk) != 0 {
            return;
        }
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let v = wide(&format!("\"{}\"", exe.display()));
                RegSetValueExW(hk, name.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32);
            }
        } else {
            RegDeleteValueW(hk, name.as_ptr());
        }
        RegCloseKey(hk);
    }
}

// ----------------------------------------------------- window procedures ----

unsafe extern "system" fn host_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if !ready() {
        return DefWindowProcW(h, msg, wp, lp);
    }
    if msg != 0 && msg == app().shell_msg && ready() {
        notify::on_shell(wp as usize, lp as HWND);
        return 0;
    }
    match msg {
        WM_TRAY => {
            match loword(lp as usize) {
                WM_LBUTTONUP => toggle(),
                WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(None),
                _ => {}
            }
            0
        }
        WM_DOUBLE_TAP => {
            if app().open.is_some() {
                crash::crumb("closed by a double-tap".to_string());
                close(true, true);
            }
            0
        }
        WM_GLASS_READ => {
            glass_text_apply();
            0
        }
        WM_COLOR_READ => {
            let h = wp as HWND;
            if let Some(i) = app().docks.iter().position(|d| d.hwnd == h && d.e.color.is_none()) {
                set_color(i, lp as u32);
            }
            0
        }
        WM_UPDATE_FOUND => {
            if let Some((v, _)) = update::FOUND.lock().ok().and_then(|f| f.clone()) {
                crash::crumb(format!("update available: {v}"));
            }
            0
        }
        WM_UPDATE_READY => {
            // The new version is downloaded and waiting: quit the normal way
            // (docked apps back on screen); it starts as soon as we're gone.
            crash::crumb("updating: quitting so the new version can start".to_string());
            DestroyWindow(app().host);
            0
        }
        WM_UPDATE_FAILED => {
            let t = wide("Couldn't download the AppTabs update. Check your connection and try again from the tray menu.");
            let c = wide("AppTabs");
            MessageBoxW(null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONWARNING);
            0
        }
        WM_ENDED => {
            let pid = wp as u32;
            for i in 0..app().docks.len() {
                if app().docks[i].pid == pid {
                    let d = &mut app().docks[i];
                    d.hwnd = null_mut();
                    if std::mem::take(&mut d.e.free) {
                        save_docked();
                    }
                    let d = &mut app().docks[i];
                    d.flash = false;
                    d.count = 0;
                    recolor(i);
                }
            }
            paint_edge();
            0
        }
        WM_RESTARTED => {
            relaunch_finished();
            0
        }
        WM_HOTKEY if (GROUP_HOTKEY_ID..GROUP_HOTKEY_ID + GROUP_HOTKEYS).contains(&(wp as i32)) => {
            launch_group(wp - GROUP_HOTKEY_ID as usize);
            0
        }
        WM_HOTKEY | WM_TOGGLE => {
            toggle();
            0
        }
        WM_TIMER => {
            match wp {
                T_WATCH => watch(),
                T_FRAME => {
                    if app().want_frame {
                        anim_frame();
                    } else {
                        KillTimer(h, T_FRAME);
                    }
                }
                T_RELOAD => {
                    KillTimer(h, T_RELOAD);
                    reload_from_disk();
                }
                T_LAUNCH => poll_launch(),
                T_SETTLE => settle(),
                T_EDGE => {
                    KillTimer(h, T_EDGE);
                    if app().open.is_none() {
                        paint_edge();
                    }
                }
                T_UNMIN => unminimize(),
                T_PREWARM => prewarm(),
                T_POLL => poll_mouse(),
                T_PUSH => edge_push_fire(),
                T_HL => hl_tick(),
                T_UPDATE_FIRST | T_UPDATE_DAILY => {
                    if wp == T_UPDATE_FIRST {
                        KillTimer(h, T_UPDATE_FIRST);
                    }
                    if app().set.check_updates {
                        update::check(h as isize, WM_UPDATE_FOUND);
                    }
                }
                T_RESCUE => {
                    hang_check();
                    glass_text_check();
                    if app().open.is_none() || !app().motion.running {
                        rescue(false);
                    }
                    // Self-check: tabs hidden for a fullscreen app that's gone,
                    // or faded with no reason to be.
                    let a = app();
                    if !a.edge_shown && a.open.is_none() && !a.docks.is_empty() && !fullscreen_app_active() {
                        paint_edge();
                    }
                    let a = app();
                    a.covered_dirty = true;
                    if !a.set.tabs_behind && !a.set.idle_fade {
                        a.covered = false;
                    }
                    edge_layer();
                    // Apps that are running but weren't picked up (missed
                    // when they started): take them in now.
                    // (A full search of every window: every 10 s is plenty, as
                    // apps starting up are normally caught the moment they show.)
                    static TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                    let every_10s = TICK.fetch_add(1, Ordering::Relaxed) % 5 == 0;
                    if every_10s && app().open.is_none() && app().drag.is_none() {
                        for i in 0..app().docks.len() {
                            if !app().docks[i].alive() && !app().docks[i].e.exe.is_empty() {
                                find_and_adopt(i);
                            }
                        }
                    }
                    // (Apps can quit without us hearing: grey their tabs.)
                    recolor_all();
                    notify::refresh_all();
                    // Some apps put their taskbar button back; take it away again.
                    if app().set.hide_taskbar {
                        sync_taskbar();
                    }
                    sync_alttab();
                    fade_log();
                }
                _ => {}
            }
            0
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            close_now(false);
            layout();
            paint_edge();
            for i in 0..app().docks.len() {
                park(i);
            }
            rescue(false);
            0
        }
        WM_SETTINGCHANGE => {
            if wp as u32 == SPI_SETWORKAREA {
                close_now(false);
                layout();
                paint_edge();
            }
            0
        }
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if wp != 0 {
                restore_all();
            }
            0
        }
        WM_DESTROY => {
            restore_all();
            tray(false);
            PostQuitMessage(0);
            0
        }
        _ if msg == app().taskbar_created && msg != 0 => {
            tray(true);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe extern "system" fn edge_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if !ready() {
        return DefWindowProcW(h, msg, wp, lp);
    }
    let screen_pt = || {
        let mut pt = POINT { x: x_lparam(lp), y: y_lparam(lp) };
        ClientToScreen(h, &mut pt);
        pt
    };
    match msg {
        WM_MOUSEMOVE => {
            if app().drag.is_some() {
                drag_move(screen_pt());
                return 0;
            }
            let a = app();
            if !a.tracking {
                a.tracking = true;
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
            }
            let pt = screen_pt();
            let hit = edge_hit(pt.x, pt.y);
            let a = app();
            if hit != a.hover {
                a.hover = hit;
                KillTimer(h, T_DWELL);
                // Just closed one: wait out the rest of a short pause (so it
                // doesn't pop straight back open), then open as usual.
                let since = a.last_close.elapsed().as_millis() as u32;
                let wait = 400u32.saturating_sub(since);
                // (Another app already open: hovering this tab switches to it.)
                let busy = a.open.is_some() && a.mode != Mode::Hidden && a.open == hit;
                if hit.is_some() && !busy && a.set.open_by.hover() {
                    SetTimer(h, T_DWELL, wait + a.set.open_delay.max(1) as u32, None);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let a = app();
            a.tracking = false;
            a.hover = None;
            KillTimer(h, T_DWELL);
            0
        }
        WM_TIMER if wp == T_DWELL => {
            KillTimer(h, T_DWELL);
            let a = app();
            let mouse_down = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
            let busy = a.open.is_some() && a.mode != Mode::Hidden && a.open == a.hover;
            if let (Some(i), false, false, true) = (a.hover, mouse_down, busy, a.set.open_by.hover()) {
                // Switching from a clicked-open app keeps the new one open
                // the same way (it won't close when the mouse leaves).
                let mode = if a.open.is_some() && a.mode == Mode::Pinned { Mode::Pinned } else { Mode::Hover };
                open(i, mode);
                if mode == Mode::Pinned {
                    target::force_foreground(app().docks[i].hwnd);
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            KillTimer(h, T_DWELL);
            let pt = screen_pt();
            if app().drag.is_none() {
                if let Some(i) = edge_hit(pt.x, pt.y) {
                    SetCapture(h);
                    drag_press(i, pt);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            KillTimer(h, T_DWELL);
            if app().drag.is_none() {
                let pt = screen_pt();
                if on_open_tab(pt.x, pt.y) {
                    if let Some(i) = app().open {
                        if !tab_double_click(i) && app().set.tab_click_closes && app().mode == Mode::Pinned {
                            close(true, true);
                        }
                    }
                    return 0;
                }
            }
            if app().drag.as_ref().is_some_and(|d| !d.settling) {
                drag_release(false);
                if GetCapture() == h {
                    ReleaseCapture();
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            // Lost the mouse mid-drag (e.g. a window popped up): put things back.
            if app().drag.as_ref().is_some_and(|d| !d.settling) {
                drag_release(true);
            }
            0
        }
        WM_RBUTTONUP => {
            let pt = screen_pt();
            let on = edge_hit(pt.x, pt.y).or_else(|| if on_open_tab(pt.x, pt.y) { app().open } else { None });
            tray_menu(on);
            0
        }
        WM_MBUTTONUP => {
            let pt = screen_pt();
            if let Some(i) = edge_hit(pt.x, pt.y) {
                middle_click(i);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let pt = POINT { x: x_lparam(lp), y: y_lparam(lp) };
            let under = edge_hit(pt.x, pt.y);
            scroll_tabs(hiword_i16(wp) as i32, under);
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_CLOSE => {
            DestroyWindow(app().host);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe extern "system" fn panel_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if !ready() {
        return DefWindowProcW(h, msg, wp, lp);
    }
    let screen_pt = || {
        let mut pt = POINT { x: x_lparam(lp), y: y_lparam(lp) };
        ClientToScreen(h, &mut pt);
        pt
    };
    match msg {
        WM_LBUTTONUP => {
            let pt = screen_pt();
            let a = app();
            match a.mode {
                // Peeking: a click keeps it open and goes into the app.
                Mode::Hover => {
                    if let Some(i) = a.open {
                        a.mode = Mode::Pinned;
                        target::force_foreground(a.docks[i].hwnd);
                        zlog("clicked the panel: pinned, asked for focus", i);
                    }
                }
                Mode::Pinned if on_open_tab(pt.x, pt.y) => {
                    if let Some(i) = a.open {
                        if !tab_double_click(i) && app().set.tab_click_closes {
                            close(true, true);
                        }
                    }
                }
                _ => {}
            }
            0
        }
        WM_MBUTTONUP => {
            let pt = screen_pt();
            if on_open_tab(pt.x, pt.y) {
                if let Some(i) = app().open {
                    middle_click(i);
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            // (Wheel messages carry screen coordinates.)
            let pt = POINT { x: x_lparam(lp), y: y_lparam(lp) };
            if on_open_tab(pt.x, pt.y) {
                scroll_tabs(hiword_i16(wp) as i32, None);
            }
            0
        }
        WM_RBUTTONUP => {
            let pt = screen_pt();
            if on_open_tab(pt.x, pt.y) {
                let on = app().open;
                tray_menu(on);
            }
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE | WM_LBUTTONDOWN => {
            if msg == WM_LBUTTONDOWN {
                if let Some(i) = app().open {
                    zlog("panel got a mouse press", i);
                }
            }
            // Over the app's area the panel only gets these when the app has
            // slipped under it: put it back on top right away.
            if let Some(i) = app().open {
                keep_app_on_top(i);
            }
            DefWindowProcW(h, msg, wp, lp)
        }
        WM_CLOSE => {
            DestroyWindow(app().host);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe fn register_class(hinst: HINSTANCE, name: &[u16], proc_: WNDPROC) {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: proc_,
        hInstance: hinst,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: name.as_ptr(),
        ..zeroed()
    };
    RegisterClassExW(&wc);
}

unsafe fn create_layered(hinst: HINSTANCE, cls: &[u16]) -> HWND {
    let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    CreateWindowExW(ex, cls.as_ptr(), cls.as_ptr(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), hinst, null())
}

fn main() {
    crash::install();
    crash::on_crash(restore_all);
    fonts::load();
    unsafe {
        // Per-monitor aware: other apps' windows are measured and placed in real pixels.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Single instance: a second launch just toggles the last used app.
        let mutex = wide("Local\\AppTabs.SingleInstance");
        let _guard = CreateMutexW(null(), 0, mutex.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let cls = wide(HOST_CLASS);
            let w = FindWindowW(cls.as_ptr(), null());
            if !w.is_null() {
                AllowSetForegroundWindow(ASFW_ANY);
                PostMessageW(w, WM_TOGGLE, 0, 0);
            }
            return;
        }
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _);
        worker::start();

        // First run as AppTabs: bring over everything from AppDock.
        settings::move_old_dir();
        migrate_startup();
        // First run: write defaults so the files exist.
        let _ = std::fs::create_dir_all(settings::dir());
        let mut s_text = read_file(&settings::settings_path());
        if s_text.trim().is_empty() {
            s_text = settings::to_text(&Settings::default());
            let _ = std::fs::write(settings::settings_path(), &s_text);
        }
        let mut d_text = read_file(&settings::docked_path());
        if !settings::docked_path().exists() {
            d_text = settings::docked_to_text(&[]);
            let _ = std::fs::write(settings::docked_path(), &d_text);
        }

        let g_text = read_file(&settings::groups_path());
        let hinst = GetModuleHandleW(null());
        let docks: Vec<Dock> = settings::parse_docked(&d_text).into_iter().map(Dock::new).collect();
        let state = Box::new(App {
            host: null_mut(),
            edge_wnd: null_mut(),
            panel: null_mut(),
            set: settings::parse(&s_text),
            settings_text: s_text,
            docked_text: d_text,
            k: 1.0,
            work: zeroed(),
            hmon: null_mut(),
            fixes: 0,
            font_px: 12,
            docks,
            zc: 0,
            open: None,
            mode: Mode::Hidden,
            motion: Motion { p: 0.0, from: 0.0, to: 0.0, start: Instant::now(), dur_ms: 0.0, running: false },
            thumb: 0,
            panel_rect: zeroed(),
            frame: None,
            edge_rect: zeroed(),
            edge_shown: false,
            hover: None,
            tracking: false,
            want_frame: false,
            last_frame: Instant::now(),
            outside_since: None,
            prev_fg: null_mut(),
            placed: None,
            pending_launch: None,
            last_close: Instant::now() - std::time::Duration::from_secs(5),
            app_icon: icons::make_app_icon(GetSystemMetrics(SM_CXSMICON).max(16)),
            app_icon_big: icons::make_app_icon(GetSystemMetrics(SM_CXICON).max(32)),
            taskbar_created: 0,
            in_menu: false,
            layout_key: None,
            stack: (0, 0),
            drag: None,
            prev_fg_class: String::new(),
            raised: false,
            away_since: None,
            ledger: Vec::new(),
            tool_orig: std::collections::HashMap::new(),
            icon_cache: std::collections::HashMap::new(),
            covered_dirty: true,
            waking: false,
            tab_dim: 1.0,
            spot: None,
            spot_open: false,
            shell_msg: 0,
            poll_ms: 0,
            plus_wnd: null_mut(),
            plus_menu: null_mut(),
            plus_alpha: 0.0,
            plus_goal: 0.0,
            plus_fade: None,
            plus_at: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            last_used: Instant::now(),
            covered: false,
            poll_n: 0,
            edge_alpha: 1.0,
            fade: None,
            fade_goal: 1.0,
            esc_since: None,
            was_down: false,
            grey_click: None,
            sizing: None,
            launch_ok: false,
            tried_top: false,
            last_decision: 0,
            wheel: 0,
            pushing: false,
            groups: Vec::new(),
            groups_text: String::new(),
            quiet: Vec::new(),
            glass_shapes: Vec::new(),
            hl_tab: None,
            hl_last: None,
            idle_away: None,
            idle_input: (0, POINT { x: 0, y: 0 }),
        });
        APP.store(Box::into_raw(state), Ordering::Relaxed);
        app().groups = settings::parse_groups(&g_text);
        app().groups_text = g_text;

        let (host_cls, edge_cls, panel_cls) = (wide(HOST_CLASS), wide(EDGE_CLASS), wide(PANEL_CLASS));
        register_class(hinst, &host_cls, Some(host_proc));
        register_class(hinst, &edge_cls, Some(edge_proc));
        register_class(hinst, &panel_cls, Some(panel_proc));
        let host = CreateWindowExW(WS_EX_TOOLWINDOW, host_cls.as_ptr(), host_cls.as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null());
        let edge_wnd = create_layered(hinst, &edge_cls);
        let panel = create_layered(hinst, &panel_cls);
        let (plus_cls, menu_cls) = (wide(plus::PLUS_CLASS), wide(plus::MENU_CLASS));
        register_class(hinst, &plus_cls, Some(plus::plus_proc));
        let mwc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(plus::menu_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: menu_cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&mwc);
        let plus_wnd = create_layered(hinst, &plus_cls);
        SetWindowLongW(plus_wnd, GWL_EXSTYLE, (GetWindowLongW(plus_wnd, GWL_EXSTYLE) as u32 | WS_EX_TRANSPARENT) as i32);
        app().plus_wnd = plus_wnd;
        // Taskbar flashes and title changes, for notification badges.
        let sh = wide("SHELLHOOK");
        app().shell_msg = RegisterWindowMessageW(sh.as_ptr());
        RegisterShellHookWindow(host);
        {
            let a = app();
            a.host = host;
            a.edge_wnd = edge_wnd;
            a.panel = panel;
            let tbc = wide("TaskbarCreated");
            a.taskbar_created = RegisterWindowMessageW(tbc.as_ptr());
            // Docked apps' windows from last time (maybe still waiting off screen).
            for (n, d) in a.docks.iter_mut().enumerate() {
                d.z = n as u64;
            }
            a.zc = a.docks.len() as u64;
        }
        app().ledger = ledger_load();
        layout();
        for i in 0..app().docks.len() {
            find_and_adopt(i);
        }
        // Anything left off screen last time (a crash, a forced quit).
        rescue(false);
        SetTimer(host, T_RESCUE, 2000, None);
        SetTimer(host, T_UPDATE_FIRST, 60_000, None);
        SetTimer(host, T_UPDATE_DAILY, 24 * 60 * 60 * 1000, None);
        apply_settings();
        tray(true);

        // Focus, minimize, and windows appearing/disappearing. Event-driven, no polling.
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(), Some(on_event), 0, 0, flags);
        SetWinEventHook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, null_mut(), Some(on_event), 0, 0, flags);
        SetWinEventHook(0x0014, 0x0015, null_mut(), Some(on_event), 0, 0, flags); // Alt+Tab switch start/end
        SetWinEventHook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, null_mut(), Some(on_event), 0, 0, flags);
        SetWinEventHook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, null_mut(), Some(on_event), 0, 0, flags);

        // Watch the settings folder so hand edits apply on save.
        let dirw = wide(&settings::dir().to_string_lossy());
        let watch_h = FindFirstChangeNotificationW(dirw.as_ptr(), 0, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME);
        let watching = !watch_h.is_null() && watch_h != INVALID_HANDLE_VALUE;

        // Event-driven loop: sleeps until there's a message or a file change.
        // While a folder slides it becomes a frame loop: handle every pending
        // message (mouse first), draw one frame, wait for the display.
        let mut msg: MSG = zeroed();
        loop {
            let handles = [watch_h];
            let wait = if app().want_frame { 0 } else { INFINITE };
            let r = MsgWaitForMultipleObjects(watching as u32, handles.as_ptr(), 0, wait, QS_ALLINPUT);
            if watching && r == WAIT_OBJECT_0 {
                FindNextChangeNotification(watch_h);
                SetTimer(host, T_RELOAD, 150, None);
            }
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return;
                }
                let sw = settings_ui::hwnd();
                if !sw.is_null() && IsDialogMessageW(sw, &msg) != 0 {
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if app().want_frame {
                anim_frame();
                DwmFlush(); // pace to the display's refresh rate
            }
        }
    }
}
