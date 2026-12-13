# AppTabs

Keep your apps one hover away. AppTabs docks real app windows, like Discord, Spotify or a chat app, into tabs on the edge of your screen. Point at a tab and the app slides in; move away and it's gone. The apps keep running as normal: AppTabs just moves them in and out of view.

<p align="center"><img src="docs/demo.webp" alt="AppTabs: pointing at tabs on the left edge brings DaScore, Spotifast, Discord, Claude and a terminal in and out" width="100%"></p>

<p align="center"><a href="docs/AppTabs-demo.mp4">Watch the full-quality video</a></p>

## Best for

- **One monitor.** Keep chat, music and reference apps a hover away instead of buried behind your main window or crowding the taskbar.
- **Laptops and small screens,** where there's no room to keep side apps open.
- **Gaming or focused work,** with Discord or music ready to check in a second and gone again just as fast.

## Features

- **Tabs on any screen edge,** coloured like each app. Attached, floating, or see-through **glass** style.
- **Open by hovering or clicking,** and switch apps by pointing at another tab.
- **Slide or fade:** apps slide out with their tab, or fade in beside tabs that stay put, optionally always in the same spot, each at its own size.
- **Set an app free:** double-click a tab to use the app as a normal window for a while; double-click again to dock it back.
- **Stays out of the way:** tabs fade when idle or covered, and hide over fullscreen and maximized windows.
- **Notification badges** when an app wants you, like a Discord ping.
- **Hide docked apps** from the taskbar and Alt+Tab.
- **App groups** that launch together.
- **Lightweight:** one ~1.6 MB .exe, no installer, written in Rust.

<!-- media: docs/screenshots -->

## Get it

Download `apptabs.exe` from the [latest release](../../releases/latest) and run it. It lives in your system tray: right-click it to dock an app or open Settings. Made for Windows 11. It checks for new versions once a day and offers them in the tray menu: one click updates it.

## Build it yourself

With Rust (MSVC toolchain): `cargo build --release`. The app is `target\release\apptabs.exe`.

## License

Free and open source under the [GNU GPL v3](LICENSE) (or any later version): use it, change it, fork it and share it. If you share a changed version, keep it open source under the same licence.

## Made by

[smikobee](https://github.com/smikobee) and Claude, by Anthropic.

Inter font by Rasmus Andersson (SIL Open Font License, see `fonts/Inter-LICENSE.txt`).
