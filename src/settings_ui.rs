//! The Settings window: drawn entirely by AppTabs (no stock controls) in
//! Inter, in clean cards. Changes apply live and save automatically.
//!
//! Everything on a page comes from one `layout()` pass that both painting
//! and mouse handling use, so what you see is exactly what you click.

use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{EM_SETSEL, WM_MOUSELEAVE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, UnregisterHotKey, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::render::{create_ui_font, Canvas, Dib, Image};
use crate::pill::{hsv_to_rgb, luma, mix, rgb_to_hsv};
use crate::settings::{CloseKey, ColourBy, Edge, Group, MiddleClick, Motion, OpenBy, Settings};
use crate::util::*;
use crate::{app, apply_settings, crash, monitors, save_settings, set_startup, startup_enabled, HOTKEY_ID};

const CLASS: &str = "AppTabsSettings";
const POPUP_CLASS: &str = "AppTabsPopup";

// Colours (0xRRGGBB).
const BG: u32 = 0xF6F6F8;
const SIDE: u32 = 0xFBFBFC;
const CARD: u32 = 0xFFFFFF;
const LINE: u32 = 0xECECEF;
const INK: u32 = 0x18181B;
const SUB: u32 = 0x6B6B76;
const ACC: u32 = 0x6B4EFF;
const ACC_DOWN: u32 = 0x5A3FE6;
const ACC_SOFT: u32 = 0xEFEBFF;
const ACC_SOFT_HOT: u32 = 0xE4DDFF;
const TRACK: u32 = 0xE4E4E7;
const RING: u32 = 0xD4D4D8;
const HOVER: u32 = 0xF4F4F5;
const SEG_BG: u32 = 0xF0F0F3;
const DANGER: u32 = 0xD92D20;
const GREEN: u32 = 0x22A55B;
const OFF_DOT: u32 = 0xC4C4CC;

// Layout (96-dpi units).
const WIN_W: i32 = 880;
const WIN_H: i32 = 720;
const SIDE_W: i32 = 212;
const MAIN_X: i32 = 244;
const MAIN_W: i32 = 604;

const P_GENERAL: usize = 0;
const P_TABS: usize = 1;
const P_OPEN: usize = 2;
const P_HIDE: usize = 3;
const P_TASKBAR: usize = 4;
const P_NOTIFY: usize = 5;
const P_APPS: usize = 6;
const P_GROUPS: usize = 7;
/// (name, subtitle, Segoe icon glyph)
const PAGES: [(&str, &str, char); 8] = [
    ("General", "Starting with Windows, and your keyboard shortcuts.", '\u{E713}'),
    ("Tabs", "Where your tabs sit, how they look, and what the mouse does on them.", '\u{E790}'),
    ("Opening and closing", "How apps open, where they appear, and how they close.", '\u{E962}'),
    ("Hiding tabs", "When your tabs fade or hide.", '\u{E890}'),
    ("Taskbar and Alt+Tab", "How docked apps show up in Windows.", '\u{E7F4}'),
    ("Notifications", "Badges and glows on tabs when an app wants you.", '\u{EA8F}'),
    ("Docked apps", "Everything on your screen edge. Drag tabs on the edge to reorder them.", '\u{E71D}'),
    ("Groups", "Launch a set of apps at once. Each one docks into its tab, ready when you need it.", '\u{E8F1}'),
];

const G_ADD: char = '\u{E710}';
const G_MORE: char = '\u{E712}';
const G_PLAY: char = '\u{E768}';
const G_CHEVRON: char = '\u{E70D}';
const G_CHECK: char = '\u{E73E}';

const T_SAVE: usize = 1;
const T_APPLY: usize = 2;
const T_RECOLOR: usize = 3;
const ID_EDIT: usize = 500;

type GetI = fn(&Settings) -> i32;
type SetI = fn(&mut Settings, i32);

enum Kind {
    Slider { lo: i32, hi: i32, unit: &'static str, get: GetI, set: SetI },
    Toggle { get: fn(&Settings) -> bool, set: fn(&mut Settings, bool) },
    Seg { opts: &'static [&'static str], get: fn(&Settings) -> usize, set: fn(&mut Settings, usize) },
    Select { opts: fn() -> Vec<String>, get: fn(&Settings) -> usize, set: fn(&mut Settings, usize) },
    Font,
    Keys,
    Startup,
    Preview,
    /// The colour wheel for Theme → Custom.
    Picker,
}

struct Field {
    page: usize,
    section: &'static str,
    title: &'static str,
    desc: &'static str,
    kind: Kind,
    /// Shown only when this says so (rows that don't apply are hidden).
    when: Option<fn(&Settings) -> bool>,
}

fn f(page: usize, section: &'static str, title: &'static str, desc: &'static str, kind: Kind) -> Field {
    Field { page, section, title, desc, kind, when: None }
}

const WEIGHTS: [(i32, &str); 9] = [
    (100, "Thin"),
    (200, "Extra light"),
    (300, "Light"),
    (400, "Regular"),
    (500, "Medium"),
    (600, "Semibold"),
    (700, "Bold"),
    (800, "Extra bold"),
    (900, "Black"),
];

fn display_opts() -> Vec<String> {
    let mut v = vec!["Main display".to_string()];
    for (i, (r, _, p, _)) in unsafe { monitors() }.iter().enumerate().take(9) {
        v.push(format!("Display {} · {}×{}{}", i + 1, r.right - r.left, r.bottom - r.top, if *p { " (main)" } else { "" }));
    }
    v
}

fn weight_opts() -> Vec<String> {
    WEIGHTS.iter().map(|w| w.1.to_string()).collect()
}

fn fields() -> Vec<Field> {
    let v = vec![
        f(P_GENERAL, "Startup", "Start AppTabs with Windows", "", Kind::Startup),
        f(
            P_GENERAL,
            "Startup",
            "Check for updates",
            "Once a day, look for a newer AppTabs on GitHub. When there is one, the tray menu offers to update.",
            Kind::Toggle { get: |s| s.check_updates, set: |s, v| s.check_updates = v },
        ),
        f(P_GENERAL, "Keyboard", "Open the last used app", "Press it anywhere to slide your most recent app in or out.", Kind::Keys),
        f(
            P_GENERAL,
            "Keyboard",
            "Keyboard shortcut to close",
            "Slides the open app away. Double-tap means two quick presses of the key on its own.",
            Kind::Select {
                opts: || CloseKey::ALL.iter().map(|c| c.label().to_string()).collect(),
                get: |s| CloseKey::ALL.iter().position(|&c| c == s.close_key).unwrap_or(1),
                set: |s, i| s.close_key = CloseKey::ALL[i.min(4)],
            },
        ),
        Field {
            when: Some(|s| s.close_key == CloseKey::HoldEsc),
            ..f(P_GENERAL, "Keyboard", "Hold Esc for", "A quick press still goes to the app.", Kind::Slider { lo: 1, hi: 10, unit: "s", get: |s| s.esc_secs, set: |s, v| s.esc_secs = v })
        },
        f(
            P_TABS,
            "Theme",
            "Style",
            "Attached tabs grow out of the screen edge; floating ones sit just off it, and open apps slide out in a floating card.",
            Kind::Seg {
                opts: &["Attached", "Floating", "Glass"],
                get: |s| if s.glass { 2 } else { s.floating as usize },
                set: |s, i| {
                    s.floating = i >= 1;
                    s.glass = i == 2;
                },
            },
        ),
        Field {
            when: Some(|s| s.glass),
            ..f(
                P_TABS,
                "Theme",
                "Glass",
                "Tinted glass takes each tab's colour; clear glass shows the colour in the name.",
                Kind::Seg { opts: &["Tinted", "Clear"], get: |s| (!s.glass_tint) as usize, set: |s, i| s.glass_tint = i == 0 },
            )
        },
        Field {
            when: Some(|s| s.glass),
            ..f(
                P_TABS,
                "Theme",
                "Text",
                "Auto picks dark names over light backgrounds and light names over dark ones.",
                Kind::Seg { opts: &["Auto", "Light", "Dark"], get: |s| s.glass_text as usize, set: |s, i| s.glass_text = i as u8 },
            )
        },
        f(
            P_TABS,
            "Theme",
            "Highlight the open app's tab",
            "Its tab stands out further from the edge. (When tabs stay on the edge: fade or fixed area.)",
            Kind::Toggle { get: |s| s.highlight, set: |s, v| s.highlight = v },
        ),
        f(
            P_TABS,
            "Position",
            "Screen edge",
            "",
            Kind::Seg {
                opts: &["Left", "Right", "Top", "Bottom"],
                get: |s| Edge::ALL.iter().position(|&e| e == s.edge).unwrap_or(1),
                set: |s, i| s.edge = Edge::ALL[i.min(3)],
            },
        ),
        f(
            P_TABS,
            "Position",
            "Display",
            "",
            Kind::Select { opts: display_opts, get: |s| s.monitor.max(0) as usize, set: |s, i| s.monitor = i as i32 },
        ),
        f(
            P_TABS,
            "Position",
            "Position along the edge",
            "Where the stack of tabs starts.",
            Kind::Slider { lo: 0, hi: 100, unit: "%", get: |s| s.position, set: |s, v| s.position = v },
        ),
        Field {
            when: Some(|s| s.floating),
            ..f(P_TABS, "Look", "Distance from edge", "", Kind::Slider { lo: 0, hi: 40, unit: "px", get: |s| s.float_gap, set: |s, v| s.float_gap = v })
        },
        f(
            P_TABS,
            "Look",
            "Width",
            "How far tabs stand out from the screen edge.",
            Kind::Slider { lo: 8, hi: 80, unit: "px", get: |s| s.tab_width, set: |s, v| s.tab_width = v },
        ),
        f(
            P_TABS,
            "Look",
            "Height",
            "How long tabs are along the edge. They always fit their icon and name.",
            Kind::Slider { lo: 20, hi: 240, unit: "px", get: |s| s.tab_height, set: |s, v| s.tab_height = v },
        ),
        f(
            P_TABS,
            "Look",
            "Roundness",
            "From soft corners to fully round ends.",
            Kind::Slider { lo: 0, hi: 100, unit: "%", get: |s| s.roundness, set: |s, v| s.roundness = v },
        ),
        f(P_TABS, "Look", "Space between tabs", "", Kind::Slider { lo: 0, hi: 60, unit: "px", get: |s| s.pill_gap, set: |s, v| s.pill_gap = v }),
        f(
            P_TABS,
            "Colour",
            "Colour tabs by",
            "Each app can also have its own colour, from Docked apps.",
            Kind::Seg {
                opts: &["App window", "App logo", "Custom"],
                get: |s| ColourBy::ALL.iter().position(|&c| c == s.colour_by).unwrap_or(0),
                set: |s, i| s.colour_by = ColourBy::ALL[i.min(2)],
            },
        ),
        Field { when: Some(|s| s.colour_by == ColourBy::Custom), ..f(P_TABS, "Colour", "", "", Kind::Picker) },
        f(P_TABS, "Names", "Show app names", "", Kind::Toggle { get: |s| s.pill_names, set: |s, v| s.pill_names = v }),
        Field {
            when: Some(|s| s.pill_names && matches!(s.edge, Edge::Left | Edge::Right)),
            ..f(
                P_TABS,
                "Names",
                "Flip name",
                "Names run top-to-bottom on the side edges; this turns them 180°, top at the outer edge.",
                Kind::Toggle { get: |s| s.flip_label, set: |s, v| s.flip_label = v },
            )
        },
        Field { when: Some(|s| s.pill_names), ..f(P_TABS, "Names", "Font", "", Kind::Font) },
        Field {
            when: Some(|s| s.pill_names),
            ..f(P_TABS, "Names", "Size", "", Kind::Slider { lo: 8, hi: 32, unit: "px", get: |s| s.font_size, set: |s, v| s.font_size = v })
        },
        Field {
            when: Some(|s| s.pill_names),
            ..f(
            P_TABS,
            "Names",
            "Weight",
            "",
            Kind::Select {
                opts: weight_opts,
                get: |s| WEIGHTS.iter().enumerate().min_by_key(|(_, w)| (w.0 - s.font_weight).abs()).map_or(5, |(i, _)| i),
                set: |s, i| s.font_weight = WEIGHTS[i.min(8)].0,
            },
        )
        },
        f(
            P_TABS,
            "+ tab",
            "Show a + tab",
            "Appears when you hover where it sits, to dock an open app.",
            Kind::Toggle { get: |s| s.plus_tab, set: |s, v| s.plus_tab = v },
        ),
        Field {
            when: Some(|s| s.plus_tab),
            ..f(
                P_TABS,
                "+ tab",
                "+ tab position",
                "Before your first tab or after your last, on any screen edge.",
                Kind::Seg { opts: &["Before tabs", "After tabs"], get: |s| s.plus_after as usize, set: |s, i| s.plus_after = i == 1 },
            )
        },
        Field {
            when: Some(|s| s.plus_tab),
            ..f(P_TABS, "+ tab", "Height", "", Kind::Slider { lo: 8, hi: 120, unit: "px", get: |s| s.plus_h, set: |s, v| s.plus_h = v })
        },
        f(
            P_TABS,
            "Mouse",
            "Scroll over tabs to switch apps",
            "Scroll down for the next app, up for the previous one.",
            Kind::Toggle { get: |s| s.scroll_switch, set: |s, v| s.scroll_switch = v },
        ),
        f(
            P_TABS,
            "Mouse",
            "Middle-click a tab",
            "Restart ends the app if it won't close, then starts it again.",
            Kind::Seg {
                opts: &["Nothing", "Close app", "Restart app"],
                get: |s| MiddleClick::ALL.iter().position(|&m| m == s.middle_click).unwrap_or(0),
                set: |s, i| s.middle_click = MiddleClick::ALL[i.min(2)],
            },
        ),
        f(
            P_OPEN,
            "Opening",
            "Open tabs by",
            "Resting the mouse on a tab, clicking it, or either.",
            Kind::Seg {
                opts: &["Hover", "Click", "Both"],
                get: |s| OpenBy::ALL.iter().position(|&o| o == s.open_by).unwrap_or(2),
                set: |s, i| s.open_by = OpenBy::ALL[i.min(2)],
            },
        ),
        Field {
            when: Some(|s| s.open_by.hover() || s.edge_push),
            ..f(
            P_OPEN,
            "Opening",
            "Open when resting on a tab",
            "How long the mouse waits on a tab before it peeks out.",
            Kind::Slider { lo: 0, hi: 1500, unit: "ms", get: |s| s.open_delay, set: |s, v| s.open_delay = v },
        )
        },
        f(
            P_OPEN,
            "Opening",
            "Open by pushing against the edge",
            "Rest the mouse against the screen edge beside your tabs to open the nearest one.",
            Kind::Toggle { get: |s| s.edge_push, set: |s, v| s.edge_push = v },
        ),
        f(
            P_OPEN,
            "How apps appear",
            "How apps appear",
            "Slide: the tab rides out with the app. Fade: tabs stay on the edge and the app fades in beside them.",
            Kind::Seg { opts: &["Slide", "Fade"], get: |s| s.open_fade as usize, set: |s, i| s.open_fade = i == 1 },
        ),
        f(
            P_OPEN,
            "How apps appear",
            "Open apps in a fixed area",
            "Every app opens in the same spot, each at its own size. Drag an open app to move the spot; resize an app to change just that app.",
            Kind::Toggle { get: |s| s.fixed_area, set: |s, v| s.fixed_area = v },
        ),
        f(
            P_OPEN,
            "How apps appear",
            "Show a border",
            "A coloured border around each open app. Off shows just the app.",
            Kind::Toggle { get: |s| !s.no_border, set: |s, v| s.no_border = !v },
        ),
        Field {
            when: Some(|s| !s.no_border),
            ..f(
                P_OPEN,
                "How apps appear",
                "Border",
                "The even border around each open app.",
                Kind::Slider { lo: 1, hi: 40, unit: "px", get: |s| s.padding, set: |s, v| s.padding = v },
            )
        },
        Field {
            when: Some(|s| s.open_by.hover() || s.edge_push),
            ..f(
                P_OPEN,
                "Closing",
                "Apps opened by hovering close when",
                "Click away keeps them open while the mouse wanders.",
                Kind::Seg {
                    opts: &["Mouse leaves", "Click away"],
                    get: |s| s.hover_click_away as usize,
                    set: |s, i| s.hover_click_away = i == 1,
                },
            )
        },
        Field {
            when: Some(|s| (s.open_by.hover() || s.edge_push) && !s.hover_click_away),
            ..f(
                P_OPEN,
                "Closing",
                "Close after the mouse leaves",
                "For apps opened by hovering. Click inside an app to keep it open.",
                Kind::Slider { lo: 0, hi: 3000, unit: "ms", get: |s| s.close_delay, set: |s, v| s.close_delay = v },
            )
        },
        f(
            P_OPEN,
            "Closing",
            "Hide apps when the mouse is away",
            "Any open app, however it was opened, hides once the mouse has been away from it this long. Never while you're typing in it.",
            Kind::Toggle { get: |s| s.away_hide_secs > 0, set: |s, v| s.away_hide_secs = if v { 10 } else { 0 } },
        ),
        Field {
            when: Some(|s| s.away_hide_secs > 0),
            ..f(
                P_OPEN,
                "Closing",
                "Hide after",
                "",
                Kind::Slider { lo: 1, hi: 60, unit: "s", get: |s| s.away_hide_secs, set: |s, v| s.away_hide_secs = v },
            )
        },
        f(
            P_OPEN,
            "Closing",
            "Clicking the open app's tab",
            "",
            Kind::Seg { opts: &["Closes it", "Does nothing"], get: |s| (!s.tab_click_closes) as usize, set: |s, i| s.tab_click_closes = i == 0 },
        ),
        f(
            P_OPEN,
            "Animation",
            "Motion",
            "Snappy starts fast and settles softly.",
            Kind::Seg {
                opts: &["Snappy", "Smooth", "Linear"],
                get: |s| Motion::ALL.iter().position(|&m| m == s.motion).unwrap_or(0),
                set: |s, i| s.motion = Motion::ALL[i.min(2)],
            },
        ),
        f(P_OPEN, "Animation", "Slide out", "", Kind::Slider { lo: 0, hi: 1000, unit: "ms", get: |s| s.open_ms, set: |s, v| s.open_ms = v }),
        f(P_OPEN, "Animation", "Slide in", "", Kind::Slider { lo: 0, hi: 1000, unit: "ms", get: |s| s.close_ms, set: |s, v| s.close_ms = v }),
        f(P_OPEN, "Animation", "Try it", "Peeks your last used app out and back.", Kind::Preview),
        f(
            P_HIDE,
            "Fading",
            "Fade when idle",
            "Tabs fade once the mouse has been away from them a while, and come back as it comes near.",
            Kind::Toggle { get: |s| s.idle_fade, set: |s, v| s.idle_fade = v },
        ),
        Field {
            when: Some(|s| s.idle_fade),
            ..f(
                P_HIDE,
                "Fading",
                "Fade after",
                "",
                Kind::Slider { lo: 1, hi: 60, unit: "s", get: |s| s.idle_secs, set: |s, v| s.idle_secs = v },
            )
        },
        f(
            P_HIDE,
            "Fading",
            "Bring back only the tab under the mouse",
            "When tabs are faded, pointing at one brings back just that tab; the rest stay faded.",
            Kind::Toggle { get: |s| s.spotlight, set: |s, v| s.spotlight = v },
        ),
        f(
            P_HIDE,
            "Fading",
            "Fade when windows cover them",
            "Tabs fade while a window is over them, and come back as the mouse comes near.",
            Kind::Toggle { get: |s| s.tabs_behind, set: |s, v| s.tabs_behind = v },
        ),
        Field {
            when: Some(|s| s.tabs_behind || s.idle_fade),
            ..f(
                P_HIDE,
                "Fading",
                "Faded tabs",
                "",
                Kind::Seg { opts: &["Out completely", "To faint"], get: |s| s.tuck_faint as usize, set: |s, i| s.tuck_faint = i == 1 },
            )
        },
        Field {
            when: Some(|s| (s.tabs_behind || s.idle_fade) && s.tuck_faint),
            ..f(
                P_HIDE,
                "Fading",
                "Faint opacity",
                "How much of the tabs still shows while they're faded.",
                Kind::Slider { lo: 10, hi: 80, unit: "%", get: |s| s.faint_opacity, set: |s, v| s.faint_opacity = v },
            )
        },
        f(
            P_HIDE,
            "Hide completely",
            "Hide tabs over fullscreen apps",
            "Games, videos and presentations get the whole screen. Your shortcut still works.",
            Kind::Toggle { get: |s| s.hide_fullscreen, set: |s, v| s.hide_fullscreen = v },
        ),
        f(
            P_HIDE,
            "Hide completely",
            "Hide tabs over maximized windows",
            "They fade out while the app you're using is maximized, and come back when the mouse comes near.",
            Kind::Toggle { get: |s| s.hide_maximized, set: |s, v| s.hide_maximized = v },
        ),
        f(
            P_TASKBAR,
            "Taskbar and Alt+Tab",
            "Hide docked apps from the taskbar",
            "Docked apps live only in your tabs. Alt+Tab still finds them, and their buttons come back when undocked or when AppTabs quits.",
            Kind::Toggle { get: |s| s.hide_taskbar, set: |s, v| s.hide_taskbar = v },
        ),
        Field {
            when: Some(|s| s.hide_taskbar),
            ..f(
                P_TASKBAR,
                "Taskbar and Alt+Tab",
                "Also hide from Alt+Tab",
                "Then only your tabs reach docked apps. Apps that draw a standard title bar may show a thinner one.",
                Kind::Toggle { get: |s| s.hide_alttab, set: |s, v| s.hide_alttab = v },
            )
        },
        Field {
            when: Some(|s| !(s.hide_taskbar && s.hide_alttab)),
            ..f(
                P_TASKBAR,
                "Taskbar and Alt+Tab",
                "Open tabs when Alt+Tabbed to",
                "Switching to a docked app with Alt+Tab slides its tab open.",
                Kind::Toggle { get: |s| s.open_on_alttab, set: |s, v| s.open_on_alttab = v },
            )
        },
        f(
            P_NOTIFY,
            "Notifications",
            "Show notifications on tabs",
            "When an app flashes its taskbar button or shows unread messages.",
            Kind::Toggle { get: |s| s.notify, set: |s, v| s.notify = v },
        ),
        Field {
            when: Some(|s| s.notify),
            ..f(P_NOTIFY, "Notifications", "Badge", "", Kind::Seg { opts: &["Count", "Dot"], get: |s| (!s.notify_count) as usize, set: |s, i| s.notify_count = i == 0 })
        },
        Field {
            when: Some(|s| s.notify),
            ..f(P_NOTIFY, "Notifications", "Pulse when it arrives", "", Kind::Toggle { get: |s| s.notify_pulse, set: |s, v| s.notify_pulse = v })
        },
        Field {
            when: Some(|s| s.notify),
            ..f(P_NOTIFY, "Notifications", "Wake faded tabs", "Bring back just the tab that needs you.", Kind::Toggle { get: |s| s.notify_wake, set: |s, v| s.notify_wake = v })
        },
        Field {
            when: Some(|s| s.notify),
            ..f(
                P_NOTIFY,
                "Notifications",
                "Clear when",
                "",
                Kind::Seg { opts: &["The app is read", "I open the tab"], get: |s| s.notify_clear_open as usize, set: |s, i| s.notify_clear_open = i == 1 },
            )
        },

    ];
    v
}

// ---------------------------------------------------------------- state ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Nav(usize),
    Field(usize),
    Seg(usize, usize),
    Dock,
    NewGroup,
    AppRename(usize),
    AppUndock(usize),
    GroupMore(usize),
    GroupLaunch(usize),
    Wheel(PickTarget),
    Bright(PickTarget),
    Swatch(PickTarget, usize),
    Hex(PickTarget),
    AppColour(usize),
    PopOpt(usize, usize),
    PopBg,
}

