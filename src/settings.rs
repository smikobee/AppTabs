//! Settings (`settings.ini`) and the list of docked apps (`docked.txt`), both
//! in `%APPDATA%\AppTabs\` and reloaded live when edited by hand.

use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Right,
    Left,
    Top,
    Bottom,
}

impl Edge {
    /// Left/right edges slide horizontally; top/bottom slide vertically.
    pub fn is_side(self) -> bool {
        matches!(self, Edge::Right | Edge::Left)
    }
    pub fn name(self) -> &'static str {
        match self {
            Edge::Right => "right",
            Edge::Left => "left",
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        }
    }
    pub const ALL: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];
}

/// How the folders move.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motion {
    /// Fast start, long gentle stop.
    Snappy,
    /// Even ease out.
    Smooth,
    Linear,
}

impl Motion {
    pub const ALL: [Motion; 3] = [Motion::Snappy, Motion::Smooth, Motion::Linear];
    pub fn name(self) -> &'static str {
        match self {
            Motion::Snappy => "snappy",
            Motion::Smooth => "smooth",
            Motion::Linear => "linear",
        }
    }
}

/// What opens a tab: resting the mouse on it, clicking it, or either.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpenBy {
    Hover,
    Click,
    Both,
}

impl OpenBy {
    pub const ALL: [OpenBy; 3] = [OpenBy::Hover, OpenBy::Click, OpenBy::Both];
    pub fn name(self) -> &'static str {
        match self {
            OpenBy::Hover => "hover",
            OpenBy::Click => "click",
            OpenBy::Both => "both",
        }
    }
    pub fn hover(self) -> bool {
        self != OpenBy::Click
    }
    pub fn click(self) -> bool {
        self != OpenBy::Hover
    }
}

/// What a middle-click on a tab does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MiddleClick {
    Nothing,
    /// Ask the app to close (like its own X button).
    Close,
    /// Close the app (ending it if it won't), then start it again.
    Restart,
}

impl MiddleClick {
    pub const ALL: [MiddleClick; 3] = [MiddleClick::Nothing, MiddleClick::Close, MiddleClick::Restart];
    pub fn name(self) -> &'static str {
        match self {
            MiddleClick::Nothing => "nothing",
            MiddleClick::Close => "close",
            MiddleClick::Restart => "restart",
        }
    }
}

/// Settings file format version; older files get the newer defaults where
/// the user never changed the old ones.
pub const VERSION: i32 = 2;

/// The keyboard way to close the open app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseKey {
    Off,
    HoldEsc,
    DoubleCtrl,
    DoubleShift,
    DoubleAlt,
}

impl CloseKey {
    pub const ALL: [CloseKey; 5] = [CloseKey::Off, CloseKey::HoldEsc, CloseKey::DoubleCtrl, CloseKey::DoubleShift, CloseKey::DoubleAlt];
    pub fn name(self) -> &'static str {
        match self {
            CloseKey::Off => "off",
            CloseKey::HoldEsc => "hold-esc",
            CloseKey::DoubleCtrl => "double-ctrl",
            CloseKey::DoubleShift => "double-shift",
            CloseKey::DoubleAlt => "double-alt",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            CloseKey::Off => "Off",
            CloseKey::HoldEsc => "Hold Esc",
            CloseKey::DoubleCtrl => "Double-tap Ctrl",
            CloseKey::DoubleShift => "Double-tap Shift",
            CloseKey::DoubleAlt => "Double-tap Alt",
        }
    }
    pub fn parse(v: &str) -> Option<CloseKey> {
        CloseKey::ALL.into_iter().find(|c| c.name().eq_ignore_ascii_case(v.trim()))
    }
}

/// Where a tab's colour comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColourBy {
    /// The app window's own colour (sampled from its edges).
    Window,
    /// The most prominent colour in the app's logo.
    Logo,
    /// A colour you pick.
    Custom,
}

impl ColourBy {
    pub const ALL: [ColourBy; 3] = [ColourBy::Window, ColourBy::Logo, ColourBy::Custom];
    pub fn name(self) -> &'static str {
        match self {
            ColourBy::Window => "window",
            ColourBy::Logo => "logo",
            ColourBy::Custom => "custom",
        }
    }
    pub fn parse(v: &str) -> Option<ColourBy> {
        ColourBy::ALL.into_iter().find(|c| c.name().eq_ignore_ascii_case(v.trim()))
    }
}

