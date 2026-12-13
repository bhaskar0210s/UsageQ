//! Numbers, sizes, durations and dates as the card and the command line show them.

use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::CStr;

use crate::os::*;
use crate::util::{printf_f64, push_int, push_uint};

/// "$1,436.15"
pub fn format_usd(usd: f64) -> String {
    let mut cents = unsafe { llround(usd * 100.0) };
    let negative = cents < 0;
    if negative {
        cents = cents.wrapping_neg();
    }
    let mut digits = String::new();
    push_int(&mut digits, cents / 100);
    let mut out = String::from(if negative { "-$" } else { "$" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out.push('.');
    let fraction = cents % 100;
    out.push((b'0' + (fraction / 10) as u8) as char);
    out.push((b'0' + (fraction % 10) as u8) as char);
    out
}

/// "$1,436" from $100 up, "$12.40" below.
pub fn format_usd_short(usd: f64) -> String {
    if unsafe { fabs(usd) } < 100.0 {
        return format_usd(usd);
    }
    let mut full = format_usd(unsafe { round(usd) });
    full.truncate(full.len() - 3); // drop ".00"
    full
}

/// "366M", "3.7B", "2B"
pub fn format_tokens(mut tokens: f64) -> String {
    const SUFFIX: [&str; 5] = ["", "K", "M", "B", "T"];
    let mut i = 0;
    while tokens >= 999.5 && i < 4 {
        tokens /= 1000.0;
        i += 1;
    }
    if i == 0 {
        return printf_f64(c"%.0f", tokens);
    }
    let mut s = if tokens >= 99.95 {
        printf_f64(c"%.0f", tokens)
    } else {
        let mut s = printf_f64(c"%.1f", tokens);
        if s.len() > 2 && s.ends_with(".0") {
            s.truncate(s.len() - 2); // "2.0" -> "2"
        }
        s
    };
    s.push_str(SUFFIX[i]);
    s
}

/// "1.7 GB" (decimal units, like Finder)
pub fn format_bytes(bytes: u64) -> String {
    const UNIT: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 999.5 && i < 4 {
        v /= 1000.0;
        i += 1;
    }
    let mut s = String::new();
    if i == 0 {
        push_uint(&mut s, bytes);
        s.push_str(" bytes");
        return s;
    }
    s = printf_f64(if v >= 10.0 || i < 2 { c"%.0f" } else { c"%.1f" }, v);
    s.push(' ');
    s.push_str(UNIT[i]);
    s
}

/// "4h 26m", "5d 3h", "12m", "now"
pub fn format_countdown(seconds: i64) -> String {
    if seconds < 1 {
        return String::from("now");
    }
    let total = ((seconds + 59) / 60).max(1);
    let (d, h, m) = (total / 1440, (total / 60) % 24, total % 60);
    let mut s = String::new();
    let mut part = |value: i64, unit: char| {
        if !s.is_empty() {
            s.push(' ');
        }
        push_int(&mut s, value);
        s.push(unit);
    };
    if d > 0 {
        part(d, 'd');
        if h > 0 {
            part(h, 'h');
        } else if m > 0 {
            part(m, 'm');
        }
    } else if h > 0 {
        part(h, 'h');
        if m > 0 {
            part(m, 'm');
        }
    } else {
        part(m, 'm');
    }
    s
}

/// "just now", "5m ago"
pub fn format_ago(seconds: i64) -> String {
    if seconds < 60 {
        return String::from("just now");
    }
    let mut s = String::new();
    if seconds < 3600 {
        push_int(&mut s, seconds / 60);
        s.push_str("m ago");
    } else if seconds < 86400 {
        push_int(&mut s, seconds / 3600);
        s.push_str("h ago");
    } else {
        push_int(&mut s, seconds / 86400);
        s.push_str("d ago");
    }
    s
}

/// "23%"
pub fn format_percent(percent: f64) -> String {
    printf_f64(c"%.0f%%", unsafe { floor(percent + 0.5) })
}

fn strftime_text(tm: &Tm, format: &CStr) -> String {
    let mut buf = [0u8; 64];
    let n = unsafe { strftime(buf.as_mut_ptr().cast(), buf.len(), format.as_ptr(), tm) };
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// "Oct 9" (local time)
pub fn format_short_date(t: i64) -> String {
    strftime_text(&localtime(t), c"%b %-d")
}

/// "2026-10-09" (local time)
pub fn format_iso_date(t: i64) -> String {
    strftime_text(&localtime(t), c"%Y-%m-%d")
}

/// "2026-10-09T12:00:00Z"
pub fn format_iso_time(t: i64) -> String {
    let mut tm: Tm = zeroed();
    unsafe { gmtime_r(&t, &mut tm) };
    strftime_text(&tm, c"%Y-%m-%dT%H:%M:%SZ")
}

/// "claude-opus-5-5" -> "Opus 5.5", "claude-fable-5" -> "Fable 5", "claude-3-5-sonnet" -> "Sonnet 3.5".
/// Anything else is returned unchanged.
pub fn model_display_name(id: &str) -> String {
    let Some(rest) = id.strip_prefix("claude-") else { return String::from(id) };
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = rest;
    while !rest.is_empty() {
        match rest.find('-') {
            Some(dash) => {
                parts.push(&rest[..dash]);
                rest = &rest[dash + 1..];
            }
            None => {
                parts.push(rest);
                rest = "";
            }
        }
    }
    let numeric = |p: &str| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit());
    let mut family = String::new();
    let mut version = String::new();
    let mut i = 0;
    if !parts.is_empty() && !numeric(parts[0]) {
        family.push_str(parts[0]); // claude-<family>-<version>
        i += 1;
    }
    while i < parts.len() && numeric(parts[i]) {
        if !version.is_empty() {
            version.push('.');
        }
        version.push_str(parts[i]);
        i += 1;
    }
    if family.is_empty() && i + 1 == parts.len() {
        family.push_str(parts[i]); // claude-<version>-<family>
        i += 1;
    }
    if family.is_empty() || i != parts.len() {
        return String::from(id);
    }
    if let Some(first) = unsafe { family.as_bytes_mut() }.first_mut() {
        first.make_ascii_uppercase();
    }
    if version.is_empty() {
        family
    } else {
        family.push(' ');
        family.push_str(&version);
        family
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format_percent(74.6), "75%");
        assert_eq!(format_percent(0.0), "0%");
        assert_eq!(format_countdown(0), "now");
        assert_eq!(format_countdown(59), "1m");
        assert_eq!(format_countdown(3660), "1h 1m");
        assert_eq!(format_countdown(4 * 86400 + 3600), "4d 1h");
        assert_eq!(format_usd(1436.149), "$1,436.15");
        assert_eq!(format_usd(-0.5), "-$0.50");
        assert_eq!(format_usd_short(1436.6), "$1,437");
        assert_eq!(format_usd_short(12.4), "$12.40");
        assert_eq!(format_tokens(366e6), "366M");
        assert_eq!(format_tokens(3.7e9), "3.7B");
        assert_eq!(format_tokens(2e9), "2B");
        assert_eq!(format_tokens(950.0), "950");
        assert_eq!(format_bytes(1_420_000_000), "1.4 GB");
        assert_eq!(format_bytes(12), "12 bytes");
        assert_eq!(format_bytes(12_300), "12 KB");
        assert_eq!(model_display_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_display_name("claude-fable-5"), "Fable 5");
        assert_eq!(model_display_name("claude-3-5-sonnet"), "Sonnet 3.5");
        assert_eq!(model_display_name("gpt-x"), "gpt-x");
        assert_eq!(model_display_name("claude-"), "claude-");
        assert_eq!(model_display_name("claude-opus-"), "Opus");
    }
}