/// Whose colour a colour picker sets: Theme's custom colour, or one app's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PickTarget {
    Theme,
    App(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickPart {
    Wheel,
    Bright,
}

const PRESETS: [u32; 10] = [0xE5484D, 0xF76B15, 0xFFC53D, 0x30A46C, 0x12A594, 0x0090FF, 0x6E56CF, 0xD6409F, 0x1E1F22, 0xFFFFFF];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Primary,
    Ghost,
    Soft,
}

enum Draw {
    Section(&'static str, i32),
    Card(RECT),
    Line(i32, i32, i32),
    Label { title: &'static str, desc: &'static str, r: RECT },
    Field(usize, RECT),
    Button { r: RECT, label: &'static str, style: Btn, icon: Option<char>, hit: Hit },
    App(usize, RECT),
    Group(usize, RECT),
    Preview(RECT),
    Empty(&'static str, RECT),
    Picker(PickTarget, RECT, bool),
    ColourDot(usize, RECT),
    ColourPop(usize, RECT),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyTarget {
    Main,
    Group(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditTarget {
    App(usize),
    Group(usize),
    Hex(PickTarget),
}

struct Fonts {
    title: HFONT,
    body: HFONT,
    body_bold: HFONT,
    desc: HFONT,
    caps: HFONT,
    btn: HFONT,
    btn_bold: HFONT,
    nav: HFONT,
    nav_sel: HFONT,
    value: HFONT,
    chip: HFONT,
    logo: HFONT,
    glyph: HFONT,
    glyph_small: HFONT,
}

struct Ui {
    hwnd: HWND,
    k: f32,
    f: Fonts,
    /// For measuring text.
    mdc: HDC,
    fields: Vec<Field>,
    page: usize,
    scroll: i32,
    content_h: i32,
    draws: Vec<Draw>,
    hits: Vec<(RECT, Hit)>,
    hover: Option<Hit>,
    press: Option<Hit>,
    tracking: bool,
    sliding: Option<usize>,
    keys: Option<KeyTarget>,
    edit: Option<(EditTarget, HWND)>,
    icons: HashMap<String, Image>,
    /// The colour menu open for an app (Docked apps page).
    colour_pop: Option<usize>,
    /// Dragging on a colour wheel or brightness bar.
    picking: Option<(PickTarget, PickPart)>,
    /// Hue, saturation and value being picked (keeps the hue while the
    /// colour is grey or black).
    pick: Option<(PickTarget, f32, f32, f32)>,
}

static UI: AtomicPtr<Ui> = AtomicPtr::new(null_mut());
static REGISTERED: AtomicBool = AtomicBool::new(false);

#[allow(clippy::mut_from_ref)]
fn ui() -> Option<&'static mut Ui> {
    let p = UI.load(Ordering::Relaxed);
    (!p.is_null()).then(|| unsafe { &mut *p })
}

pub fn hwnd() -> HWND {
    ui().map_or(null_mut(), |u| u.hwnd)
}

pub fn is_open() -> bool {
    ui().is_some()
}

/// The docked apps or groups changed: redraw their lists.
pub unsafe fn refresh_lists() {
    if let Some(u) = ui() {
        if u.colour_pop.is_some_and(|i| i >= app().docks.len()) {
            u.colour_pop = None;
        }
        if let Some((t, _)) = u.edit {
            // The row being renamed may have moved or gone.
            let gone = match t {
                EditTarget::App(i) => i >= app().docks.len(),
                EditTarget::Group(g) => g >= app().groups.len(),
                EditTarget::Hex(PickTarget::App(i)) => i >= app().docks.len(),
                EditTarget::Hex(PickTarget::Theme) => false,
            };
            if gone {
                end_edit(false);
            }
        }
    }
    invalidate();
}

/// Something shown (like an app's running status) changed.
pub unsafe fn invalidate() {
    if let Some(u) = ui() {
        InvalidateRect(u.hwnd, null(), 0);
    }
}

/// Values changed elsewhere (tray menu, file edit): show them.
pub unsafe fn reload_values() {
    invalidate();
}

impl Ui {
    fn px(&self, v: i32) -> i32 {
        (v as f32 * self.k).round() as i32
    }
}

fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn text_w(dc: HDC, font: HFONT, s: &str) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let old = SelectObject(dc, font as HGDIOBJ);
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32, &mut sz);
    SelectObject(dc, old);
    sz.cx
}

/// Height of `s` wrapped to `w` px.
unsafe fn text_h(dc: HDC, font: HFONT, s: &str, w: i32) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let old = SelectObject(dc, font as HGDIOBJ);
    let mut buf: Vec<u16> = s.encode_utf16().collect();
    buf.extend_from_slice(&[0; 8]);
    let mut r = rect(0, 0, w, 0);
    DrawTextW(dc, buf.as_mut_ptr(), -1, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
    SelectObject(dc, old);
    r.bottom
}

fn hotkey_label(s: &str) -> Vec<String> {
    if crate::settings::parse_hotkey(s).is_none() {
        return Vec::new();
    }
    s.split('+').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

/// An app's icon at `size` px (cached).
unsafe fn app_icon(exe: &str, size: i32) -> Image {
    let u = ui().unwrap();
    let key = format!("{size}|{exe}");
    if let Some(img) = u.icons.get(&key) {
        return img.clone();
    }
    let (h, _) = crate::icons::load(exe, size);
    let img = if h.is_null() {
        Image::default()
    } else {
        let i = crate::render::icon_image(h, size);
        DestroyIcon(h);
        i
    };
    ui().unwrap().icons.insert(key, img.clone());
    img
}

// ---------------------------------------------------------------- open ----

pub unsafe fn open() {
    if let Some(u) = ui() {
        ShowWindow(u.hwnd, SW_RESTORE);
        SetForegroundWindow(u.hwnd);
        return;
    }
    let hinst = GetModuleHandleW(null());
    let cls = wide(CLASS);
    if !REGISTERED.swap(true, Ordering::Relaxed) {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: hinst,
            hIcon: app().app_icon_big,
            hIconSm: app().app_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);
        let pc = wide(POPUP_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(popup_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: pc.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);
    }
    let k = app().k;
    let px = |v: f32| (v * k).round() as i32;
    let font = |size: f32, weight: i32| create_ui_font("Inter", px(size), weight);
    let glyph_face = if glyph_font_exists("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
    let fonts = Fonts {
        title: font(22.0, 600),
        body: font(13.5, 500),
        body_bold: font(13.5, 600),
        desc: font(12.5, 400),
        caps: font(11.5, 600),
        btn: font(13.0, 500),
        btn_bold: font(13.0, 600),
        nav: font(13.0, 500),
        nav_sel: font(13.0, 600),
        value: font(12.5, 500),
        chip: font(12.0, 500),
        logo: font(15.0, 700),
        glyph: create_ui_font(glyph_face, px(16.0), 400),
        glyph_small: create_ui_font(glyph_face, px(12.0), 400),
    };
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
    let mut r = rect(0, 0, px(WIN_W as f32), px(WIN_H as f32));
    AdjustWindowRectEx(&mut r, style, 0, 0);
    let (ww, wh) = (r.right - r.left, r.bottom - r.top);
    let work = app().work;
    let (x, y) = (work.left + ((work.right - work.left) - ww) / 2, work.top + ((work.bottom - work.top) - wh).max(0) / 2);

    let u = Box::new(Ui {
        hwnd: null_mut(),
        k,
        f: fonts,
        mdc: CreateCompatibleDC(null_mut()),
        fields: fields(),
        page: P_GENERAL,
        scroll: 0,
        content_h: 0,
        draws: Vec::new(),
        hits: Vec::new(),
        hover: None,
        press: None,
        tracking: false,
        sliding: None,
        colour_pop: None,
        picking: None,
        pick: None,
        keys: None,
        edit: None,
        icons: HashMap::new(),
    });
    UI.store(Box::into_raw(u), Ordering::Relaxed);

    let title = wide("AppTabs Settings");
    let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), style, x, y, ww, wh, null_mut(), null_mut(), hinst, null());
    ui().unwrap().hwnd = hwnd;
    // Windows 11: rounded corners, and a title bar in the sidebar's colour.
    let round: u32 = 2;
    DwmSetWindowAttribute(hwnd, 33 /* DWMWA_WINDOW_CORNER_PREFERENCE */, &round as *const u32 as _, 4);
    let caption = crate::ui::cref(SIDE);
    DwmSetWindowAttribute(hwnd, 35 /* DWMWA_CAPTION_COLOR */, &caption as *const u32 as _, 4);
    let border = crate::ui::cref(LINE);
    DwmSetWindowAttribute(hwnd, 34 /* DWMWA_BORDER_COLOR */, &border as *const u32 as _, 4);

    // While Settings is open, shortcuts must reach its shortcut boxes.
    UnregisterHotKey(app().host, HOTKEY_ID);
    apply_settings();
    crash::crumb("settings: open");
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
}

fn glyph_font_exists(face: &str) -> bool {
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

// --------------------------------------------------------------- layout ----

/// Lay out the current page: what to draw, and where each clickable thing is.
unsafe fn layout() {
    let u = ui().unwrap();
    let px = |v: i32| u.px(v);
    let dc = u.mdc;
    let mut draws: Vec<Draw> = Vec::new();
    let mut hits: Vec<(RECT, Hit)> = Vec::new();

    // Sidebar.
    for p in 0..PAGES.len() {
        let y = px(66) + p as i32 * px(38);
        hits.push((rect(px(12), y, px(SIDE_W - 12), y + px(34)), Hit::Nav(p)));
    }

    let sc = -u.scroll;
    let (x0, x1) = (px(MAIN_X), px(MAIN_X + MAIN_W));
    let sub = PAGES[u.page].1;
    let sub_h = text_h(dc, u.f.desc, sub, px(420));
    let mut y = px(28) + px(30) + px(4) + sub_h + px(20) + sc;

    // Header buttons on the list pages.
    let header_btn = |label: &'static str, hit: Hit, hits: &mut Vec<(RECT, Hit)>, draws: &mut Vec<Draw>| {
        let w = text_w(dc, u.f.btn_bold, label) + px(28) + px(20);
        let r = rect(x1 - w, px(30) + sc, x1, px(30) + px(32) + sc);
        draws.push(Draw::Button { r, label, style: Btn::Primary, icon: Some(G_ADD), hit });
        hits.push((r, hit));
    };

    match u.page {
        P_APPS => {
            header_btn("Dock a window", Hit::Dock, &mut hits, &mut draws);
            let docks = &app().docks;
            if docks.is_empty() {
                let r = rect(x0, y, x1, y + px(72));
                draws.push(Draw::Card(r));
                draws.push(Draw::Empty("No docked apps yet. Use Dock a window to add one.", r));
                y += px(72);
            } else {
                let row_h = px(62);
                let r = rect(x0, y, x1, y + row_h * docks.len() as i32);
                draws.push(Draw::Card(r));
                for i in 0..docks.len() {
                    let rr = rect(x0, y, x1, y + row_h);
                    if i > 0 {
                        draws.push(Draw::Line(x0, x1, y));
                    }
                    draws.push(Draw::App(i, rr));
                    let bw_u = text_w(dc, u.f.btn, "Undock") + px(28);
                    let bw_r = text_w(dc, u.f.btn, "Rename") + px(28);
                    let by = y + (row_h - px(32)) / 2;
                    let undock = rect(x1 - px(14) - bw_u, by, x1 - px(14), by + px(32));
                    let rename = rect(undock.left - px(8) - bw_r, by, undock.left - px(8), by + px(32));
                    let dot = rect(rename.left - px(8) - px(32), by, rename.left - px(8), by + px(32));
                    draws.push(Draw::ColourDot(i, dot));
                    hits.push((dot, Hit::AppColour(i)));
                    draws.push(Draw::Button { r: rename, label: "Rename", style: Btn::Ghost, icon: None, hit: Hit::AppRename(i) });
                    draws.push(Draw::Button { r: undock, label: "Undock", style: Btn::Ghost, icon: None, hit: Hit::AppUndock(i) });
                    hits.push((rename, Hit::AppRename(i)));
                    hits.push((undock, Hit::AppUndock(i)));
                    y += row_h;
                }
            }
            // The colour menu, over everything else on the page.
            let pop = u.colour_pop.filter(|&i| i < app().docks.len());
            if let Some(i) = pop {
                let dot = hits.iter().find(|(_, h)| *h == Hit::AppColour(i)).map(|(r, _)| *r);
                if let Some(dot) = dot {
                    let mut rc: RECT = zeroed();
                    GetClientRect(u.hwnd, &mut rc);
                    let g = pop_geom(i, dot, rc.bottom);
                    draws.push(Draw::ColourPop(i, g.r));
                    hits.push((g.r, Hit::PopBg));
                    for (o, r) in g.opts.iter().enumerate() {
                        hits.push((*r, Hit::PopOpt(i, o)));
                    }
                    if let Some(pr) = g.picker {
                        picker_hits(PickTarget::App(i), pr, true, &mut hits);
                    }
                    y = y.max(g.r.bottom + px(20));
                }
            }
        }
        P_GROUPS => {
            header_btn("New group", Hit::NewGroup, &mut hits, &mut draws);
            let groups = &app().groups;
            if groups.is_empty() {
                let r = rect(x0, y, x1, y + px(72));
                draws.push(Draw::Card(r));
                draws.push(Draw::Empty("No groups yet. Use New group to make one.", r));
                y += px(72);
            } else {
                let row_h = px(78);
                let r = rect(x0, y, x1, y + row_h * groups.len() as i32);
                draws.push(Draw::Card(r));
                for g in 0..groups.len() {
                    let rr = rect(x0, y, x1, y + row_h);
                    if g > 0 {
                        draws.push(Draw::Line(x0, x1, y));
                    }
                    draws.push(Draw::Group(g, rr));
                    let lw = text_w(dc, u.f.btn, "Launch") + px(28) + px(20);
                    let by = y + (row_h - px(32)) / 2;
                    let launch = rect(x1 - px(14) - lw, by, x1 - px(14), by + px(32));
                    let more = rect(launch.left - px(8) - px(32), by, launch.left - px(8), by + px(32));
                    draws.push(Draw::Button { r: more, label: "", style: Btn::Ghost, icon: Some(G_MORE), hit: Hit::GroupMore(g) });
                    draws.push(Draw::Button { r: launch, label: "Launch", style: Btn::Soft, icon: Some(G_PLAY), hit: Hit::GroupLaunch(g) });
                    hits.push((more, Hit::GroupMore(g)));
                    hits.push((launch, Hit::GroupLaunch(g)));
                    y += row_h;
                }
            }
        }
        page => {
            if page == P_TABS {
                let r = rect(x0, y, x1, y + px(150));
                draws.push(Draw::Preview(r));
                y += px(150) + px(20);
            }
            // Fields, grouped into cards by section.
            let set = app().set.clone();
            let list: Vec<usize> =
                (0..u.fields.len()).filter(|&i| u.fields[i].page == page && u.fields[i].when.is_none_or(|w| w(&set))).collect();
            let mut n = 0;
            while n < list.len() {
                let section = u.fields[list[n]].section;
                let mut end = n;
                while end < list.len() && u.fields[list[end]].section == section {
                    end += 1;
                }
                if !section.is_empty() {
                    draws.push(Draw::Section(section, y));
                    y += px(16) + px(8);
                }
                let card_top = y;
                let card_idx = draws.len();
                draws.push(Draw::Card(rect(0, 0, 0, 0)));
                for (k, &i) in list[n..end].iter().enumerate() {
                    if k > 0 {
                        draws.push(Draw::Line(x0, x1, y));
                    }
                    let fl = &u.fields[i];
                    if matches!(fl.kind, Kind::Picker) {
                        let r = rect(x0, y, x1, y + px(180));
                        draws.push(Draw::Picker(PickTarget::Theme, r, false));
                        picker_hits(PickTarget::Theme, r, false, &mut hits);
                        y += px(180);
                        continue;
                    }
                    let cw = control_w(i);
                    let text_wd = (x1 - x0) - px(36) - cw - px(24);
                    let dh = text_h(dc, u.f.desc, fl.desc, text_wd);
                    let row_h = (px(14) * 2 + px(18) + if dh > 0 { px(2) + dh } else { 0 }).max(px(52));
                    let label_r = rect(x0 + px(18), y, x0 + px(18) + text_wd, y + row_h);
                    draws.push(Draw::Label { title: fl.title, desc: fl.desc, r: label_r });
                    let ch = control_h(i);
                    let cr = rect(x1 - px(18) - cw, y + (row_h - ch) / 2, x1 - px(18), y + (row_h - ch) / 2 + ch);
                    draws.push(Draw::Field(i, cr));
                    match fl.kind {
                        Kind::Seg { opts, .. } => {
                            let mut sx = cr.left + px(3);
                            for (o, label) in opts.iter().enumerate() {
                                let ow = text_w(dc, u.f.value, label) + px(28);
                                hits.push((rect(sx, cr.top, sx + ow, cr.bottom), Hit::Seg(i, o)));
                                sx += ow + px(2);
                            }
                        }
                        Kind::Slider { .. } => {
                            // The whole slider row is draggable, not just the thumb.
                            hits.push((rect(cr.left - px(8), y, cr.right, y + row_h), Hit::Field(i)));
                        }
                        _ => hits.push((cr, Hit::Field(i))),
                    }
                    y += row_h;
                }
                draws[card_idx] = Draw::Card(rect(x0, card_top, x1, y));
                y += px(20);
                n = end;
            }
        }
    }
    let u = ui().unwrap();
    u.content_h = y - sc + px(8);
    u.draws = draws;
    u.hits = hits;
}

/// Width of a field's control.
unsafe fn control_w(i: usize) -> i32 {
    let u = ui().unwrap();
    let px = |v: i32| u.px(v);
    match &u.fields[i].kind {
        Kind::Slider { .. } => px(230),
        Kind::Toggle { .. } | Kind::Startup => px(40),
        Kind::Seg { opts, .. } => px(6) + opts.iter().map(|o| text_w(u.mdc, u.f.value, o) + px(28)).sum::<i32>() + px(2) * (opts.len() as i32 - 1),
        Kind::Select { .. } | Kind::Font => px(220),
        Kind::Keys => keys_w(&keys_shown(KeyTarget::Main)),
        Kind::Preview => text_w(u.mdc, u.f.btn, "Preview") + px(28) + px(20),
        Kind::Picker => 0,
    }
}

unsafe fn control_h(i: usize) -> i32 {
    let u = ui().unwrap();
    match &u.fields[i].kind {
        Kind::Toggle { .. } | Kind::Startup => u.px(22),
        Kind::Seg { .. } => u.px(32),
        Kind::Keys => u.px(28),
        _ => u.px(32),
    }
}

/// What a shortcut box shows: the keys, or a prompt while capturing.
fn keys_shown(t: KeyTarget) -> Vec<String> {
    let u = ui().unwrap();
    if u.keys == Some(t) {
        return vec!["Press keys…".into()];
    }
    let s = match t {
        KeyTarget::Main => app().set.hotkey.clone(),
        KeyTarget::Group(g) => app().groups.get(g).map(|g| g.hotkey.clone()).unwrap_or_default(),
    };
    let keys = hotkey_label(&s);
    if keys.is_empty() {
        vec!["Click to set".into()]
    } else {
        keys
    }
}

unsafe fn keys_w(keys: &[String]) -> i32 {
    let u = ui().unwrap();
    keys.iter().map(|k| (text_w(u.mdc, u.f.chip, k) + u.px(16)).max(u.px(26))).sum::<i32>() + u.px(4) * (keys.len() as i32 - 1).max(0)
}

// ------------------------------------------------------------- painting ----

struct P {
    dib: Dib,
}

impl P {
    fn c(&mut self) -> Canvas<'_> {
        let (w, h) = (self.dib.w, self.dib.h);
        Canvas::new(self.dib.pixels(), w, h)
    }
    fn rr(&mut self, r: RECT, rad: f32, fill: u32) {
        self.c().fill_rrect(r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32, rad, fill, 1.0);
    }
    fn ring(&mut self, r: RECT, rad: f32, col: u32) {
        self.c().stroke_rrect(r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32, rad, col, 1.0);
    }
    unsafe fn text(&mut self, font: HFONT, s: &str, r: RECT, rgb: u32, flags: u32) {
        if s.is_empty() {
            return;
        }
        let dc = self.dib.dc;
        let old = SelectObject(dc, font as HGDIOBJ);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, crate::ui::cref(rgb));
        let mut rr = r;
        let mut w: Vec<u16> = s.encode_utf16().collect();
        w.extend_from_slice(&[0; 8]);
        DrawTextW(dc, w.as_mut_ptr(), -1, &mut rr, flags | DT_NOPREFIX);
        SelectObject(dc, old);
        GdiFlush();
    }
    fn img(&mut self, img: &Image, x: i32, y: i32) {
        self.c().blit(img, x, y);
    }
}

const ONE: u32 = DT_SINGLELINE | DT_VCENTER;

unsafe fn paint(h: HWND) {
    layout();
    let u = ui().unwrap();
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(h, &mut ps);
    let mut rc: RECT = zeroed();
    GetClientRect(h, &mut rc);
    let mut p = P { dib: Dib::new(rc.right, rc.bottom) };
    p.dib.pixels().fill(0xFF00_0000 | BG);
    let px = |v: i32| u.px(v);
    let k = u.k;

    // Page content (scrolls).
    let sc = -u.scroll;
    p.text(u.f.title, PAGES[u.page].0, rect(px(MAIN_X), px(28) + sc, px(MAIN_X + MAIN_W), px(58) + sc), INK, ONE | DT_LEFT);
    let sub = PAGES[u.page].1;
    p.text(u.f.desc, sub, rect(px(MAIN_X), px(62) + sc, px(MAIN_X) + px(420), px(62) + sc + px(60)), SUB, DT_LEFT | DT_WORDBREAK);
    for d in &u.draws {
        match d {
            Draw::Section(t, y) => {
                p.text(u.f.caps, &t.to_uppercase(), rect(px(MAIN_X) + px(4), *y, px(MAIN_X + MAIN_W), *y + px(16)), SUB, ONE | DT_LEFT);
            }
            Draw::Card(r) => {
                p.rr(*r, 12.0 * k, CARD);
                p.ring(*r, 12.0 * k, LINE);
            }
            Draw::Line(a, b, y) => p.rr(rect(*a + px(1), *y, *b - px(1), *y + px(1).max(1)), 0.0, LINE),
            Draw::Label { title, desc, r } => {
                let has = !desc.is_empty();
                let th = px(18);
                let dh = if has { text_h(u.mdc, u.f.desc, desc, r.right - r.left) } else { 0 };
                let total = th + if has { px(2) + dh } else { 0 };
                let ty = r.top + ((r.bottom - r.top) - total) / 2;
                p.text(u.f.body, title, rect(r.left, ty, r.right, ty + th), INK, ONE | DT_LEFT | DT_END_ELLIPSIS);
                if has {
                    p.text(u.f.desc, desc, rect(r.left, ty + th + px(2), r.right, ty + total + px(2)), SUB, DT_LEFT | DT_WORDBREAK);
                }
            }
            Draw::Field(i, r) => paint_field(&mut p, *i, *r),
            Draw::Button { r, label, style, icon, hit } => paint_button(&mut p, *r, label, *style, *icon, *hit),
            Draw::App(i, r) => paint_app_row(&mut p, *i, *r),
            Draw::Group(g, r) => paint_group_row(&mut p, *g, *r),
            Draw::Preview(r) => paint_preview(&mut p, *r),
            Draw::Empty(t, r) => p.text(u.f.desc, t, *r, SUB, ONE | DT_CENTER),
            Draw::Picker(t, r, compact) => paint_picker(&mut p, *t, *r, *compact),
            Draw::ColourDot(i, r) => paint_colour_dot(&mut p, *i, *r),
            Draw::ColourPop(i, r) => paint_colour_pop(&mut p, *i, *r),
        }
    }

    // Sidebar on top (it never scrolls).
    p.rr(rect(0, 0, px(SIDE_W), rc.bottom), 0.0, SIDE);
    p.rr(rect(px(SIDE_W) - px(1).max(1), 0, px(SIDE_W), rc.bottom), 0.0, LINE);
    let bars = [0xF2C14Eu32, 0x2FBF71, 0x7C6CF2];
    for (n, c) in bars.iter().enumerate() {
        let x = px(22) + n as i32 * px(7);
        p.rr(rect(x, px(23), x + px(5), px(37)), 2.5 * k, *c);
    }
    p.text(u.f.logo, "AppTabs", rect(px(50), px(18), px(SIDE_W), px(42)), INK, ONE | DT_LEFT);
    for (n, (name, _, glyph)) in PAGES.iter().enumerate() {
        let y = px(66) + n as i32 * px(38);
        let r = rect(px(12), y, px(SIDE_W - 12), y + px(34));
        let sel = n == u.page;
        if sel {
            p.rr(r, 8.0 * k, ACC_SOFT);
        } else if u.hover == Some(Hit::Nav(n)) {
            p.rr(r, 8.0 * k, HOVER);
        }
        let col = if sel { ACC } else { INK };
        p.text(u.f.glyph, &glyph.to_string(), rect(r.left + px(10), r.top, r.left + px(30), r.bottom), if sel { ACC } else { SUB }, ONE | DT_LEFT);
        p.text(if sel { u.f.nav_sel } else { u.f.nav }, name, rect(r.left + px(36), r.top, r.right, r.bottom), col, ONE | DT_LEFT);
    }
    p.text(u.f.desc, concat!("AppTabs ", env!("CARGO_PKG_VERSION")), rect(px(22), rc.bottom - px(60), px(SIDE_W), rc.bottom - px(38)), SUB, ONE | DT_LEFT);
    p.text(u.f.desc, "Changes save automatically", rect(px(22), rc.bottom - px(40), px(SIDE_W), rc.bottom - px(16)), SUB, ONE | DT_LEFT);

    BitBlt(hdc, 0, 0, rc.right, rc.bottom, p.dib.dc, 0, 0, SRCCOPY);
    EndPaint(h, &ps);
}

unsafe fn paint_button(p: &mut P, r: RECT, label: &str, style: Btn, icon: Option<char>, hit: Hit) {
    let u = ui().unwrap();
    let k = u.k;
    let hot = u.hover == Some(hit);
    let down = hot && u.press == Some(hit);
    let (fill, text, border) = match style {
        Btn::Primary => (if down || hot { ACC_DOWN } else { ACC }, 0xFFFFFF, None),
        Btn::Soft => (if hot { ACC_SOFT_HOT } else { ACC_SOFT }, ACC, None),
        Btn::Ghost => (if down { 0xEDEDF0 } else if hot { HOVER } else { CARD }, INK, Some(TRACK)),
    };
    p.rr(r, 8.0 * k, fill);
    if let Some(b) = border {
        p.ring(r, 8.0 * k, b);
    }
    let font = if style == Btn::Primary { u.f.btn_bold } else { u.f.btn };
    let tw = text_w(u.mdc, font, label);
    let gw = if icon.is_some() { u.px(14) } else { 0 };
    let gap = if icon.is_some() && !label.is_empty() { u.px(6) } else { 0 };
    let total = gw + gap + tw;
    let mut x = r.left + ((r.right - r.left) - total) / 2;
    if let Some(g) = icon {
        p.text(u.f.glyph_small, &g.to_string(), rect(x, r.top, x + gw + u.px(4), r.bottom), text, ONE | DT_LEFT);
        x += gw + gap;
    }
    p.text(font, label, rect(x, r.top, x + tw + u.px(4), r.bottom), text, ONE | DT_LEFT);
}

unsafe fn paint_toggle(p: &mut P, r: RECT, on: bool) {
    let k = ui().unwrap().k;
    let (x, y, w, h) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
    let mut c = p.c();
    c.fill_rrect(x, y, w, h, h / 2.0, if on { ACC } else { RING }, 1.0);
    let d = 16.0 * k;
    let kx = if on { x + w - d - 3.0 * k } else { x + 3.0 * k };
    c.fill_rrect(kx, y + (h - d) / 2.0 + 0.5 * k, d, d, d / 2.0, 0x000000, 0.12);
    c.fill_rrect(kx, y + (h - d) / 2.0, d, d, d / 2.0, 0xFFFFFF, 1.0);
}

unsafe fn paint_keys(p: &mut P, keys: &[String], r: RECT, capturing: bool, hot: bool) {
    let u = ui().unwrap();
    let k = u.k;
    if capturing || keys.len() == 1 && keys[0] == "Click to set" {
        let col = if capturing { ACC } else { SUB };
        let fill = if capturing { ACC_SOFT } else if hot { HOVER } else { CARD };
        p.rr(r, 6.0 * k, fill);
        if !capturing {
            p.ring(r, 6.0 * k, TRACK);
        }
        p.text(u.f.chip, &keys[0], r, col, ONE | DT_CENTER);
        return;
    }
    let mut x = r.left;
    for key in keys {
        let w = (text_w(u.mdc, u.f.chip, key) + u.px(16)).max(u.px(26));
        let kr = rect(x, r.top, x + w, r.bottom);
        p.rr(rect(kr.left, kr.top + u.px(1), kr.right, kr.bottom + u.px(1)), 6.0 * k, TRACK);
        p.rr(kr, 6.0 * k, if hot { HOVER } else { CARD });
        p.ring(kr, 6.0 * k, TRACK);
        p.text(u.f.chip, key, kr, INK, ONE | DT_CENTER);
        x += w + u.px(4);
    }
}

unsafe fn paint_field(p: &mut P, i: usize, r: RECT) {
    let u = ui().unwrap();
    let k = u.k;
    let s = app().set.clone();
    let hot = u.hover == Some(Hit::Field(i));
    match &u.fields[i].kind {
        Kind::Slider { lo, hi, unit, get, .. } => {
            let v = get(&s);
            let t = ((v - lo) as f32 / (hi - lo).max(1) as f32).clamp(0.0, 1.0);
            let (tx, tw) = (r.left as f32, 160.0 * k);
            let cy = (r.top + r.bottom) as f32 / 2.0;
            {
                let mut c = p.c();
                c.fill_rrect(tx, cy - 2.0 * k, tw, 4.0 * k, 2.0 * k, TRACK, 1.0);
                c.fill_rrect(tx, cy - 2.0 * k, (tw * t).max(4.0 * k), 4.0 * k, 2.0 * k, ACC, 1.0);
                let d = if hot || u.sliding == Some(i) { 18.0 } else { 16.0 } * k;
                let kx = tx + tw * t - d / 2.0;
                c.fill_rrect(kx, cy - d / 2.0 + 1.0 * k, d, d, d / 2.0, 0x000000, 0.10);
                c.fill_rrect(kx, cy - d / 2.0, d, d, d / 2.0, 0xFFFFFF, 1.0);
                c.stroke_rrect(kx, cy - d / 2.0, d, d, d / 2.0, RING, 1.0);
            }
            let vr = rect(r.right - u.px(58), r.top + u.px(2), r.right, r.bottom - u.px(2));
            p.rr(vr, 7.0 * k, BG);
            p.text(u.f.value, &format!("{v} {unit}"), vr, INK, ONE | DT_CENTER);
        }
        Kind::Toggle { get, .. } => paint_toggle(p, r, get(&s)),
        Kind::Startup => paint_toggle(p, r, startup_enabled()),
        Kind::Seg { opts, get, .. } => {
            let sel = get(&s);
            p.rr(r, 9.0 * k, SEG_BG);
            let mut x = r.left + u.px(3);
            for (o, label) in opts.iter().enumerate() {
                let w = text_w(u.mdc, u.f.value, label) + u.px(28);
                let or = rect(x, r.top + u.px(3), x + w, r.bottom - u.px(3));
                if o == sel {
                    p.rr(rect(or.left, or.top + u.px(1), or.right, or.bottom + u.px(1)), 7.0 * k, 0xE2E2E6);
                    p.rr(or, 7.0 * k, CARD);
                } else if u.hover == Some(Hit::Seg(i, o)) {
                    p.rr(or, 7.0 * k, 0xE8E8EC);
                }
                p.text(u.f.value, label, or, if o == sel { INK } else { SUB }, ONE | DT_CENTER);
                x += w + u.px(2);
            }
        }
        Kind::Select { opts, get, .. } => {
            let list = opts();
            let v = list.get(get(&s)).cloned().unwrap_or_default();
            paint_select(p, r, &v, hot);
        }
        Kind::Font => paint_select(p, r, &s.font, hot),
        Kind::Keys => {
            let keys = keys_shown(KeyTarget::Main);
            paint_keys(p, &keys, r, u.keys == Some(KeyTarget::Main), hot);
        }
        Kind::Preview => paint_button(p, r, "Preview", Btn::Soft, Some(G_PLAY), Hit::Field(i)),
        Kind::Picker => {}
    }
}

unsafe fn paint_select(p: &mut P, r: RECT, value: &str, hot: bool) {
    let u = ui().unwrap();
    let k = u.k;
    p.rr(r, 8.0 * k, if hot { 0xFAFAFB } else { CARD });
    p.ring(r, 8.0 * k, if hot { RING } else { TRACK });
    p.text(u.f.btn, value, rect(r.left + u.px(12), r.top, r.right - u.px(30), r.bottom), INK, ONE | DT_LEFT | DT_END_ELLIPSIS);
    p.text(u.f.glyph_small, &G_CHEVRON.to_string(), rect(r.right - u.px(26), r.top, r.right - u.px(8), r.bottom), SUB, ONE | DT_CENTER);
}

/// A rounded square in the app's window colour with its icon.
unsafe fn paint_app_square(p: &mut P, exe: &str, fill: u32, x: i32, y: i32, size: i32, radius: f32) {
    let u = ui().unwrap();
    let r = rect(x, y, x + size, y + size);
    p.rr(r, radius, fill);
    if crate::pill::luma(fill) > 0.85 {
        p.ring(r, radius, TRACK);
    }
    let isz = (size as f32 * 0.56).round() as i32;
    let img = app_icon(exe, isz);
    if img.w > 0 {
        p.img(&img, x + (size - img.w) / 2, y + (size - img.h) / 2);
    }
    let _ = u;
}

unsafe fn paint_app_row(p: &mut P, i: usize, r: RECT) {
    let u = ui().unwrap();
    let Some(d) = app().docks.get(i) else { return };
    let k = u.k;
    let sq = u.px(36);
    paint_app_square(p, &d.e.exe, crate::fill_of(d, &app().set), r.left + u.px(16), r.top + (r.bottom - r.top - sq) / 2, sq, 10.0 * k);
    let tx = r.left + u.px(16) + sq + u.px(14);
    let cy = (r.top + r.bottom) / 2;
    let editing = matches!(u.edit, Some((EditTarget::App(e), _)) if e == i);
    if !editing {
        p.text(u.f.body_bold, &d.e.name, rect(tx, cy - u.px(19), r.right - u.px(250), cy), INK, ONE | DT_LEFT | DT_END_ELLIPSIS);
    }
    let running = d.alive();
    let dot = u.px(7);
    let dy = cy + u.px(10) - dot / 2;
    p.c().fill_rrect(tx as f32, dy as f32, dot as f32, dot as f32, dot as f32 / 2.0, if running { GREEN } else { OFF_DOT }, 1.0);
    let colour = match d.e.colour_by {
        None => "Same as Theme",
        Some(ColourBy::Window) => "Window colour",
        Some(ColourBy::Logo) => "Logo colour",
        Some(ColourBy::Custom) => "Custom colour",
    };
    let status = if running { format!("Running · {colour}") } else { format!("Not running · {colour}") };
    p.text(u.f.desc, &status, rect(tx + dot + u.px(6), cy + u.px(1), r.right - u.px(250), cy + u.px(19)), SUB, ONE | DT_LEFT | DT_END_ELLIPSIS);
}

unsafe fn paint_group_row(p: &mut P, g: usize, r: RECT) {
    let u = ui().unwrap();
    let Some(group) = app().groups.get(g) else { return };
    let k = u.k;
    let x = r.left + u.px(18);
    let top = r.top + u.px(14);
    let editing = matches!(u.edit, Some((EditTarget::Group(e), _)) if e == g);
    let nw = text_w(u.mdc, u.f.body_bold, &group.name);
    if !editing {
        p.text(u.f.body_bold, &group.name, rect(x, top, x + nw + u.px(4), top + u.px(22)), INK, ONE | DT_LEFT);
    }
    // Its shortcut, as small keys.
    let keys = keys_shown(KeyTarget::Group(g));
    let capturing = u.keys == Some(KeyTarget::Group(g));
    if capturing || !(keys.len() == 1 && keys[0] == "Click to set") {
        let kx = x + if editing { u.px(220) } else { nw + u.px(10) };
        let kr = rect(kx, top, kx + keys_w(&keys), top + u.px(22));
        paint_keys(p, &keys, kr, capturing, false);
    }
    // Its apps, as chips.
    let mut cx = x;
    let cy = top + u.px(30);
    let limit = r.right - u.px(200);
    let members: Vec<&crate::Dock> = group
        .members
        .iter()
        .filter_map(|m| app().docks.iter().find(|d| crate::target::same_path(&d.e.exe, m)))
        .collect();
    if members.is_empty() {
        p.text(u.f.desc, "No apps yet. Use ⋯ to add some.", rect(cx, cy, limit, cy + u.px(26)), SUB, ONE | DT_LEFT);
    }
    for d in members {
        let tw = text_w(u.mdc, u.f.chip, &d.e.name);
        let w = u.px(4) + u.px(18) + u.px(6) + tw + u.px(10);
        if cx + w > limit {
            p.text(u.f.chip, "…", rect(cx, cy, cx + u.px(20), cy + u.px(26)), SUB, ONE | DT_LEFT);
            break;
        }
        let chip = rect(cx, cy, cx + w, cy + u.px(26));
        p.rr(chip, 13.0 * k, BG);
        paint_app_square(p, &d.e.exe, crate::fill_of(d, &app().set), cx + u.px(4), cy + u.px(4), u.px(18), 9.0 * k);
        p.text(u.f.chip, &d.e.name, rect(cx + u.px(28), cy, chip.right, chip.bottom), INK, ONE | DT_LEFT);
        cx += w + u.px(6);
    }
}

unsafe fn paint_preview(p: &mut P, r: RECT) {
    let u = ui().unwrap();
    let k = u.k;
    let (x, y, w, h) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
    p.c().fill_shader(x, y, w, h, 12.0 * k, |px, py| {
        let t = (((px - x) / w + (py - y) / h) / 2.0).clamp(0.0, 1.0);
        crate::pill::mix(0x3A4A5C, 0x2C3846, t)
    });
    p.text(u.f.chip, "Preview", rect(r.left + u.px(16), r.top + u.px(12), r.right, r.top + u.px(30)), 0xC9D0D8, ONE | DT_LEFT);
    let (pw, ph) = ((r.right - r.left) - u.px(2), (r.bottom - r.top) - u.px(2));
    let px = crate::preview_tabs(pw, ph);
    if px.len() == (pw * ph) as usize {
        p.c().blit_raw(&px, pw, ph, r.left + u.px(1), r.top + u.px(1), 1.0);
    }
    if app().docks.is_empty() {
        p.text(u.f.desc, "Dock an app to see your tabs here.", r, 0xC9D0D8, ONE | DT_CENTER);
    }
}

// ------------------------------------------------------- tab colours ----

struct PickGeom {
    wheel: RECT,
    label: RECT,
    bright: RECT,
    sw: Vec<RECT>,
    hex_label: RECT,
    hex: RECT,
}

/// Where a colour picker's parts go inside `r`. The full one (Theme page)
/// has the wheel beside a column of brightness, swatches and hex; the
/// compact one (an app's colour menu) puts the swatches under the wheel.
unsafe fn pick_geom(r: RECT, compact: bool) -> PickGeom {
    let u = ui().unwrap();
    let px = |v: i32| u.px(v);
    let (d, wx, wy) = if compact { (px(120), r.left + px(10), r.top + px(4)) } else { (px(148), r.left + px(18), r.top + (r.bottom - r.top - px(148)) / 2) };
    let wheel = rect(wx, wy, wx + d, wy + d);
    let cx = wheel.right + if compact { px(16) } else { px(24) };
    let cr = r.right - if compact { px(10) } else { px(18) };
    let col_h = if compact { px(76) } else { px(114) };
    let top = wy + (d - col_h) / 2;
    let label = rect(cx, top, cr, top + px(16));
    let bright = rect(cx, top + px(22), cr, top + px(32));
    let hex_y = if compact { top + px(46) } else { top + px(84) };
    let hex_label = rect(cx, hex_y, cx + px(32), hex_y + px(30));
    let hex = rect(cx + px(36), hex_y, cx + px(36) + px(96), hex_y + px(30));
    let (n, sx, sy) = if compact { (8, r.left + px(10), wheel.bottom + px(12)) } else { (10, cx, top + px(46)) };
    let sw = (0..n).map(|k| {
        let x = sx + k as i32 * px(32);
        rect(x, sy, x + px(24), sy + px(24))
    }).collect();
    PickGeom { wheel, label, bright, sw, hex_label, hex }
}

/// The compact picker's height.
unsafe fn pick_compact_h() -> i32 {
    let u = ui().unwrap();
    u.px(4) + u.px(120) + u.px(12) + u.px(24) + u.px(8)
}

unsafe fn picker_hits(t: PickTarget, r: RECT, compact: bool, hits: &mut Vec<(RECT, Hit)>) {
    let u = ui().unwrap();
    let g = pick_geom(r, compact);
    hits.push((g.wheel, Hit::Wheel(t)));
    let b = g.bright;
    hits.push((rect(b.left - u.px(6), b.top - u.px(8), b.right + u.px(6), b.bottom + u.px(8)), Hit::Bright(t)));
    for (n, sr) in g.sw.iter().enumerate() {
        hits.push((*sr, Hit::Swatch(t, n)));
    }
    hits.push((g.hex, Hit::Hex(t)));
}

/// The colour a picker shows now.
unsafe fn pick_get(t: PickTarget) -> u32 {
    let a = app();
    match t {
        PickTarget::Theme => a.set.colour_custom,
        PickTarget::App(i) => a.docks.get(i).map_or(a.set.colour_custom, |d| d.e.custom.unwrap_or(crate::fill_of(d, &app().set))),
    }
}

/// Hue, saturation and value for the picker: the ones being dragged if
/// they still make this colour (so grey keeps its hue), else from the colour.
unsafe fn pick_hsv(t: PickTarget) -> (f32, f32, f32) {
    let u = ui().unwrap();
    let c = pick_get(t);
    if let Some((pt, h, s, v)) = u.pick {
        if pt == t && hsv_to_rgb(h, s, v) == c {
            return (h, s, v);
        }
    }
    rgb_to_hsv(c)
}

/// Set a picker's colour. `done`: the drag (or edit) is over, so save.
unsafe fn pick_set(t: PickTarget, c: u32, done: bool) {
    let u = ui().unwrap();
    match t {
        PickTarget::Theme => {
            let set = &mut app().set;
            if set.colour_custom != c || set.colour_by != ColourBy::Custom {
                set.colour_custom = c;
                set.colour_by = ColourBy::Custom;
                SetTimer(u.hwnd, T_SAVE, 400, None);
                recolor_soon();
            }
        }
        PickTarget::App(i) => {
            if let Some(d) = app().docks.get_mut(i) {
                d.e.custom = Some(c);
                d.e.colour_by = Some(ColourBy::Custom);
            }
            recolor_soon();
            if done {
                crate::save_docked();
            }
        }
    }
    InvalidateRect(u.hwnd, null(), 0);
}

static RECOLOR_DUE: AtomicBool = AtomicBool::new(false);

/// Repaint the tabs in their new colour within 40 ms: steady updates while
/// dragging on the wheel, never more often than that.
unsafe fn recolor_soon() {
    if !RECOLOR_DUE.swap(true, Ordering::Relaxed) {
        SetTimer(ui().unwrap().hwnd, T_RECOLOR, 40, None);
    }
}

/// The mouse is on a wheel or brightness bar: pick from where it is.
unsafe fn pick_from_xy(t: PickTarget, part: PickPart, x: i32, y: i32) {
    let u = ui().unwrap();
    let (mut h, mut s, mut v) = pick_hsv(t);
    match part {
        PickPart::Wheel => {
            let Some((r, _)) = u.hits.iter().find(|(_, hh)| *hh == Hit::Wheel(t)).copied() else { return };
            let rad = (r.right - r.left) as f32 / 2.0;
            let dx = x as f32 - (r.left as f32 + rad);
            let dy = y as f32 - (r.top as f32 + rad);
            h = dy.atan2(dx).to_degrees().rem_euclid(360.0);
            s = ((dx * dx + dy * dy).sqrt() / rad).min(1.0);
            if v < 0.08 {
                v = 1.0; // picking a hue on black would show nothing
            }
        }
        PickPart::Bright => {
            let Some((r, _)) = u.hits.iter().find(|(_, hh)| *hh == Hit::Bright(t)).copied() else { return };
            let (l, w) = (r.left + u.px(6), (r.right - r.left - u.px(12)).max(1));
            v = ((x - l) as f32 / w as f32).clamp(0.0, 1.0);
        }
    }
    u.pick = Some((t, h, s, v));
    pick_set(t, hsv_to_rgb(h, s, v), false);
}

unsafe fn circle(p: &mut P, cx: f32, cy: f32, d: f32, col: u32, alpha: f32) {
    p.c().fill_rrect(cx - d / 2.0, cy - d / 2.0, d, d, d / 2.0, col, alpha);
}

unsafe fn paint_picker(p: &mut P, t: PickTarget, r: RECT, compact: bool) {
    let u = ui().unwrap();
    let k = u.k;
    let g = pick_geom(r, compact);
    let (h, s, v) = pick_hsv(t);
    let cur = pick_get(t);
    // The wheel: hue around, white in the middle.
    let d = (g.wheel.right - g.wheel.left) as f32;
    let rad = d / 2.0;
    let (cx, cy) = (g.wheel.left as f32 + rad, g.wheel.top as f32 + rad);
    p.c().fill_shader(g.wheel.left as f32, g.wheel.top as f32, d, d, rad, |x, y| {
        let (dx, dy) = (x - cx, y - cy);
        hsv_to_rgb(dy.atan2(dx).to_degrees(), ((dx * dx + dy * dy).sqrt() / rad).min(1.0), 1.0)
    });
    // Its marker, filled with the picked colour.
    let a = h.to_radians();
    let (mx, my) = (cx + a.cos() * s * rad, cy + a.sin() * s * rad);
    circle(p, mx, my + 1.0 * k, 26.0 * k, 0x000000, 0.12);
    circle(p, mx, my, 24.0 * k, 0xFFFFFF, 1.0);
    circle(p, mx, my, 18.0 * k, cur, 1.0);
    // Brightness: black to the full colour.
    p.text(u.f.desc, "Brightness", g.label, SUB, ONE | DT_LEFT);
    let b = g.bright;
    let (bl, bw) = (b.left as f32, (b.right - b.left) as f32);
    let full = hsv_to_rgb(h, s, 1.0);
    p.c().fill_shader(bl, b.top as f32, bw, (b.bottom - b.top) as f32, 5.0 * k, |x, _| mix(0x000000, full, ((x - bl) / bw).clamp(0.0, 1.0)));
    let tx = bl + bw * v;
    let ty = (b.top + b.bottom) as f32 / 2.0;
    circle(p, tx, ty + 1.0 * k, 20.0 * k, 0x000000, 0.12);
    circle(p, tx, ty, 18.0 * k, 0xFFFFFF, 1.0);
    p.c().stroke_rrect(tx - 9.0 * k, ty - 9.0 * k, 18.0 * k, 18.0 * k, 9.0 * k, RING, 1.0);
    // Swatches.
    for (n, sr) in g.sw.iter().enumerate() {
        let col = PRESETS[n];
        let (sx, sy) = ((sr.left + sr.right) as f32 / 2.0, (sr.top + sr.bottom) as f32 / 2.0);
        let sd = (sr.right - sr.left) as f32;
        if col == cur {
            circle(p, sx, sy, sd + 8.0 * k, ACC, 1.0);
            circle(p, sx, sy, sd + 4.0 * k, 0xFFFFFF, 1.0);
        } else if u.hover == Some(Hit::Swatch(t, n)) {
            circle(p, sx, sy, sd + 4.0 * k, TRACK, 1.0);
        }
        circle(p, sx, sy, sd, col, 1.0);
        if luma(col) > 0.9 {
            p.c().stroke_rrect(sx - sd / 2.0, sy - sd / 2.0, sd, sd, sd / 2.0, TRACK, 1.0);
        }
    }
    // Hex.
    p.text(u.f.desc, "Hex", g.hex_label, SUB, ONE | DT_LEFT);
    let hot = u.hover == Some(Hit::Hex(t));
    p.rr(g.hex, 7.0 * k, CARD);
    p.ring(g.hex, 7.0 * k, if hot { RING } else { TRACK });
    let editing = matches!(u.edit, Some((EditTarget::Hex(e), _)) if e == t);
    if !editing {
        p.text(u.f.value, &format!("#{cur:06X}"), rect(g.hex.left + u.px(10), g.hex.top, g.hex.right, g.hex.bottom), INK, ONE | DT_LEFT);
    }
}

/// The colour button on an app's row.
unsafe fn paint_colour_dot(p: &mut P, i: usize, r: RECT) {
    let u = ui().unwrap();
    let k = u.k;
    let Some(d) = app().docks.get(i) else { return };
    let open = u.colour_pop == Some(i);
    let hot = u.hover == Some(Hit::AppColour(i));
    if open {
        p.c().fill_rrect(r.left as f32 - 3.0 * k, r.top as f32 - 3.0 * k, (r.right - r.left) as f32 + 6.0 * k, (r.bottom - r.top) as f32 + 6.0 * k, 11.0 * k, ACC_SOFT, 1.0);
    }
    p.rr(r, 8.0 * k, if hot { HOVER } else { CARD });
    p.ring(r, 8.0 * k, TRACK);
    let (cx, cy) = ((r.left + r.right) as f32 / 2.0, (r.top + r.bottom) as f32 / 2.0);
    circle(p, cx, cy, 16.0 * k, crate::fill_of(d, &app().set), 1.0);
    p.c().stroke_rrect(cx - 8.0 * k, cy - 8.0 * k, 16.0 * k, 16.0 * k, 8.0 * k, if luma(crate::fill_of(d, &app().set)) > 0.85 { RING } else { 0x000000 }, if luma(crate::fill_of(d, &app().set)) > 0.85 { 1.0 } else { 0.08 });
}

struct PopGeom {
    r: RECT,
    opts: Vec<RECT>,
    footer: RECT,
    picker: Option<RECT>,
}

const POP_OPTS: [(&str, &str); 4] = [("Same as Theme", ""), ("App window", ""), ("App logo", ""), ("Custom", "Pick any colour")];

/// App `i`'s colour menu, hanging below its colour button (or above it,
/// if there's no room below).
unsafe fn pop_geom(i: usize, dot: RECT, win_h: i32) -> PopGeom {
    let u = ui().unwrap();
    let px = |v: i32| u.px(v);
    let custom = app().docks.get(i).is_some_and(|d| d.e.colour_by == Some(ColourBy::Custom));
    let w = if custom { px(340) } else { px(300) };
    let foot_h = if custom { pick_compact_h() + px(4) } else { px(40) };
    let h = px(8) + px(28) + px(46) * 4 + foot_h + px(8);
    let left = (dot.right - w).max(px(MAIN_X) - px(20));
    let mut top = dot.bottom + px(6);
    if top + h > win_h - px(8) && dot.top - px(6) - h >= px(8) {
        top = dot.top - px(6) - h;
    }
    let r = rect(left, top, left + w, top + h);
    let mut y = top + px(8) + px(28);
    let mut opts = Vec::new();
    for _ in 0..4 {
        opts.push(rect(left + px(8), y, r.right - px(8), y + px(46)));
        y += px(46);
    }
    let footer = rect(left + px(8), y, r.right - px(8), y + foot_h);
    let picker = custom.then(|| rect(footer.left, footer.top + px(4), footer.right, footer.top + px(4) + pick_compact_h()));
    PopGeom { r, opts, footer, picker }
}

/// Which option an app's colour menu has chosen (0 Same as Theme, 1 window,
/// 2 logo, 3 custom).
fn pop_choice(d: &crate::Dock) -> usize {
    match d.e.colour_by {
        None => 0,
        Some(ColourBy::Window) => 1,
        Some(ColourBy::Logo) => 2,
        Some(ColourBy::Custom) => 3,
    }
}

unsafe fn paint_colour_pop(p: &mut P, i: usize, r: RECT) {
    let u = ui().unwrap();
    let k = u.k;
    let Some(d) = app().docks.get(i) else { return };
    let mut rc: RECT = zeroed();
    GetClientRect(u.hwnd, &mut rc);
    let Some(dot) = u.hits.iter().find(|(_, h)| *h == Hit::AppColour(i)).map(|(r, _)| *r) else { return };
    let g = pop_geom(i, dot, rc.bottom);
    let (x, y, w, h) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
    p.c().shadow_rrect(x, y + 6.0 * k, w, h, 12.0 * k, 22.0 * k, 0.16);
    p.rr(r, 12.0 * k, CARD);
    p.ring(r, 12.0 * k, LINE);
    let name = d.e.name.trim().to_string();
    p.text(u.f.caps, &format!("COLOUR FOR {}", name.to_uppercase()), rect(r.left + u.px(18), r.top + u.px(8), r.right - u.px(12), r.top + u.px(36)), SUB, ONE | DT_LEFT | DT_END_ELLIPSIS);
    let theme = match app().set.colour_by {
        ColourBy::Window => "Currently: app window".to_string(),
        ColourBy::Logo => "Currently: app logo".to_string(),
        ColourBy::Custom => format!("Currently: custom #{:06X}", app().set.colour_custom),
    };
    let subs = [
        theme,
        format!("Taken from {name}’s window"),
        if d.logo.is_some() { format!("{name}’s main logo colour") } else { "No logo colour found, uses the window’s".to_string() },
        POP_OPTS[3].1.to_string(),
    ];
    let sel = pop_choice(d);
    for (o, orr) in g.opts.iter().enumerate() {
        if o == sel {
            p.rr(*orr, 8.0 * k, ACC_SOFT);
        } else if u.hover == Some(Hit::PopOpt(i, o)) {
            p.rr(*orr, 8.0 * k, HOVER);
        }
        let (rx, ry) = (orr.left as f32 + 18.0 * k, (orr.top + orr.bottom) as f32 / 2.0);
        if o == sel {
            circle(p, rx, ry, 16.0 * k, ACC, 1.0);
            circle(p, rx, ry, 6.0 * k, 0xFFFFFF, 1.0);
        } else {
            circle(p, rx, ry, 16.0 * k, OFF_DOT, 1.0);
            circle(p, rx, ry, 13.0 * k, CARD, 1.0);
        }
        let tx = orr.left + u.px(36);
        let cy = (orr.top + orr.bottom) / 2;
        p.text(u.f.btn, POP_OPTS[o].0, rect(tx, cy - u.px(18), orr.right - u.px(8), cy), INK, ONE | DT_LEFT);
        p.text(u.f.desc, &subs[o], rect(tx, cy, orr.right - u.px(8), cy + u.px(17)), SUB, ONE | DT_LEFT | DT_END_ELLIPSIS);
    }
    match g.picker {
        Some(pr) => paint_picker(p, PickTarget::App(i), pr, true),
        None => {
            let f = g.footer;
            let cy = (f.top + f.bottom) as f32 / 2.0;
            let fill = crate::fill_of(d, &app().set);
            circle(p, f.left as f32 + 20.0 * k, cy, 20.0 * k, fill, 1.0);
            if luma(fill) > 0.85 {
                p.c().stroke_rrect(f.left as f32 + 10.0 * k, cy - 10.0 * k, 20.0 * k, 20.0 * k, 10.0 * k, RING, 1.0);
            }
            let hex = format!("#{fill:06X}");
            let hx = f.left + u.px(38);
            let hw = text_w(u.mdc, u.f.value, &hex);
            p.text(u.f.value, &hex, rect(hx, f.top, hx + hw + u.px(4), f.bottom), INK, ONE | DT_LEFT);
            let from = match sel {
                0 => "from Theme",
                1 => "from the window",
                _ => "from the logo",
            };
            p.text(u.f.desc, from, rect(hx + hw + u.px(8), f.top, f.right, f.bottom), SUB, ONE | DT_LEFT);
        }
    }
}

/// An option in an app's colour menu was clicked.
unsafe fn pop_choose(i: usize, o: usize) {
    let Some(d) = app().docks.get_mut(i) else { return };
    let before = d.e.colour_by;
    d.e.colour_by = match o {
        0 => None,
        1 => Some(ColourBy::Window),
        2 => Some(ColourBy::Logo),
        _ => Some(ColourBy::Custom),
    };
    // Custom starts from the colour the tab has now.
    if o == 3 && d.e.custom.is_none() {
        d.e.custom = Some(crate::fill_of(d, &app().set));
    }
    if d.e.colour_by != before {
        crate::save_docked();
        crate::recolor_all();
    }
    invalidate();
}

// --------------------------------------------------------------- input ----

unsafe fn hit_at(x: i32, y: i32) -> Option<Hit> {
    let u = ui().unwrap();
    // Content above the page's scroll area can't be clicked under the sidebar.
    u.hits.iter().rev().find(|(r, _)| inside(r, x, y)).map(|(_, h)| *h)
}

/// A value changed: apply it shortly (live) and schedule a save.
unsafe fn changed() {
    let Some(u) = ui() else { return };
    SetTimer(u.hwnd, T_APPLY, 60, None);
    SetTimer(u.hwnd, T_SAVE, 400, None);
    InvalidateRect(u.hwnd, null(), 0);
}

unsafe fn set_slider_from_x(i: usize, x: i32) {
    let u = ui().unwrap();
    let Some((r, _)) = u.hits.iter().find(|(_, h)| *h == Hit::Field(i)).copied() else { return };
    let Kind::Slider { lo, hi, get, set, .. } = u.fields[i].kind else { return };
    let tx = r.left + u.px(8);
    let t = ((x - tx) as f32 / (160.0 * u.k)).clamp(0.0, 1.0);
    let range = hi - lo;
    // Round to a friendly step.
    let step = if range >= 1000 { 10 } else if range >= 200 { 5 } else { 1 };
    let v = (lo + ((t * range as f32) / step as f32).round() as i32 * step).clamp(lo, hi);
    if get(&app().set) != v {
        set(&mut app().set, v);
        changed();
    }
}

unsafe fn show_page(p: usize) {
    let Some(u) = ui() else { return };
    end_edit(true);
    u.keys = None;
    u.colour_pop = None;
    u.page = p;
    u.scroll = 0;
    crash::crumb(format!("settings: page {}", PAGES[p].0));
    InvalidateRect(u.hwnd, null(), 0);
}

unsafe fn scroll_by(dy: i32) {
    let u = ui().unwrap();
    let mut rc: RECT = zeroed();
    GetClientRect(u.hwnd, &mut rc);
    let max = (u.content_h - rc.bottom).max(0);
    let s = (u.scroll + dy).clamp(0, max);
    if s != u.scroll {
        end_edit(true);
        u.scroll = s;
        InvalidateRect(u.hwnd, null(), 0);
    }
}

unsafe fn click(hit: Hit) {
    let u = ui().unwrap();
    // A click anywhere ends shortcut capture.
    let was_capturing = u.keys.take();
    match hit {
        Hit::Nav(p) => show_page(p),
        Hit::Seg(i, o) => {
            if let Kind::Seg { set, .. } = u.fields[i].kind {
                set(&mut app().set, o);
                changed();
            }
        }
        Hit::Field(i) => match &u.fields[i].kind {
            Kind::Toggle { get, set } => {
                let v = !get(&app().set);
                set(&mut app().set, v);
                changed();
            }
            Kind::Startup => {
                set_startup(!startup_enabled());
                invalidate();
            }
            Kind::Select { opts, get, .. } => {
                let list = opts();
                let sel = get(&app().set);
                let items = list.iter().enumerate().map(|(n, s)| PItem::Item { label: s.clone(), check: Some(n == sel), danger: false }).collect();
                open_popup(hit, PopKind::Select(i), items, false);
            }
            Kind::Font => {
                let cur = app().set.font.clone();
                let mut list = installed_fonts();
                list.retain(|f| !f.eq_ignore_ascii_case("Inter"));
                list.insert(0, "Inter".to_string());
                let items = list.iter().map(|s| PItem::Item { label: s.clone(), check: Some(s.eq_ignore_ascii_case(&cur)), danger: false }).collect();
                open_popup(hit, PopKind::Font(list), items, true);
            }
            Kind::Keys => {
                if was_capturing != Some(KeyTarget::Main) {
                    u.keys = Some(KeyTarget::Main);
                    SetFocus(u.hwnd);
                }
                invalidate();
            }
            Kind::Preview => crate::preview(),
            Kind::Slider { .. } | Kind::Seg { .. } | Kind::Picker => {}
        },
        Hit::Dock => {
            let skip: Vec<HWND> = app().docks.iter().map(|d| d.hwnd).collect();
            let wins = crate::target::dockable(windows_sys::Win32::System::Threading::GetCurrentProcessId(), &skip);
            let mut items = vec![PItem::Head("Open windows".into())];
            if wins.is_empty() {
                items.push(PItem::Head("No open windows to dock".into()));
            }
            for (_, title, exe) in &wins {
                let prog = std::path::Path::new(exe).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let t: String = title.chars().take(36).collect();
                items.push(PItem::Item { label: format!("{t}  ·  {prog}"), check: None, danger: false });
            }
            open_popup(hit, PopKind::Dock(wins.into_iter().map(|w| w.0).collect()), items, false);
        }
        Hit::NewGroup => {
            app().groups.push(Group { name: "New group".into(), hotkey: "none".into(), members: Vec::new() });
            crate::save_groups();
            invalidate();
            let g = app().groups.len() - 1;
            begin_edit(EditTarget::Group(g));
        }
        Hit::AppRename(i) => begin_edit(EditTarget::App(i)),
        Hit::AppUndock(i) => {
            crate::undock(i);
            invalidate();
        }
        Hit::GroupLaunch(g) => crate::launch_group(g),
        Hit::Swatch(t, n) => {
            u.pick = None;
            pick_set(t, PRESETS[n], true);
            if let PickTarget::App(_) = t {
                crate::recolor_all();
            }
        }
        Hit::Hex(t) => begin_edit(EditTarget::Hex(t)),
        Hit::AppColour(i) => {
            u.colour_pop = if u.colour_pop == Some(i) { None } else { Some(i) };
            u.pick = None;
            invalidate();
        }
        Hit::PopOpt(i, o) => pop_choose(i, o),
        Hit::Wheel(_) | Hit::Bright(_) | Hit::PopBg => {}
        Hit::GroupMore(g) => {
            let Some(group) = app().groups.get(g) else { return };
            let mut items = vec![PItem::Head("Apps in this group".into())];
            for d in &app().docks {
                let on = group.members.iter().any(|m| crate::target::same_path(m, &d.e.exe));
                items.push(PItem::Item { label: d.e.name.clone(), check: Some(on), danger: false });
            }
            if app().docks.is_empty() {
                items.push(PItem::Head("Dock some apps first".into()));
            }
            items.push(PItem::Sep);
            items.push(PItem::Item { label: "Rename…".into(), check: None, danger: false });
            items.push(PItem::Item { label: "Set shortcut…".into(), check: None, danger: false });
            items.push(PItem::Sep);
            items.push(PItem::Item { label: "Delete group".into(), check: None, danger: true });
            open_popup(hit, PopKind::Group(g), items, false);
        }
    }
}

// ------------------------------------------------------- shortcut keys ----

/// A key pressed while a shortcut box is listening. Returns true if used.
unsafe fn capture_key(vk: u32) -> bool {
    let Some(u) = ui() else { return false };
    let Some(target) = u.keys else { return false };
    const VK_ESCAPE: u32 = 0x1B;
    const VK_BACK: u32 = 0x08;
    const VK_DELETE: u32 = 0x2E;
    if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
        return true; // just a modifier so far
    }
    let value = match vk {
        VK_ESCAPE => {
            u.keys = None;
            invalidate();
            return true;
        }
        VK_BACK | VK_DELETE => "none".to_string(),
        _ => {
            let key = match vk {
                0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).map(|c| c.to_string()),
                0x70..=0x87 => Some(format!("F{}", vk - 0x70 + 1)),
                0x20 => Some("Space".into()),
                0x09 => Some("Tab".into()),
                0xC0 => Some("`".into()),
                _ => None,
            };
            let Some(key) = key else { return true };
            let down = |k: i32| GetKeyState(k) < 0;
            let mut s = String::new();
            if down(0x11) {
                s.push_str("Ctrl+");
            }
            if down(0x12) {
                s.push_str("Alt+");
            }
            if down(0x10) {
                s.push_str("Shift+");
            }
            if down(0x5B) || down(0x5C) {
                s.push_str("Win+");
            }
            if s.is_empty() && !(0x70..=0x87).contains(&vk) {
                return true; // a plain letter would get in the way of typing
            }
            s.push_str(&key);
            s
        }
    };
    u.keys = None;
    match target {
        KeyTarget::Main => {
            app().set.hotkey = value;
            changed();
        }
        KeyTarget::Group(g) => {
            if let Some(gr) = app().groups.get_mut(g) {
                gr.hotkey = value;
                crate::save_groups();
            }
            invalidate();
        }
    }
    true
}

