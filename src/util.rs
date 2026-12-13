/// Null-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Null-terminated UTF-16 truncated to at most `max - 1` code units.
pub fn wide_n(s: &str, max: usize) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().take(max.saturating_sub(1)).collect();
    v.push(0);
    v
}

pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

#[inline]
pub fn x_lparam(l: isize) -> i32 {
    (l & 0xFFFF) as u16 as i16 as i32
}

#[inline]
pub fn y_lparam(l: isize) -> i32 {
    ((l >> 16) & 0xFFFF) as u16 as i16 as i32
}

#[inline]
pub fn loword(v: usize) -> u32 {
    (v & 0xFFFF) as u32
}

#[inline]
#[allow(dead_code)]
pub fn hiword_i16(v: usize) -> i32 {
    ((v >> 16) & 0xFFFF) as u16 as i16 as i32
}