pub fn parse_hex(v: &str) -> Option<u32> {
    let h = v.trim().trim_start_matches('#');
    let full = match h.len() {
        6 => h.to_string(),
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        _ => return None,
    };
    u32::from_str_radix(&full, 16).ok()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Where tab colours come from (each app can override it), and the
    /// colour used for Custom, 0xRRGGBB.
    pub colour_by: ColourBy,
    pub colour_custom: u32,
    /// Tab corner roundness 0–100 %, and whether tabs show the app's name.
    pub roundness: i32,
    pub pill_names: bool,
    /// Turn tab names 180° on the side edges (top of the word at the outer
    /// edge instead of the inner one).
    pub flip_label: bool,
    /// Tab width: how far a tab stands out from the screen edge (px).
    pub tab_width: i32,
    /// Tab height: how long a tab is along the edge (px). Tabs never get
    /// shorter than their icon and name need.
    pub tab_height: i32,
    /// Space between tabs (px).
    pub pill_gap: i32,
    pub edge: Edge,
    /// 0 = primary display, 1.. = displays left to right.
    pub monitor: i32,
    /// Where the stack of tabs sits along the edge, 0–100 %.
    pub position: i32,
    pub hotkey: String,
    /// What opens a tab.
    pub open_by: OpenBy,
    /// Pushing the mouse against the screen edge beside the tabs opens the
    /// nearest one.
    pub edge_push: bool,
    /// An app opened by hovering closes when you click elsewhere (true), or
    /// when the mouse leaves it (false).
    pub hover_click_away: bool,
    /// Clicking the tab of the open app closes it.
    pub tab_click_closes: bool,
    /// Scrolling over the tabs flips between apps.
    pub scroll_switch: bool,
    pub middle_click: MiddleClick,
    /// Holding Esc for 3 seconds closes the open app.
    /// The keyboard way to close the open app, and how long Esc is held.
    pub close_key: CloseKey,
    pub esc_secs: i32,
    /// Hover this long on a tab before it opens (ms).
    pub open_delay: i32,
    /// After a hover-open, close once the mouse has been away this long (ms).
    pub close_delay: i32,
    pub open_ms: i32,
    pub close_ms: i32,
    pub motion: Motion,
    /// The one spacing value: folder border around the window, and the gap between tabs.
    pub padding: i32,
    /// No folder border around open apps: just the app.
    pub no_border: bool,
    /// Apps fade in beside tabs that stay on the edge, instead of sliding out.
    pub open_fade: bool,
    /// Every app opens in one shared spot and size.
    pub fixed_area: bool,
    /// That spot: x, y from the work area's top left, then width, height
    /// (pixels; 0 wide = not set yet).
    pub area: (i32, i32, i32, i32),
    pub font: String,
    /// Tab label size and weight (px at 100% scale, 100–900).
    pub font_size: i32,
    pub font_weight: i32,
    /// Hide the tabs while a fullscreen app (game, video, presentation) is on
    /// their display.
    pub hide_fullscreen: bool,
    /// Fade the tabs out while the app you're using is maximized on their display.
    pub hide_maximized: bool,
    /// Remove docked apps' buttons from the taskbar (put back on undock and quit).
    pub hide_taskbar: bool,
    /// …and from Alt+Tab (as tool windows; the style is put back on release).
    pub hide_alttab: bool,
    pub open_on_alttab: bool,
    /// Keep the tabs behind other windows; they come to the front when the
    /// mouse comes near them.
    pub tabs_behind: bool,
    /// The + tab: shown at all, after (true) or before the tabs, and its
    /// size (thickness and length, like the tabs).
    /// Tabs float off the screen edge (and open apps in floating cards).
    pub floating: bool,
    /// Floating tabs made of glass (what's behind shows through, blurred).
    pub glass: bool,
    /// Glass tinted in each tab's colour (else clear glass).
    pub glass_tint: bool,
    /// Glass tabs' names: 0 auto (dark on light backgrounds), 1 light, 2 dark.
    pub glass_text: u8,
    /// The open app's tab stands out further (when tabs stay on the edge).
    pub highlight: bool,
    /// Hide any open app once the mouse has been away (and you haven't
    /// typed) for this many seconds. 0: off.
    pub away_hide_secs: i32,
    /// Faded tabs: the mouse brings back only the tab under it (else all).
    pub spotlight: bool,
    /// Look for a newer AppTabs on GitHub once a day.
    pub check_updates: bool,
    pub float_gap: i32,
    pub plus_tab: bool,
    /// Notification badges: on, Count (or Dot), pulse, wake faded tabs, and
    /// clear when you open the tab (or when the app is read).
    pub notify: bool,
    pub notify_count: bool,
    pub notify_pulse: bool,
    pub notify_wake: bool,
    pub notify_clear_open: bool,
    pub plus_after: bool,
    pub plus_w: i32,
    pub plus_h: i32,
    /// Tabs fade once the mouse has been away from them `idle_secs` seconds.
    pub idle_fade: bool,
    pub idle_secs: i32,
    /// Faded tabs (idle or covered) go to a faint see-through (true) or all the way out.
    pub tuck_faint: bool,
    /// How see-through faint tabs are (10–80 %).
    pub faint_opacity: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            colour_by: ColourBy::Window,
            colour_custom: 0xE5484D,
            roundness: 60,
            pill_names: false,
            flip_label: false,
            tab_width: 22,
            tab_height: 56,
            pill_gap: 10,
            edge: Edge::Right,
            monitor: 0,
            position: 20,
            hotkey: "Ctrl+Alt+D".into(),
            open_by: OpenBy::Both,
            edge_push: false,
            hover_click_away: false,
            tab_click_closes: true,
            scroll_switch: true,
            middle_click: MiddleClick::Nothing,
            close_key: CloseKey::HoldEsc,
            esc_secs: 3,
            open_delay: 250,
            close_delay: 450,
            open_ms: 170,
            close_ms: 140,
            motion: Motion::Snappy,
            padding: 10,
            no_border: false,
            open_fade: false,
            fixed_area: false,
            area: (0, 0, 0, 0),
            font: "Segoe UI".into(),
            font_size: 12,
            font_weight: 600,
            hide_fullscreen: true,
            hide_maximized: false,
            hide_taskbar: false,
            hide_alttab: false,
            open_on_alttab: true,
            tabs_behind: false,
            floating: false,
            glass: false,
            glass_tint: true,
            glass_text: 0,
            highlight: true,
            away_hide_secs: 0,
            spotlight: true,
            check_updates: true,
            float_gap: 8,
            plus_tab: true,
            notify: true,
            notify_count: true,
            notify_pulse: true,
            notify_wake: true,
            notify_clear_open: false,
            plus_after: true,
            plus_w: 22,
            plus_h: 26,
            idle_fade: false,
            idle_secs: 5,
            tuck_faint: false,
            faint_opacity: 30,
        }
    }
}