// --------------------------------------------------------- inline edit ----

unsafe fn begin_edit(t: EditTarget) {
    end_edit(true);
    layout();
    let u = ui().unwrap();
    let (r, text) = match t {
        EditTarget::App(i) => {
            let Some(d) = app().docks.get(i) else { return };
            let Some((_, rr)) = u.draws.iter().find_map(|d| if let Draw::App(n, r) = d { (*n == i).then_some(((), *r)) } else { None }) else { return };
            let tx = rr.left + u.px(16) + u.px(36) + u.px(14);
            let cy = (rr.top + rr.bottom) / 2;
            (rect(tx - u.px(4), cy - u.px(22), tx + u.px(240), cy + u.px(2)), d.e.name.clone())
        }
        EditTarget::Group(g) => {
            let Some(gr) = app().groups.get(g) else { return };
            let Some((_, rr)) = u.draws.iter().find_map(|d| if let Draw::Group(n, r) = d { (*n == g).then_some(((), *r)) } else { None }) else { return };
            let x = rr.left + u.px(18);
            let top = rr.top + u.px(12);
            (rect(x - u.px(4), top, x + u.px(210), top + u.px(26)), gr.name.clone())
        }
        EditTarget::Hex(pt) => {
            let Some((hr, _)) = u.hits.iter().find(|(_, h)| *h == Hit::Hex(pt)).copied() else { return };
            (rect(hr.left + u.px(4), hr.top + u.px(5), hr.right - u.px(4), hr.bottom - u.px(5)), format!("#{:06X}", pick_get(pt)))
        }
    };
    let font = if matches!(t, EditTarget::Hex(_)) { u.f.value } else { u.f.body_bold };
    let cls = wide("EDIT");
    let tw = wide(&text);
    let e = CreateWindowExW(
        0,
        cls.as_ptr(),
        tw.as_ptr(),
        WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32 | if matches!(t, EditTarget::Hex(_)) { 0 } else { WS_BORDER },
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        u.hwnd,
        ID_EDIT as HMENU,
        GetModuleHandleW(null()),
        null(),
    );
    SendMessageW(e, WM_SETFONT, font as usize, 0);
    SendMessageW(e, 0x00D3 /* EM_SETMARGINS */, 3, (u.px(4) | (u.px(4) << 16)) as isize);
    SendMessageW(e, EM_SETSEL, 0, -1);
    SetFocus(e);
    u.edit = Some((t, e));
    invalidate();
}

