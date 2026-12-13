//! Updates from GitHub releases (github.com/smikobee/AppTabs).
//!
//! Once a day AppTabs asks GitHub for the latest release. If it's newer, the
//! tray menu offers "Update to …". Updating downloads the new apptabs.exe,
//! then AppTabs quits the normal way (every docked app goes back on screen)
//! and a tiny script swaps the exe and starts the new one.
//!
//! The web requests are left to PowerShell, which every Windows has, so
//! AppTabs needs no web code of its own. A copy built from source (running
//! from a `target` folder) never updates itself: the build owns that exe.

use std::process::{Command, Stdio};
use std::sync::Mutex;

const REPO: &str = "smikobee/AppTabs";
const NO_WINDOW: u32 = 0x0800_0000;

/// No console window flashing up.
fn hidden(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = NO_WINDOW;
    c
}

/// A newer release: its version ("0.41.0") and where its exe downloads from.
pub static FOUND: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Running a copy built from source? (Then updates come from the build.)
pub fn is_dev_build() -> bool {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_ascii_lowercase().contains("\\target\\"))
        .unwrap_or(true)
}

fn powershell(script: &str) -> Option<String> {
    let out = hidden(&mut Command::new("powershell"))
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// "0.40.0" → [0, 40, 0], for comparing.
fn parts(v: &str) -> Vec<u32> {
    v.trim().trim_start_matches(['v', 'V']).split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

fn newer(theirs: &str, ours: &str) -> bool {
    parts(theirs) > parts(ours)
}

/// Ask GitHub, in the background; posts `done_msg` to `host` if there's an
/// update (then `FOUND` has it).
pub fn check(host: isize, done_msg: u32) {
    if is_dev_build() {
        return;
    }
    std::thread::spawn(move || {
        let script = format!(
            "$r = Invoke-RestMethod -UseBasicParsing -TimeoutSec 20 -Headers @{{'User-Agent'='AppTabs'}} \
             -Uri 'https://api.github.com/repos/{REPO}/releases/latest'; \
             $a = $r.assets | Where-Object {{ $_.name -eq 'apptabs.exe' }} | Select-Object -First 1; \
             if ($a) {{ \"$($r.tag_name)|$($a.browser_download_url)\" }}"
        );
        let Some(line) = powershell(&script) else { return };
        let Some((tag, url)) = line.split_once('|') else { return };
        let version = tag.trim().trim_start_matches(['v', 'V']).to_string();
        if !url.starts_with("https://github.com/") || !newer(&version, env!("CARGO_PKG_VERSION")) {
            return;
        }
        if let Ok(mut f) = FOUND.lock() {
            *f = Some((version, url.to_string()));
        }
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(host as _, done_msg, 0, 0);
        }
    });
}

/// Download the update in the background; when it's safely on disk, start
/// the swap script and post `ready_msg` to `host` (AppTabs then quits).
/// Posts `failed_msg` if the download didn't work.
pub fn install(host: isize, ready_msg: u32, failed_msg: u32) {
    let Some((version, url)) = FOUND.lock().ok().and_then(|f| f.clone()) else { return };
    std::thread::spawn(move || {
        let post = |m: u32| unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(host as _, m, 0, 0);
        };
        let Ok(exe) = std::env::current_exe() else { return post(failed_msg) };
        let tmp = std::env::temp_dir();
        let new = tmp.join(format!("apptabs-{version}.exe"));
        let _ = std::fs::remove_file(&new);
        let dl = format!(
            "Invoke-WebRequest -UseBasicParsing -TimeoutSec 120 -Headers @{{'User-Agent'='AppTabs'}} -Uri '{url}' -OutFile '{}'",
            new.display()
        );
        let ok = powershell(&dl).is_some() && std::fs::metadata(&new).map(|m| m.len() > 200_000).unwrap_or(false);
        if !ok {
            return post(failed_msg);
        }
        // Waits for this AppTabs to finish putting your apps back and quit,
        // swaps in the new exe (keeping the old one beside it, just in case),
        // and starts it.
        let pid = std::process::id();
        let old = exe.with_file_name("apptabs-old.exe");
        let script = tmp.join("apptabs-update.cmd");
        let cmd = format!(
            "@echo off\r\n\
             :wait\r\n\
             tasklist /fi \"PID eq {pid}\" | find \"{pid}\" >nul && (timeout /t 1 /nobreak >nul & goto wait)\r\n\
             move /y \"{exe}\" \"{old}\" >nul\r\n\
             move /y \"{new}\" \"{exe}\" >nul || move /y \"{old}\" \"{exe}\" >nul\r\n\
             start \"\" \"{exe}\"\r\n\
             del \"%~f0\"\r\n",
            exe = exe.display(),
            old = old.display(),
            new = new.display(),
        );
        if std::fs::write(&script, cmd).is_err() {
            return post(failed_msg);
        }
        let started = hidden(&mut Command::new("cmd"))
            .args(["/c", &script.to_string_lossy()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
        post(if started { ready_msg } else { failed_msg });
    });
}

#[cfg(test)]
mod tests {
    use super::newer;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.41.0", "0.40.0"));
        assert!(newer("v0.40.10", "0.40.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.40.0", "0.40.0"));
        assert!(!newer("0.39.5", "0.40.0"));
    }
}