pub fn dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
        .join("AppTabs")
}
/// Where everything lived when the app was called AppDock.
pub fn old_dir() -> PathBuf {
    dir().with_file_name("AppDock")
}

/// First run as AppTabs: bring the settings, docked apps and groups over
/// from the old AppDock folder.
pub fn move_old_dir() {
    let (old, new) = (old_dir(), dir());
    if new.exists() || !old.exists() {
        return;
    }
    if std::fs::rename(&old, &new).is_ok() {
        return;
    }
    // (Something still has the old folder open: copy what matters instead.)
    let _ = std::fs::create_dir_all(&new);
    for f in ["settings.ini", "docked.txt", "groups.txt"] {
        let _ = std::fs::copy(old.join(f), new.join(f));
    }
}

pub fn settings_path() -> PathBuf {
    dir().join("settings.ini")
}
pub fn docked_path() -> PathBuf {
    dir().join("docked.txt")
}
pub fn groups_path() -> PathBuf {
    dir().join("groups.txt")
}

/// A named set of docked apps that launch together. Members are the apps'
/// program paths, so a group survives reordering (and re-docking an app).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    /// Shortcut that launches the group ("none" for no shortcut).
    pub hotkey: String,
    pub members: Vec<String>,
}

/// `name|shortcut|program;program;…` per line.
pub fn parse_groups(text: &str) -> Vec<Group> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|l| {
            let f: Vec<&str> = l.split('|').map(str::trim).collect();
            Group {
                name: f.first().copied().filter(|n| !n.is_empty()).unwrap_or("Group").to_string(),
                hotkey: f.get(1).copied().filter(|h| !h.is_empty()).unwrap_or("none").to_string(),
                members: f.get(2).map(|m| m.split(';').map(str::trim).filter(|m| !m.is_empty()).map(String::from).collect()).unwrap_or_default(),
            }
        })
        .collect()
}

pub fn groups_to_text(list: &[Group]) -> String {
    let mut s = String::from("# AppTabs: groups of apps that launch together. name|shortcut|program;program;...\n");
    for g in list {
        s.push_str(&format!("{}|{}|{}\n", g.name.replace('|', "/"), g.hotkey, g.members.join(";")));
    }
    s
}