unsafe fn end_edit(commit: bool) {
    let Some(u) = ui() else { return };
    let Some((t, e)) = u.edit.take() else { return };
    let len = GetWindowTextLengthW(e);
    let mut buf = vec![0u16; len as usize + 1];
    GetWindowTextW(e, buf.as_mut_ptr(), len + 1);
    let text = from_wide(&buf).trim().to_string();
    DestroyWindow(e);
    if commit && !text.is_empty() {
        match t {
            EditTarget::App(i) => crate::rename_dock(i, &text),
            EditTarget::Hex(pt) => {
                if let Some(c) = crate::settings::parse_hex(&text) {
                    ui().unwrap().pick = None;
                    pick_set(pt, c, true);
                    if let PickTarget::App(_) = pt {
                        crate::recolor_all();
                    }
                }
            }
            EditTarget::Group(g) => {
                if let Some(gr) = app().groups.get_mut(g) {
                    if gr.name != text {
                        gr.name = text;
                        crate::save_groups();
                    }
                }
            }
        }
    }
    if let Some(u) = ui() {
        SetFocus(u.hwnd);
    }
    invalidate();
}

// --------------------------------------------------------------- popup ----

enum PItem {
    Head(String),
    Item { label: String, check: Option<bool>, danger: bool },
    Sep,
}

