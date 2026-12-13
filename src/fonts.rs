//! Inter, built into AppTabs (SIL Open Font License, see fonts/Inter-LICENSE.txt),
//! so the Settings window looks the same on every PC whether or not Inter is
//! installed. The fonts are private to AppTabs.

use std::ptr::null;

use windows_sys::Win32::Graphics::Gdi::AddFontMemResourceEx;

static INTER: [&[u8]; 4] = [
    include_bytes!("../fonts/Inter-Regular.ttf"),
    include_bytes!("../fonts/Inter-Medium.ttf"),
    include_bytes!("../fonts/Inter-SemiBold.ttf"),
    include_bytes!("../fonts/Inter-Bold.ttf"),
];

/// Make Inter available to this process. Returns false if Windows refused,
/// in which case text falls back to Segoe UI.
pub fn load() -> bool {
    let mut ok = true;
    for data in INTER {
        let mut n: u32 = 0;
        let h = unsafe { AddFontMemResourceEx(data.as_ptr() as *const _, data.len() as u32, null(), &mut n) };
        ok &= !h.is_null() && n > 0;
    }
    ok
}

/// Inter's weights are separate faces as far as GDI is concerned.
pub fn face_for(face: &str, weight: i32) -> &str {
    if !face.eq_ignore_ascii_case("Inter") {
        return face;
    }
    match weight {
        450..=549 => "Inter Medium",
        550..=649 => "Inter SemiBold",
        _ => "Inter",
    }
}