fn yes(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1")
}

pub fn parse(text: &str) -> Settings {
    let mut s = Settings::default();
    let mut version = 1;
    // Older files had one "pill_size" (%); it becomes width and height.
    let (mut old_size, mut sized) = (None, false);
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        let int = |d: i32, lo: i32, hi: i32| v.parse::<i32>().map(|n| n.clamp(lo, hi)).unwrap_or(d);
        match k.as_str() {
            "edge" => {
                s.edge = match v.to_ascii_lowercase().as_str() {
                    "left" => Edge::Left,
                    "top" => Edge::Top,
                    "bottom" => Edge::Bottom,
                    _ => Edge::Right,
                }
            }
            "roundness" => s.roundness = int(60, 0, 100),
            "pill_size" => old_size = Some(int(100, 50, 200)),
            "tab_width" => {
                s.tab_width = int(22, 8, 80);
                sized = true;
            }
            "tab_height" => {
                s.tab_height = int(56, 20, 240);
                sized = true;
            }
            "pill_gap" => s.pill_gap = int(10, 0, 60),
            "tab_style" => {
                let v = v.trim().to_ascii_lowercase();
                s.floating = v == "floating" || v == "glass";
                s.glass = v == "glass";
            }
            "glass_text" => {
                s.glass_text = match v.trim().to_ascii_lowercase().as_str() {
                    "light" => 1,
                    "dark" => 2,
                    _ => 0,
                }
            }
            "highlight_open_tab" => s.highlight = yes(v),
            "hide_after_away" => s.away_hide_secs = int(0, 0, 60),
            "check_for_updates" => s.check_updates = yes(v),
            "faded_wake" => s.spotlight = !v.trim().eq_ignore_ascii_case("all"),
            "glass_colour" => s.glass_tint = !v.trim().eq_ignore_ascii_case("clear"),
            "float_gap" => s.float_gap = int(8, 0, 40),
            "plus_tab" => s.plus_tab = yes(v),
            "notifications" => s.notify = yes(v),
            "notify_badge" => s.notify_count = !v.trim().eq_ignore_ascii_case("dot"),
            "notify_pulse" => s.notify_pulse = yes(v),
            "notify_wake_faded" => s.notify_wake = yes(v),
            "notify_clear" => s.notify_clear_open = v.trim().eq_ignore_ascii_case("open"),
            "plus_position" => s.plus_after = !v.trim().eq_ignore_ascii_case("before"),
            "plus_width" => s.plus_w = int(22, 8, 80),
            "plus_height" => s.plus_h = int(26, 8, 120),
            "pill_names" => s.pill_names = matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1"),
            "flip_label" => s.flip_label = yes(v),
            "monitor" => s.monitor = int(0, 0, 16),
            "position" => s.position = int(20, 0, 100),
            "hotkey" => s.hotkey = v.to_string(),
            "open_on_edge_push" => s.edge_push = yes(v),
            "hover_closes_on" => s.hover_click_away = v.eq_ignore_ascii_case("click"),
            "clicking_open_tab" => s.tab_click_closes = !v.eq_ignore_ascii_case("nothing"),
            "scroll_switches_apps" => s.scroll_switch = yes(v),
            "middle_click" => {
                s.middle_click = match v.to_ascii_lowercase().as_str() {
                    "close" => MiddleClick::Close,
                    "restart" => MiddleClick::Restart,
                    _ => MiddleClick::Nothing,
                }
            }
            // (Older files: a yes/no for holding Esc.)
            "hold_esc_to_close" => s.close_key = if yes(v) { CloseKey::HoldEsc } else { CloseKey::Off },
            "close_shortcut" => s.close_key = CloseKey::parse(v).unwrap_or(CloseKey::HoldEsc),
            "hold_seconds" => s.esc_secs = int(3, 1, 10),
            "open_tabs_by" => {
                s.open_by = match v.to_ascii_lowercase().as_str() {
                    "hover" => OpenBy::Hover,
                    "click" => OpenBy::Click,
                    _ => OpenBy::Both,
                }
            }
            "open_delay" => s.open_delay = int(250, 0, 3000),
            "close_delay" => s.close_delay = int(450, 0, 5000),
            "version" => version = int(1, 1, 100),
            "open_ms" => s.open_ms = int(170, 0, 2000),
            "close_ms" => s.close_ms = int(140, 0, 2000),
            "motion" => {
                s.motion = match v.to_ascii_lowercase().as_str() {
                    "smooth" => Motion::Smooth,
                    "linear" => Motion::Linear,
                    _ => Motion::Snappy,
                }
            }
            "font_size" => s.font_size = int(12, 8, 32),
            "font_weight" => s.font_weight = int(600, 100, 900),
            "tabs_behind_windows" => s.tabs_behind = matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1"),
            "tab_colour" => s.colour_by = ColourBy::parse(v).unwrap_or(ColourBy::Window),
            "custom_colour" => s.colour_custom = parse_hex(v).unwrap_or(0xE5484D),
            "fade_when_idle" => s.idle_fade = yes(v),
            "idle_seconds" => s.idle_secs = int(5, 1, 60),
            "covered_tabs_fade" => s.tuck_faint = v.eq_ignore_ascii_case("faint"),
            "faint_opacity" => s.faint_opacity = int(30, 10, 80),
            "hide_from_taskbar" => s.hide_taskbar = yes(v),
            "hide_from_alt_tab" => s.hide_alttab = yes(v),
            "open_on_alt_tab" => s.open_on_alttab = yes(v),
            "hide_over_maximized" => s.hide_maximized = yes(v),
            "hide_over_fullscreen" => s.hide_fullscreen = !matches!(v.to_ascii_lowercase().as_str(), "false" | "no" | "off" | "0"),
            "padding" => s.padding = int(10, 1, 40),
            "border" => s.no_border = matches!(v.trim(), "off" | "none" | "false" | "no"),
            "open_style" => s.open_fade = v.trim().eq_ignore_ascii_case("fade"),
            "fixed_area" => s.fixed_area = yes(v),
            "area" => {
                let n: Vec<i32> = v.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                if n.len() == 4 && n[2] > 0 && n[3] > 0 {
                    s.area = (n[0], n[1], n[2], n[3]);
                }
            }
            "font" if !v.is_empty() => s.font = v.to_string(),
            _ => {}
        }
    }
    if let (Some(pct), false) = (old_size, sized) {
        s.tab_width = (22 * pct / 100).clamp(8, 80);
        s.tab_height = (56 * pct / 100).clamp(20, 240);
    }
    // v1 files: the old, slower default timings become the new ones.
    if version < 2 {
        if s.open_ms == 220 {
            s.open_ms = 170;
        }
        if s.close_ms == 180 {
            s.close_ms = 140;
        }
    }
    s
}

