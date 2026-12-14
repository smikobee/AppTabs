//! One background thread for everything that has to wait on another app's
//! window (or on Explorer): restyling, taskbar buttons, restoring, reading
//! colours, sampling the screen. A busy app then holds up only this thread,
//! never AppTabs' tabs, mouse or animations.
//!
//! Jobs run in the order they were asked for. A job for a window that has
//! stopped responding is skipped (it would only queue everything behind it).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send + 'static>;

static TX: Mutex<Option<Sender<(isize, Job)>>> = Mutex::new(None);
static PENDING: AtomicUsize = AtomicUsize::new(0);

/// Start the worker (once, at startup).
pub fn start() {
    let (tx, rx) = channel::<(isize, Job)>();
    *TX.lock().unwrap() = Some(tx);
    std::thread::spawn(move || {
        #[cfg(windows)]
        unsafe {
            // (ITaskbarList is COM; this thread owns its copy.)
            windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as _);
        }
        for (h, job) in rx {
            if h == 0 || !hung(h) {
                job();
            }
            PENDING.fetch_sub(1, Ordering::AcqRel);
        }
    });
}

#[cfg(windows)]
fn hung(h: isize) -> bool {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsHungAppWindow(h as _) != 0 }
}
#[cfg(not(windows))]
fn hung(_h: isize) -> bool {
    false
}

/// Do `job` on the worker. `h` is the window it touches (0 for none), so it
/// can be skipped if that app has stopped responding. Runs right here if the
/// worker isn't running.
pub fn run(h: isize, job: impl FnOnce() + Send + 'static) {
    let tx = TX.lock().unwrap().clone();
    match tx {
        Some(tx) => {
            PENDING.fetch_add(1, Ordering::AcqRel);
            if let Err(e) = tx.send((h, Box::new(job))) {
                PENDING.fetch_sub(1, Ordering::AcqRel);
                (e.0 .1)();
            }
        }
        None => job(),
    }
}

/// Wait (at most `ms`) for everything asked of the worker so far to be done:
/// when quitting, so every app gets its taskbar button and style back.
pub fn drain(ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while PENDING.load(Ordering::Acquire) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
}
