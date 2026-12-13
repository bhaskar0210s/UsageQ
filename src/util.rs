//! Small helpers: the home folder, files, time, hashing and number text.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{CStr, c_char};
use core::ptr;

use crate::os::*;

pub const FNV_BASIS: u64 = 1469598103934665603;

pub fn home_dir() -> String {
    unsafe {
        let h = getenv(c"HOME".as_ptr());
        if !h.is_null() && *h != 0 {
            return cstr_string(h);
        }
        let mut pw: Passwd = zeroed();
        let mut res: *mut Passwd = ptr::null_mut();
        let mut buf = [0 as c_char; 4096];
        if getpwuid_r(getuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut res) == 0
            && !res.is_null()
            && !(*res).pw_dir.is_null()
        {
            return cstr_string((*res).pw_dir);
        }
    }
    String::from("/")
}

/// A C string as a Rust string; invalid UTF-8 is replaced.
///
/// # Safety
/// `s` must point to a NUL-terminated string.
pub unsafe fn cstr_string(s: *const c_char) -> String {
    String::from_utf8_lossy(unsafe { CStr::from_ptr(s) }.to_bytes()).into_owned()
}

/// `s` with a NUL after it, to pass to C.
pub fn c_path(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 1);
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    out
}

pub fn now_seconds() -> i64 {
    unsafe { time(ptr::null_mut()) }
}

/// Reads a whole file (up to `max_bytes`). None if missing, unreadable or too large.
pub fn read_file(path: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let path = c_path(path);
    unsafe {
        let fd = open(path.as_ptr().cast(), O_RDONLY | O_CLOEXEC);
        if fd < 0 {
            return None;
        }
        let mut st: Stat = zeroed();
        if fstat(fd, &mut st) != 0 || st.st_size < 0 || st.st_size as u64 > max_bytes as u64 {
            close(fd);
            return None;
        }
        let mut out = vec![0u8; st.st_size as usize];
        let mut got = 0;
        while got < out.len() {
            let n = read(fd, out.as_mut_ptr().add(got).cast(), out.len() - got);
            if n < 0 {
                if errno() == EINTR {
                    continue;
                }
                close(fd);
                return None;
            }
            if n == 0 {
                break;
            }
            got += n as usize;
        }
        out.truncate(got);
        close(fd);
        Some(out)
    }
}

/// Overwrites a buffer that held secrets, then empties it.
pub fn secure_zero(bytes: &mut Vec<u8>) {
    for b in bytes.iter_mut() {
        unsafe { ptr::write_volatile(b, 0) };
    }
    bytes.clear();
}

pub fn secure_zero_string(s: &mut String) {
    secure_zero(unsafe { s.as_mut_vec() });
}

pub fn fnv1a(s: &[u8], mut h: u64) -> u64 {
    for &c in s {
        h ^= c as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// The splitmix64 finaliser: spreads a hash over the low bits used as a table index.
pub fn mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    x
}

/// `v` limited to `lo..=hi`. Unlike `f64::clamp` it never panics, and NaN passes through.
pub fn clamp<T: PartialOrd>(v: T, lo: T, hi: T) -> T {
    if v < lo {
        lo
    } else if hi < v {
        hi
    } else {
        v
    }
}

// Howard Hinnant's days_from_civil.
fn days_from_civil(mut y: i64, m: i32, d: i32) -> i64 {
    y -= (m <= 2) as i64;
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) as i64 + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn digits(s: &[u8], at: usize, n: usize) -> i32 {
    if at + n > s.len() {
        return -1;
    }
    let mut v = 0;
    for &c in &s[at..at + n] {
        if !c.is_ascii_digit() {
            return -1;
        }
        v = v * 10 + (c - b'0') as i32;
    }
    v
}

/// "2026-10-11T12:29:59.817889+00:00" / "...Z" -> unix seconds; 0 when invalid.
pub fn parse_iso8601(s: &[u8]) -> i64 {
    if s.len() < 19 || s[4] != b'-' || s[7] != b'-' || (s[10] != b'T' && s[10] != b' ') || s[13] != b':' || s[16] != b':'
    {
        return 0;
    }
    let (year, mon, day) = (digits(s, 0, 4), digits(s, 5, 2), digits(s, 8, 2));
    let (hour, min, sec) = (digits(s, 11, 2), digits(s, 14, 2), digits(s, 17, 2));
    if year < 0
        || !(1..=12).contains(&mon)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return 0;
    }
    let mut i = 19;
    if i < s.len() && s[i] == b'.' {
        i += 1;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
    }
    let mut offset = 0i64;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        let oh = digits(s, i + 1, 2);
        let m_at = if i + 3 < s.len() && s[i + 3] == b':' { i + 4 } else { i + 3 };
        let om = digits(s, m_at, 2);
        if oh < 0 {
            return 0;
        }
        offset = (oh as i64 * 3600 + (if om < 0 { 0 } else { om }) as i64 * 60) * if s[i] == b'-' { -1 } else { 1 };
    }
    days_from_civil(year as i64, mon, day) * 86400 + hour as i64 * 3600 + min as i64 * 60 + sec as i64 - offset
}

/// Local midnight of the day containing `t`, shifted by `day_offset` days (DST aware).
pub fn local_midnight(t: i64, day_offset: i32) -> i64 {
    let mut tm = localtime(t);
    tm.tm_mday += day_offset;
    tm.tm_hour = 0;
    tm.tm_min = 0;
    tm.tm_sec = 0;
    tm.tm_isdst = -1;
    unsafe { mktime(&mut tm) }
}