pub fn to_text(s: &Settings) -> String {
    format!(
        "# AppTabs settings. Changes apply as soon as you save (or use Settings in the tray menu).\n\
version = {}\n\
tab_colour = {}         # window | logo | custom: where tab colours come from (apps can override it)\n\
custom_colour = {:06X}      # the colour for custom (hex, no #)\n\
roundness = {}              # tabs: 0 = soft corners, 100 = fully round ends\n\
pill_names = {}          # tabs: show the app's name next to its icon\n\
flip_label = {}        # tabs: flip names 180° (top at the outer edge instead of the inner one) on the side edges\n\
tab_width = {}              # tabs: how far they stand out from the edge (px)\n\
tab_height = {}             # tabs: how long they are along the edge (px)\n\
tab_style = {}              # attached (grow out of the edge) | floating (pills off the edge) | glass (floating, see-through)\n\
glass_colour = {}            # glass tabs: tinted (each tab's colour) | clear\n\
glass_text = {}              # glass tabs' names: auto (dark on light backgrounds) | light | dark\n\
highlight_open_tab = {}      # the open app's tab stands out further (when tabs stay on the edge)\n\
hide_after_away = {}         # seconds: hide any open app once the mouse has been away that long (0 = off)\n\
check_for_updates = {}       # once a day, look for a newer AppTabs on GitHub (offered in the tray menu)\n\
faded_wake = {}              # faded tabs: the mouse brings back just the tab under it (tab) or all of them (all)\n\
float_gap = {}               # floating: distance from the screen edge (px)\n\
plus_tab = {}               # a + tab that fades in where it lives, to dock an open app\n\
notifications = {}          # badges on tabs when an app flashes its taskbar button or shows unread messages\n\
notify_badge = {}           # count | dot\n\
notify_pulse = {}           # glow softly when a notification arrives\n\
notify_wake_faded = {}      # bring back just the notified tab when tabs are faded\n\
notify_clear = {}           # read (when the app is read) | open (when you open the tab)\n\
plus_position = {}          # after | before the tabs\n\
plus_width = {}             # + tab thickness (px)\n\
plus_height = {}            # + tab length along the edge (px)\n\
pill_gap = {}               # space between tabs (px)\n\
edge = {}                 # left | right | top | bottom\n\
monitor = {}                  # 0 = primary display, 1.. = displays left to right\n\
position = {}                # where the tabs sit along the edge, 0-100 %\n\
hotkey = {}         # opens/closes the last used app; \"off\" to disable\n\
open_tabs_by = {}         # hover | click | both\n\
open_on_edge_push = {}    # pushing the mouse against the edge opens the nearest tab\n\
hover_closes_on = {}      # leave | click: what closes an app opened by hovering\n\
clicking_open_tab = {}     # close | nothing: clicking the open app's tab\n\
scroll_switches_apps = {} # scroll over the tabs to flip between apps\n\
middle_click = {}         # nothing | close | restart: middle-click on a tab\n\
close_shortcut = {}       # off | hold-esc | double-ctrl | double-shift | double-alt: close the open app from the keyboard\n\
hold_seconds = {}            # how long to hold Esc, 1-10\n\
open_delay = {}             # ms resting on a tab before it opens\n\
close_delay = {}            # ms away before a hover-opened app closes\n\
open_ms = {}                # slide-out time\n\
close_ms = {}               # slide-in time\n\
motion = {}             # snappy | smooth | linear\n\
padding = {}                 # folder border around the app, and the gap between tabs (1-40)\n\
border = {}                  # on | off: the border around open apps\n\
open_style = {}              # slide (tab rides out with the app) | fade (tabs stay on the edge, app fades in)\n\
fixed_area = {}              # on: every app opens in the same spot, each at its own size (drag an open app to move the spot)\n\
area = {}                    # that spot: x,y,width,height from the top left of the screen\n\
font = {}\n\
font_size = {}               # tab label size\n\
font_weight = {}            # 100 (thin) - 900 (black)\n\
hide_over_fullscreen = {} # hide the tabs while a game, video or presentation is fullscreen\n\
hide_over_maximized = {}   # fade the tabs out while the app you're using is maximized (they come back near the mouse)\n\
hide_from_taskbar = {}     # remove docked apps' buttons from the taskbar\n\
hide_from_alt_tab = {}     # ...and leave them out of Alt+Tab too (needs hide_from_taskbar)\n\
open_on_alt_tab = {}       # Alt+Tabbing to a docked app opens its tab\n\
tabs_behind_windows = {}  # tabs fade away while windows cover them; they come back when the mouse comes near\n\
fade_when_idle = {}       # tabs fade once the mouse has been away from them a while\n\
idle_seconds = {}            # how long, 1-60\n\
covered_tabs_fade = {}      # out | faint: faded tabs (idle or covered) go all the way out, or to a faint see-through\n\
faint_opacity = {}           # faint tabs' opacity, 10-80 %\n",
        VERSION,
        s.colour_by.name(),
        s.colour_custom,
        s.roundness,
        s.pill_names,
        s.flip_label,
        s.tab_width,
        s.tab_height,
        if s.glass { "glass" } else if s.floating { "floating" } else { "attached" },
        if s.glass_tint { "tinted" } else { "clear" },
        ["auto", "light", "dark"][s.glass_text.min(2) as usize],
        if s.highlight { "on" } else { "off" },
        s.away_hide_secs,
        if s.check_updates { "on" } else { "off" },
        if s.spotlight { "tab" } else { "all" },
        s.float_gap,
        s.plus_tab,
        s.notify,
        if s.notify_count { "count" } else { "dot" },
        s.notify_pulse,
        s.notify_wake,
        if s.notify_clear_open { "open" } else { "read" },
        if s.plus_after { "after" } else { "before" },
        s.plus_w,
        s.plus_h,
        s.pill_gap,
        s.edge.name(),
        s.monitor,
        s.position,
        s.hotkey,
        s.open_by.name(),
        s.edge_push,
        if s.hover_click_away { "click" } else { "leave" },
        if s.tab_click_closes { "close" } else { "nothing" },
        s.scroll_switch,
        s.middle_click.name(),
        s.close_key.name(),
        s.esc_secs,
        s.open_delay,
        s.close_delay,
        s.open_ms,
        s.close_ms,
        s.motion.name(),
        s.padding,
        if s.no_border { "off" } else { "on" },
        if s.open_fade { "fade" } else { "slide" },
        if s.fixed_area { "on" } else { "off" },
        format!("{},{},{},{}", s.area.0, s.area.1, s.area.2, s.area.3),
        s.font,
        s.font_size,
        s.font_weight,
        s.hide_fullscreen,
        s.hide_maximized,
        s.hide_taskbar,
        s.hide_alttab,
        s.open_on_alttab,
        s.tabs_behind,
        s.idle_fade,
        s.idle_secs,
        if s.tuck_faint { "faint" } else { "out" },
        s.faint_opacity
    )
}

