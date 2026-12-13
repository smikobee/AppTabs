//! Crash reporting: if anything goes wrong, put every docked app back on
//! screen, write what happened (with the last few actions) to
//! `apptabs-crash.log` next to the exe and tell the user, instead of
//! silently vanishing.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::Mutex;

use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST};

use crate::util::wide;

static CRUMBS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static ON_CRASH: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Run `f` first when crashing (AppTabs puts every docked window back on screen).
pub fn on_crash(f: fn()) {
    let _ = ON_CRASH.set(f);
}

/// Remember a recent action so a crash report can say what led up to it.
/// The recent actions, oldest first.
pub fn recent() -> Vec<String> {
    CRUMBS.lock().map(|c| c.iter().cloned().collect()).unwrap_or_default()
}

pub fn crumb(s: impl Into<String>) {
    if let Ok(mut c) = CRUMBS.lock() {
        if c.len() >= 20 {
            c.pop_front();
        }
        c.push_back(s.into());
    }
}

fn log_path() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default()
        .join("apptabs-crash.log")
}

fn report(what: &str) {
    if let Some(f) = ON_CRASH.get() {
        // Best effort: a second panic in here must not lose the report.
        let _ = std::panic::catch_unwind(*f);
    }
    let mut text = String::new();
    let _ = writeln!(text, "AppTabs {} crash report", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(text, "{what}\n");
    let _ = writeln!(text, "Recent actions (oldest first):");
    if let Ok(c) = CRUMBS.try_lock() {
        for s in c.iter() {
            let _ = writeln!(text, "  {s}");
        }
    }
    let _ = writeln!(text, "\nBacktrace:\n{}", std::backtrace::Backtrace::force_capture());
    let path = log_path();
    let _ = std::fs::write(&path, &text);
    let msg = wide(&format!(
        "AppTabs ran into a problem and has to close.\n\nDetails were saved to:\n{}\n\nSorry about that!",
        path.display()
    ));
    let cap = wide("AppTabs");
    unsafe { MessageBoxW(std::ptr::null_mut(), msg.as_ptr(), cap.as_ptr(), MB_OK | MB_ICONERROR | MB_TOPMOST | MB_SETFOREGROUND) };
}

unsafe extern "system" fn on_exception(info: *const EXCEPTION_POINTERS) -> i32 {
    let rec = &*(*info).ExceptionRecord;
    let base = GetModuleHandleW(std::ptr::null()) as usize;
    let addr = rec.ExceptionAddress as usize;
    let kind = if rec.ExceptionCode == EXCEPTION_ACCESS_VIOLATION { " (access violation)" } else { "" };
    report(&format!(
        "Windows exception 0x{:08X}{kind} at apptabs.exe+0x{:X}",
        rec.ExceptionCode as u32,
        addr.wrapping_sub(base)
    ));
    1 // EXCEPTION_EXECUTE_HANDLER: end the process
}

pub fn install() {
    std::panic::set_hook(Box::new(|info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        report(&format!("Panic: {msg}\nAt: {at}"));
    }));
    unsafe { SetUnhandledExceptionFilter(Some(on_exception)) };
}