enum PopKind {
    Select(usize),
    Font(Vec<String>),
    Dock(Vec<HWND>),
    Group(usize),
}

struct Popup {
    hwnd: HWND,
    items: Vec<PItem>,
    kind: PopKind,
    hover: Option<usize>,
    scroll: i32,
    /// Show each font name in its own font.
    fonts: bool,
    font_cache: HashMap<String, HFONT>,
}

static POPUP: AtomicPtr<Popup> = AtomicPtr::new(null_mut());

#[allow(clippy::mut_from_ref)]
fn popup() -> Option<&'static mut Popup> {
    let p = POPUP.load(Ordering::Relaxed);
    (!p.is_null()).then(|| unsafe { &mut *p })
}

unsafe fn item_h(it: &PItem) -> i32 {
    let u = ui().unwrap();
    match it {
        PItem::Head(_) => u.px(28),
        PItem::Item { .. } => u.px(34),
        PItem::Sep => u.px(9),
    }
}

const POP_MAX_H: i32 = 380;

unsafe fn open_popup(anchor: Hit, kind: PopKind, items: Vec<PItem>, fonts: bool) {
    close_popup();
    let u = ui().unwrap();
    let Some((ar, _)) = u.hits.iter().find(|(_, h)| *h == anchor).copied() else { return };
    let w = match kind {
        PopKind::Select(_) | PopKind::Font(_) => (ar.right - ar.left).max(u.px(220)),
        PopKind::Dock(_) => u.px(340),
        PopKind::Group(_) => u.px(230),
    };
    let content: i32 = items.iter().map(|i| item_h(i)).sum::<i32>() + u.px(12);
    let h = content.min(u.px(POP_MAX_H));
    let mut pt = POINT { x: match kind {
        PopKind::Group(_) | PopKind::Dock(_) => ar.right - w,
        _ => ar.left,
    }, y: ar.bottom + u.px(6) };
    ClientToScreen(u.hwnd, &mut pt);
    // Keep it on screen: open upward if there's no room below.
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi);
    if pt.y + h > mi.rcWork.bottom {
        let mut top = POINT { x: 0, y: ar.top - u.px(6) - h };
        ClientToScreen(u.hwnd, &mut top);
        pt.y = top.y.max(mi.rcWork.top);
    }
    // Start scrolled to the chosen item in long lists.
    let mut scroll = 0;
    if content > h {
        let mut y = u.px(6);
        for it in &items {
            if let PItem::Item { check: Some(true), .. } = it {
                if matches!(kind, PopKind::Select(_) | PopKind::Font(_)) {
                    scroll = (y - h / 2).clamp(0, content - h);
                }
                break;
            }
            y += item_h(it);
        }
    }
    let pop = Box::new(Popup { hwnd: null_mut(), items, kind, hover: None, scroll, fonts, font_cache: HashMap::new() });
    POPUP.store(Box::into_raw(pop), Ordering::Relaxed);
    let cls = wide(POPUP_CLASS);
    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, cls.as_ptr(), cls.as_ptr(), WS_POPUP, pt.x, pt.y, w, h, u.hwnd, null_mut(), GetModuleHandleW(null()), null());
    popup().unwrap().hwnd = hwnd;
    let round: u32 = 3; // DWMWCP_ROUNDSMALL
    DwmSetWindowAttribute(hwnd, 33, &round as *const u32 as _, 4);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
}