/// Easing curve. `t` in 0..=1.
pub fn ease(m: Motion, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match m {
        Motion::Snappy => 1.0 - (1.0 - t).powi(4),
        Motion::Smooth => 1.0 - (1.0 - t).powi(3),
        Motion::Linear => t,
    }
}

/// Parse "Ctrl+Alt+D" style hotkeys into (modifiers, virtual key).
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut vk = 0u32;
    for part in s.split('+') {
        let p = part.trim().to_ascii_lowercase();
        match p.as_str() {
            "" | "none" | "off" => return None,
            "ctrl" | "control" => mods |= 0x0002,
            "alt" => mods |= 0x0001,
            "shift" => mods |= 0x0004,
            "win" | "super" => mods |= 0x0008,
            "space" => vk = 0x20,
            "tab" => vk = 0x09,
            "`" | "tilde" | "backtick" => vk = 0xC0,
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => vk = k.as_bytes()[0].to_ascii_uppercase() as u32,
            k if k.starts_with('f') => {
                let n: u32 = k[1..].parse().ok()?;
                if (1..=24).contains(&n) {
                    vk = 0x70 + n - 1;
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if vk == 0 {
        None
    } else {
        Some((mods | 0x4000 /* MOD_NOREPEAT */, vk))
    }
}

/// One docked app, as saved. The window is found again by its program and
/// window class; `w`×`h` is the app's size in the folder; `home` is where the
/// window was before it was docked (it goes back there when undocked).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DockEntry {
    pub name: String,
    pub exe: String,
    pub class: String,
    pub w: i32,
    pub h: i32,
    pub home: (i32, i32, i32, i32),
    /// Last colour sampled from the window, 0xRRGGBB (or None before the first sample).
    pub color: Option<u32>,
    /// This app's own tab colour choice (None: same as Theme), and its custom colour.
    pub colour_by: Option<ColourBy>,
    pub custom: Option<u32>,
    /// Set free for now: an ordinary window AppTabs leaves alone until it's
    /// docked again (double-click its tab).
    pub free: bool,
}

/// `name|exe|class|w|h|home_x,home_y,home_w,home_h|#rrggbb` per line.
pub fn parse_docked(text: &str) -> Vec<DockEntry> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('|').map(str::trim).collect();
            if f.len() < 2 || f[1].is_empty() {
                return None;
            }
            let num = |i: usize| f.get(i).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            let home: Vec<i32> = f.get(5).map(|v| v.split(',').filter_map(|n| n.trim().parse().ok()).collect()).unwrap_or_default();
            let color = f.get(6).and_then(|v| v.strip_prefix('#')).and_then(|h| u32::from_str_radix(h, 16).ok());
            Some(DockEntry {
                name: f[0].to_string(),
                exe: f[1].to_string(),
                class: f.get(2).unwrap_or(&"").to_string(),
                w: num(3),
                h: num(4),
                home: if home.len() == 4 { (home[0], home[1], home[2], home[3]) } else { (0, 0, 0, 0) },
                color,
                colour_by: f.get(7).and_then(|v| ColourBy::parse(v)),
                custom: f.get(8).and_then(|v| parse_hex(v)),
                free: f.get(9).is_some_and(|v| v.eq_ignore_ascii_case("free")),
            })
        })
        .collect()
}