/// Like `strtoll(s, &end, 10)`: leading white space, a sign, then digits; saturates. Returns the
/// value and how many bytes were read (0 when there was no number).
pub fn c_strtol(s: &[u8]) -> (i64, usize) {
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let negative = i < s.len() && s[i] == b'-';
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        i += 1;
    }
    let start = i;
    let mut v: i64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        let d = (s[i] - b'0') as i64;
        v = if negative { v.saturating_mul(10).saturating_sub(d) } else { v.saturating_mul(10).saturating_add(d) };
        i += 1;
    }
    if i == start { (0, 0) } else { (v, i) }
}

// ---------------------------------------------------------------------------------------------
// Number text without Rust's formatting machinery: integers here, floats through snprintf.

pub fn push_int(s: &mut String, value: i64) {
    if value < 0 {
        s.push('-');
    }
    push_uint(s, value.unsigned_abs());
}

pub fn push_uint(s: &mut String, mut n: u64) {
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    s.push_str(unsafe { core::str::from_utf8_unchecked(&digits[i..]) });
}

pub fn int(value: i64) -> String {
    let mut s = String::new();
    push_int(&mut s, value);
    s
}

pub fn uint(value: u64) -> String {
    let mut s = String::new();
    push_uint(&mut s, value);
    s
}

/// snprintf with one double, e.g. `printf_f64(c"%.1f", v)`.
pub fn printf_f64(format: &CStr, value: f64) -> String {
    let mut buffer = [0u8; 64];
    let n = unsafe { snprintf(buffer.as_mut_ptr().cast(), buffer.len(), format.as_ptr(), value) };
    let len = (n.max(0) as usize).min(buffer.len() - 1);
    String::from_utf8_lossy(&buffer[..len]).into_owned()
}

/// Appends snprintf of one double.
pub fn push_f64(s: &mut String, format: &CStr, value: f64) {
    s.push_str(&printf_f64(format, value));
}

// ---------------------------------------------------------------------------------------------

/// A hash map from u64 keys to small plain values: open addressing with linear probing.
pub struct U64Map<V> {
    keys: Vec<u64>, // 0 = empty slot
    values: Vec<V>,
    len: usize,
    zero: Option<V>, // the value for key 0
}

impl<V: Copy + Default> U64Map<V> {
    pub const fn new() -> U64Map<V> {
        U64Map { keys: Vec::new(), values: Vec::new(), len: 0, zero: None }
    }

    pub fn clear(&mut self) {
        *self = U64Map::new();
    }

    /// The value for `key`, inserted as `V::default()` if missing, and whether it was inserted.
    pub fn entry(&mut self, key: u64) -> (&mut V, bool) {
        if key == 0 {
            let inserted = self.zero.is_none();
            return (self.zero.get_or_insert_with(V::default), inserted);
        }
        if (self.len + 1) * 4 > self.keys.len() * 3 {
            self.grow();
        }
        let mask = self.keys.len() - 1;
        let mut i = mix(key) as usize & mask;
        loop {
            let k = self.keys[i];
            if k == key {
                return (&mut self.values[i], false);
            }
            if k == 0 {
                self.keys[i] = key;
                self.values[i] = V::default();
                self.len += 1;
                return (&mut self.values[i], true);
            }
            i = (i + 1) & mask;
        }
    }

    fn grow(&mut self) {
        let capacity = if self.keys.is_empty() { 64 } else { self.keys.len() * 2 };
        let keys = core::mem::replace(&mut self.keys, vec![0; capacity]);
        let values = core::mem::replace(&mut self.values, vec![V::default(); capacity]);
        let mask = capacity - 1;
        for (k, v) in keys.into_iter().zip(values) {
            if k == 0 {
                continue;
            }
            let mut i = mix(k) as usize & mask;
            while self.keys[i] != 0 {
                i = (i + 1) & mask;
            }
            self.keys[i] = k;
            self.values[i] = v;
        }
    }
}

impl<V: Copy + Default> Default for U64Map<V> {
    fn default() -> Self {
        U64Map::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601() {
        assert_eq!(parse_iso8601(b"2026-10-11T12:29:59.817889+00:00"), 1791721799);
        assert_eq!(parse_iso8601(b"2026-10-11T12:29:59Z"), 1791721799);
        assert_eq!(parse_iso8601(b"2026-10-11T14:29:59+02:00"), 1791721799);
        assert_eq!(parse_iso8601(b"2026-13-11T12:29:59Z"), 0);
        assert_eq!(parse_iso8601(b"nonsense"), 0);
    }

    #[test]
    fn strtol() {
        assert_eq!(c_strtol(b" 429 30"), (429, 4));
        assert_eq!(c_strtol(b" 30"), (30, 3));
        assert_eq!(c_strtol(b""), (0, 0));
        assert_eq!(c_strtol(b" Wed, 21 Oct"), (0, 0));
        assert_eq!(c_strtol(b"-5x"), (-5, 2));
    }

    #[test]
    fn map() {
        let mut m: U64Map<u32> = U64Map::new();
        for k in 0..1000u64 {
            let (v, inserted) = m.entry(k * 7919);
            assert!(inserted);
            *v = k as u32;
        }
        for k in 0..1000u64 {
            let (v, inserted) = m.entry(k * 7919);
            assert!(!inserted);
            assert_eq!(*v, k as u32);
        }
    }
}