unsafe fn close_popup() {
    let p = POPUP.swap(null_mut(), Ordering::Relaxed);
    if p.is_null() {
        return;
    }
    let pop = Box::from_raw(p);
    for f in pop.font_cache.values() {
        DeleteObject(*f as HGDIOBJ);
    }
    DestroyWindow(pop.hwnd);
}

/// Which item is at y (in the popup's client coordinates)?
unsafe fn popup_item_at(y: i32) -> Option<usize> {
    let pop = popup()?;
    let mut top = ui()?.px(6) - pop.scroll;
    for (n, it) in pop.items.iter().enumerate() {
        let h = item_h(it);
        if y >= top && y < top + h {
            return matches!(it, PItem::Item { .. }).then_some(n);
        }
        top += h;
    }
    None
}

unsafe fn paint_popup(h: HWND) {
    let Some(pop) = popup() else { return };
    let u = ui().unwrap();
    let k = u.k;
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(h, &mut ps);
    let mut rc: RECT = zeroed();
    GetClientRect(h, &mut rc);
    let mut p = P { dib: Dib::new(rc.right, rc.bottom) };
    p.dib.pixels().fill(0xFF00_0000 | CARD);
    let mut y = u.px(6) - pop.scroll;
    let item_font = |pop: &mut Popup, label: &str| -> HFONT {
        if !pop.fonts {
            return u.f.btn;
        }
        *pop.font_cache.entry(label.to_string()).or_insert_with(|| create_ui_font(label, u.px(14), 400))
    };
    for n in 0..pop.items.len() {
        let ih = item_h(&pop.items[n]);
        if y + ih < 0 || y > rc.bottom {
            y += ih;
            continue;
        }
        match &pop.items[n] {
            PItem::Head(t) => {
                p.text(u.f.caps, &t.to_uppercase(), rect(u.px(14), y, rc.right - u.px(10), y + ih), SUB, ONE | DT_LEFT);
            }
            PItem::Sep => p.rr(rect(u.px(10), y + ih / 2, rc.right - u.px(10), y + ih / 2 + u.px(1).max(1)), 0.0, LINE),
            PItem::Item { label, check, danger } => {
                let (label, check, danger) = (label.clone(), *check, *danger);
                let r = rect(u.px(6), y, rc.right - u.px(6), y + ih);
                if pop.hover == Some(n) {
                    p.rr(r, 6.0 * k, HOVER);
                }
                let mut x = r.left + u.px(10);
                if let Some(on) = check {
                    if on {
                        p.text(u.f.glyph_small, &G_CHECK.to_string(), rect(x, r.top, x + u.px(16), r.bottom), ACC, ONE | DT_LEFT);
                    }
                    x += u.px(24);
                }
                let font = item_font(pop, &label);
                p.text(font, &label, rect(x, r.top, r.right - u.px(10), r.bottom), if danger { DANGER } else { INK }, ONE | DT_LEFT | DT_END_ELLIPSIS);
            }
        }
        y += ih;
    }
    p.ring(rect(0, 0, rc.right, rc.bottom), 0.0, LINE);
    BitBlt(hdc, 0, 0, rc.right, rc.bottom, p.dib.dc, 0, 0, SRCCOPY);
    EndPaint(h, &ps);
}