pub fn docked_to_text(list: &[DockEntry]) -> String {
    let mut s = String::from("# AppTabs: docked apps, top to bottom. name|program|window class|width|height|home x,y,w,h|window colour|tab colour (window, logo, custom; empty = as in settings)|custom colour|free (set free for now)\n");
    for d in list {
        let color = d.color.map(|c| format!("#{c:06X}")).unwrap_or_default();
        s.push_str(&format!(
            "{}|{}|{}|{}|{}|{},{},{},{}|{}|{}|{}|{}\n",
            d.name.replace('|', "/"),
            d.exe,
            d.class,
            d.w,
            d.h,
            d.home.0,
            d.home.1,
            d.home.2,
            d.home.3,
            color,
            d.colour_by.map(|c| c.name()).unwrap_or(""),
            d.custom.map(|c| format!("#{c:06X}")).unwrap_or_default(),
            if d.free { "free" } else { "" }
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let mut s = Settings::default();
        s.edge = Edge::Left;
        s.position = 55;
        s.padding = 14;
        assert_eq!(parse(&to_text(&s)), s);
        assert_eq!(parse("padding = 2").padding, 2);
        assert_eq!(parse("padding = -5").padding, 1);
        s.font = "Bahnschrift".into();
        s.font_size = 14;
        s.motion = Motion::Smooth;
        s.roundness = 35;
        s.pill_names = true;
        s.tab_width = 30;
        s.tab_height = 90;
        s.pill_gap = 22;
        s.hide_fullscreen = false;
        s.hide_maximized = true;
        s.hide_taskbar = true;
        s.hide_alttab = true;
        s.tabs_behind = true;
        s.plus_after = false;
        s.floating = true;
        s.float_gap = 12;
        s.notify_count = false;
        s.notify_clear_open = true;
        s.notify_wake = false;
        s.plus_w = 30;
        s.plus_h = 40;
        s.colour_by = ColourBy::Custom;
        s.colour_custom = 0x30A46C;
        s.tuck_faint = true;
        s.faint_opacity = 45;
        s.idle_fade = true;
        s.idle_secs = 12;
        s.open_by = OpenBy::Click;
        s.edge_push = true;
        s.hover_click_away = true;
        s.tab_click_closes = false;
        s.scroll_switch = false;
        s.middle_click = MiddleClick::Restart;
        s.close_key = CloseKey::DoubleCtrl;
        s.esc_secs = 5;
        assert_eq!(parse(&to_text(&s)), s);
        let old = parse("look = folder\npill_size = 150\n");
        assert_eq!((old.tab_width, old.tab_height), (33, 84), "the old size carries over");
        assert_eq!(parse("pill_size = 150\ntab_width = 40").tab_width, 40, "a new setting wins");
        // Old files with the old default timings get the faster new ones.
        let old = parse("open_ms = 220\nclose_ms = 180\n");
        assert_eq!((old.open_ms, old.close_ms), (170, 140));
        let mine = parse("version = 2\nopen_ms = 220\n");
        assert_eq!(mine.open_ms, 220, "a chosen value is kept");
    }

    #[test]
    fn docked_round_trip() {
        let d = DockEntry {
            name: "Discord".into(),
            exe: r"C:\Users\Someone\AppData\Local\Discord\app-1.0\Discord.exe".into(),
            class: "Chrome_WidgetWin_1".into(),
            w: 940,
            h: 700,
            home: (100, 80, 960, 720),
            color: Some(0x1E1F22),
            colour_by: None,
            custom: None,
            free: false,
        };
        let back = parse_docked(&docked_to_text(&[d.clone()]));
        assert_eq!(back, vec![d]);
        assert!(parse_docked("# only a comment\n\n").is_empty());
        // Older files (no tab colour columns) still load.
        let old = parse_docked("Discord|C:\\D.exe|C|1|2|0,0,1,1|#112233\n");
        assert_eq!((old[0].color, old[0].colour_by, old[0].custom), (Some(0x112233), None, None));
    }

    #[test]
    fn groups_round_trip() {
        let g = vec![
            Group { name: "Gaming".into(), hotkey: "Ctrl+Alt+1".into(), members: vec![r"C:\A\Discord.exe".into(), r"C:\B\Spotify.exe".into()] },
            Group { name: "Empty".into(), hotkey: "none".into(), members: vec![] },
        ];
        assert_eq!(parse_groups(&groups_to_text(&g)), g);
        assert_eq!(parse_groups("|  |")[0].name, "Group");
    }

    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Ctrl+Alt+D"), Some((0x0002 | 0x0001 | 0x4000, 'D' as u32)));
        assert_eq!(parse_hotkey("off"), None);
    }
}

#[cfg(test)]
mod colour_tests {
    use super::*;
    #[test]
    fn dock_colours_round_trip() {
        let e = DockEntry {
            name: "Discord".into(),
            exe: r"C:\D\Discord.exe".into(),
            class: "Chrome_WidgetWin_1".into(),
            w: 900,
            h: 700,
            home: (1, 2, 3, 4),
            color: Some(0x313338),
            colour_by: Some(ColourBy::Custom),
            custom: Some(0x30A46C),
            free: false,
        };
        let back = parse_docked(&docked_to_text(&[e.clone()]));
        assert_eq!(back, vec![e]);
        assert_eq!(parse_hex("#abc"), Some(0xAABBCC));
        assert_eq!(parse_hex("zz"), None);
    }
}
