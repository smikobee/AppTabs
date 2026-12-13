//! Closing the open app by double-tapping Ctrl, Shift or Alt.

use super::*;

// ------------------------------------------------- double-tap to close ----

pub(crate) static KEY_HOOK: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());
/// The double-tap state: is the key down, when it went down, how many clean
/// taps so far, and when the last one ended.
pub(crate) static mut TAP: (bool, Option<Instant>, u8, Option<Instant>) = (false, None, 0, None);

/// The keyboard hook runs only while an app is open and a double-tap
/// shortcut is chosen.
pub(crate) unsafe fn update_key_hook() {
    use settings::CloseKey::*;
    let a = app();
    let want = a.open.is_some() && matches!(a.set.close_key, DoubleCtrl | DoubleShift | DoubleAlt);
    let cur = KEY_HOOK.load(Ordering::Relaxed);
    if want && cur.is_null() {
        let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_ll), GetModuleHandleW(null()), 0);
        KEY_HOOK.store(h as *mut _, Ordering::Relaxed);
        TAP = (false, None, 0, None);
    } else if !want && !cur.is_null() {
        UnhookWindowsHookEx(cur as HHOOK);
        KEY_HOOK.store(null_mut(), Ordering::Relaxed);
    }
}

#[allow(static_mut_refs)]
pub(crate) unsafe extern "system" fn key_ll(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use settings::CloseKey::*;
    if code >= 0 {
        let k = &*(lp as *const KBDLLHOOKSTRUCT);
        let vk = k.vkCode as u16;
        let down = wp as u32 == WM_KEYDOWN || wp as u32 == WM_SYSKEYDOWN;
        let group = match vk {
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL => Some(DoubleCtrl),
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => Some(DoubleShift),
            VK_MENU | VK_LMENU | VK_RMENU => Some(DoubleAlt),
            _ => None,
        };
        let want = app().set.close_key;
        let t = &mut TAP;
        if group != Some(want) {
            // Any other key in between (Ctrl+C, typing) means it wasn't a
            // tap of the key on its own.
            if down {
                *t = (false, None, 0, None);
            }
        } else if down {
            if !t.0 {
                t.0 = true;
                t.1 = Some(Instant::now());
            }
        } else {
            let quick = t.1.is_some_and(|s| s.elapsed().as_millis() < 300);
            t.0 = false;
            if !quick {
                *t = (false, None, 0, None);
            } else if t.2 == 1 && t.3.is_some_and(|e| e.elapsed().as_millis() < 400) {
                *t = (false, None, 0, None);
                PostMessageW(app().host, WM_DOUBLE_TAP, 0, 0);
            } else {
                t.2 = 1;
                t.3 = Some(Instant::now());
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}