/// An item was chosen in the popup.
unsafe fn popup_pick(n: usize) {
    let Some(pop) = popup() else { return };
    let label = match &pop.items[n] {
        PItem::Item { label, .. } => label.clone(),
        _ => return,
    };
    // Index among the real items (not headers/separators).
    let idx = pop.items[..n].iter().filter(|i| matches!(i, PItem::Item { .. })).count();
    match &pop.kind {
        PopKind::Select(i) => {
            let i = *i;
            close_popup();
            if let Kind::Select { set, .. } = ui().unwrap().fields[i].kind {
                set(&mut app().set, idx);
                changed();
            }
        }
        PopKind::Font(list) => {
            let name = list.get(idx).cloned().unwrap_or(label);
            close_popup();
            app().set.font = name;
            changed();
        }
        PopKind::Dock(wins) => {
            let h = wins.get(idx).copied();
            close_popup();
            if let Some(h) = h {
                if IsWindow(h) != 0 {
                    crate::dock_window(h);
                }
            }
        }
        PopKind::Group(g) => {
            let g = *g;
            let ndocks = app().docks.len();
            if idx < ndocks {
                // Tick or untick an app; the menu stays open for more.
                let exe = app().docks[idx].e.exe.clone();
                if let Some(gr) = app().groups.get_mut(g) {
                    if let Some(pos) = gr.members.iter().position(|m| crate::target::same_path(m, &exe)) {
                        gr.members.remove(pos);
                    } else {
                        gr.members.push(exe);
                    }
                    let on = gr.members.iter().any(|m| crate::target::same_path(m, &app().docks[idx].e.exe));
                    if let PItem::Item { check, .. } = &mut popup().unwrap().items[n] {
                        *check = Some(on);
                    }
                }
                crate::save_groups();
                InvalidateRect(popup().unwrap().hwnd, null(), 0);
                invalidate();
                return;
            }
            close_popup();
            match idx - ndocks {
                0 => begin_edit(EditTarget::Group(g)),
                1 => {
                    let u = ui().unwrap();
                    u.keys = Some(KeyTarget::Group(g));
                    SetFocus(u.hwnd);
                    invalidate();
                }
                _ => {
                    if g < app().groups.len() {
                        app().groups.remove(g);
                        crate::save_groups();
                        invalidate();
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn popup_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_popup(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let n = popup_item_at(y_lparam(lp));
            if let Some(pop) = popup() {
                if pop.hover != n {
                    pop.hover = n;
                    InvalidateRect(h, null(), 0);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if let Some(n) = popup_item_at(y_lparam(lp)) {
                popup_pick(n);
            }
            0
        }
        WM_MOUSEWHEEL => {
            if let (Some(pop), Some(u)) = (popup(), ui()) {
                let content: i32 = pop.items.iter().map(|i| item_h(i)).sum::<i32>() + u.px(12);
                let mut rc: RECT = zeroed();
                GetClientRect(h, &mut rc);
                let delta = hiword_i16(wp);
                pop.scroll = (pop.scroll - delta * u.px(34) * 3 / 120).clamp(0, (content - rc.bottom).max(0));
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_KEYDOWN => {
            let Some(pop) = popup() else { return 0 };
            let items: Vec<usize> = (0..pop.items.len()).filter(|&n| matches!(pop.items[n], PItem::Item { .. })).collect();
            match wp as u32 {
                0x1B => close_popup(),
                0x0D => {
                    if let Some(n) = pop.hover {
                        popup_pick(n);
                    }
                }
                0x26 | 0x28 => {
                    let cur = pop.hover.and_then(|h| items.iter().position(|&n| n == h));
                    let next = match (cur, wp as u32 == 0x28) {
                        (None, _) => 0,
                        (Some(c), true) => (c + 1).min(items.len().saturating_sub(1)),
                        (Some(c), false) => c.saturating_sub(1),
                    };
                    pop.hover = items.get(next).copied();
                    InvalidateRect(h, null(), 0);
                }
                _ => {}
            }
            0
        }
        WM_ACTIVATE => {
            if loword(wp) == 0 {
                // Clicked elsewhere: close (after this message is done).
                PostMessageW(h, WM_CLOSE, 0, 0);
            }
            0
        }
        WM_CLOSE => {
            if popup().is_some_and(|p| p.hwnd == h) {
                close_popup();
            } else {
                DestroyWindow(h);
            }
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn installed_fonts() -> Vec<String> {
    unsafe extern "system" fn cb(lf: *const LOGFONTW, _tm: *const TEXTMETRICW, _ty: u32, lp: LPARAM) -> i32 {
        let name = from_wide(&(*lf).lfFaceName);
        if !name.starts_with('@') && !name.is_empty() {
            (*(lp as *mut Vec<String>)).push(name);
        }
        1
    }
    let mut v: Vec<String> = Vec::new();
    unsafe {
        let dc = GetDC(null_mut());
        let mut lf: LOGFONTW = zeroed();
        lf.lfCharSet = DEFAULT_CHARSET;
        EnumFontFamiliesExW(dc, &lf, Some(cb), &mut v as *mut Vec<String> as LPARAM, 0);
        ReleaseDC(null_mut(), dc);
    }
    v.sort_by_key(|s| s.to_lowercase());
    v.dedup();
    v
}

// --------------------------------------------------------------- window ----

unsafe extern "system" fn proc_(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if ui().is_none() {
        return DefWindowProcW(h, msg, wp, lp);
    }
    match msg {
        WM_PAINT => paint(h),
        WM_ERASEBKGND => return 1,
        // Keys come here (not to dialog navigation) so shortcuts can be captured.
        WM_GETDLGCODE => return (DLGC_WANTALLKEYS | DLGC_WANTCHARS) as LRESULT,
        WM_MOUSEMOVE => {
            let u = ui().unwrap();
            if !u.tracking {
                u.tracking = true;
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
            }
            let (x, y) = (x_lparam(lp), y_lparam(lp));
            if let Some(i) = u.sliding {
                set_slider_from_x(i, x);
                return 0;
            }
            if let Some((t, part)) = u.picking {
                pick_from_xy(t, part, x, y);
                return 0;
            }
            let hit = hit_at(x, y);
            if hit != u.hover {
                u.hover = hit;
                InvalidateRect(h, null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            let u = ui().unwrap();
            u.tracking = false;
            if u.hover.is_some() && u.sliding.is_none() {
                u.hover = None;
                InvalidateRect(h, null(), 0);
            }
        }
        WM_SETCURSOR => {
            let u = ui().unwrap();
            if loword(lp as usize) == HTCLIENT && (u.hover.is_some() || u.sliding.is_some() || u.picking.is_some()) {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
            return DefWindowProcW(h, msg, wp, lp);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = (x_lparam(lp), y_lparam(lp));
            let hit = hit_at(x, y);
            let u = ui().unwrap();
            if u.edit.is_some() {
                end_edit(true);
            }
            let u = ui().unwrap();
            // An app's colour menu is open: a click outside it just closes it.
            if let Some(pi) = u.colour_pop {
                let in_menu = matches!(
                    hit,
                    Some(Hit::PopBg | Hit::PopOpt(..) | Hit::AppColour(_))
                        | Some(Hit::Wheel(PickTarget::App(_)) | Hit::Bright(PickTarget::App(_)) | Hit::Swatch(PickTarget::App(_), _) | Hit::Hex(PickTarget::App(_)))
                );
                if !in_menu {
                    u.colour_pop = None;
                    let _ = pi;
                    InvalidateRect(h, null(), 0);
                    return 0;
                }
            }
            u.press = hit;
            if let Some(Hit::Wheel(t) | Hit::Bright(t)) = hit {
                let part = if matches!(hit, Some(Hit::Wheel(_))) { PickPart::Wheel } else { PickPart::Bright };
                u.picking = Some((t, part));
                u.keys = None;
                SetCapture(h);
                pick_from_xy(t, part, x, y);
                return 0;
            }
            if let Some(Hit::Field(i)) = hit {
                if matches!(u.fields[i].kind, Kind::Slider { .. }) {
                    u.sliding = Some(i);
                    u.keys = None;
                    SetCapture(h);
                    set_slider_from_x(i, x);
                    return 0;
                }
            }
            if hit.is_none() && u.keys.is_some() {
                u.keys = None;
            }
            SetFocus(h);
            InvalidateRect(h, null(), 0);
        }
        WM_LBUTTONUP => {
            let (x, y) = (x_lparam(lp), y_lparam(lp));
            let u = ui().unwrap();
            if u.sliding.take().is_some() {
                ReleaseCapture();
                InvalidateRect(h, null(), 0);
                return 0;
            }
            if let Some((t, _)) = u.picking.take() {
                ReleaseCapture();
                u.press = None;
                if let PickTarget::App(_) = t {
                    crate::save_docked();
                }
                KillTimer(h, T_RECOLOR);
                RECOLOR_DUE.store(false, Ordering::Relaxed);
                crate::recolor_all();
                InvalidateRect(h, null(), 0);
                return 0;
            }
            let pressed = u.press.take();
            let hit = hit_at(x, y);
            if let Some(hit) = hit.filter(|h| Some(*h) == pressed) {
                click(hit);
            }
            InvalidateRect(h, null(), 0);
        }
        WM_MOUSEWHEEL => {
            let delta = hiword_i16(wp);
            let u = ui().unwrap();
            scroll_by(-delta * u.px(48) / 120);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if capture_key(wp as u32) {
                return 0;
            }
            if wp as u32 == 0x1B {
                let u = ui().unwrap();
                if u.colour_pop.take().is_some() {
                    InvalidateRect(h, null(), 0);
                } else {
                    DestroyWindow(h);
                }
                return 0;
            }
            return DefWindowProcW(h, msg, wp, lp);
        }
        WM_CHAR | WM_SYSCHAR => {
            if ui().unwrap().keys.is_some() {
                return 0;
            }
            return DefWindowProcW(h, msg, wp, lp);
        }
        WM_COMMAND => {
            let (id, code) = (loword(wp) as usize, ((wp >> 16) & 0xFFFF) as u32);
            match id {
                1 /* IDOK: Enter in the rename box */ => end_edit(true),
                2 /* IDCANCEL: Esc */ => {
                    if ui().unwrap().edit.is_some() {
                        end_edit(false);
                    } else {
                        DestroyWindow(h);
                    }
                }
                ID_EDIT if code == 0x0200 /* EN_KILLFOCUS */ => end_edit(true),
                _ => {}
            }
        }
        WM_CTLCOLOREDIT => {
            let hdc = wp as HDC;
            SetBkColor(hdc, crate::ui::cref(CARD));
            SetTextColor(hdc, crate::ui::cref(INK));
            return GetStockObject(WHITE_BRUSH) as LRESULT;
        }
        WM_TIMER => {
            KillTimer(h, wp);
            match wp {
                T_SAVE => save_settings(),
                T_APPLY => {
                    apply_settings();
                    InvalidateRect(h, null(), 0);
                }
                T_RECOLOR => {
                    RECOLOR_DUE.store(false, Ordering::Relaxed);
                    crate::recolor_all();
                    InvalidateRect(h, null(), 0);
                }
                _ => {}
            }
        }
        WM_ACTIVATE => {
            if loword(wp) == 0 {
                // Switching away cancels listening for a shortcut.
                let u = ui().unwrap();
                if u.keys.take().is_some() {
                    InvalidateRect(h, null(), 0);
                }
            }
        }
        WM_CLOSE => {
            DestroyWindow(h);
        }
        WM_DESTROY => {
            close_popup();
            let p = UI.swap(null_mut(), Ordering::Relaxed);
            let u = Box::from_raw(p);
            let f = &u.f;
            for font in [f.title, f.body, f.body_bold, f.desc, f.caps, f.btn, f.btn_bold, f.nav, f.nav_sel, f.value, f.chip, f.logo, f.glyph, f.glyph_small] {
                DeleteObject(font as HGDIOBJ);
            }
            DeleteDC(u.mdc);
            drop(u);
            save_settings();
            apply_settings(); // also re-registers the shortcuts
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}
