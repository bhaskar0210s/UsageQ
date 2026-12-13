//! Minimal JSON DOM for small documents (API responses, credentials, config). Session logs are
//! scanned with a dedicated zero-copy parser in `costs`.

use alloc::string::String;
use alloc::vec::Vec;
use core::ptr;

use crate::os::strtod_l;
use crate::util::secure_zero;

#[derive(Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

static NULL: Value = Value::Null;
const MAX_DEPTH: i32 = 128;

impl Value {
    /// Object member lookup. A shared null value when absent.
    pub fn get(&self, key: &str) -> &Value {
        if let Value::Object(members) = self {
            for (k, v) in members {
                if k == key {
                    return v;
                }
            }
        }
        &NULL
    }

    pub fn is_number(&self) -> bool {
        matches!(self, Value::Number(_))
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    pub fn num(&self, fallback: f64) -> f64 {
        if let Value::Number(n) = self { *n } else { fallback }
    }

    /// The string, or "" for anything else.
    pub fn str(&self) -> &str {
        if let Value::String(s) = self { s } else { "" }
    }

    /// The elements of an array; none for anything else.
    pub fn items(&self) -> &[Value] {
        if let Value::Array(items) = self { items } else { &[] }
    }
}

impl core::ops::Index<&str> for Value {
    type Output = Value;
    fn index(&self, key: &str) -> &Value {
        self.get(key)
    }
}

struct Parser<'a> {
    s: &'a [u8],
    p: usize,
    depth: i32,
}

fn hex_digit(c: u8) -> i32 {
    match c {
        b'0'..=b'9' => (c - b'0') as i32,
        b'a'..=b'f' => (c - b'a') as i32 + 10,
        b'A'..=b'F' => (c - b'A') as i32 + 10,
        _ => -1,
    }
}

fn utf8(out: &mut Vec<u8>, cp: u32) {
    if cp < 0x80 {
        out.push(cp as u8);
    } else if cp < 0x800 {
        out.push((0xC0 | (cp >> 6)) as u8);
        out.push((0x80 | (cp & 0x3F)) as u8);
    } else if cp < 0x10000 {
        out.push((0xE0 | (cp >> 12)) as u8);
        out.push((0x80 | ((cp >> 6) & 0x3F)) as u8);
        out.push((0x80 | (cp & 0x3F)) as u8);
    } else {
        out.push((0xF0 | (cp >> 18)) as u8);
        out.push((0x80 | ((cp >> 12) & 0x3F)) as u8);
        out.push((0x80 | ((cp >> 6) & 0x3F)) as u8);
        out.push((0x80 | (cp & 0x3F)) as u8);
    }
}

fn into_string(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.p < self.s.len() && matches!(self.s[self.p], b' ' | b'\n' | b'\r' | b'\t') {
            self.p += 1;
        }
    }

    fn literal(&mut self, word: &[u8]) -> bool {
        if self.s.len() - self.p < word.len() || &self.s[self.p..self.p + word.len()] != word {
            return false;
        }
        self.p += word.len();
        true
    }

    fn hex4(&mut self) -> Option<u32> {
        if self.s.len() - self.p < 4 {
            return None;
        }
        let mut cp = 0u32;
        for i in 0..4 {
            let d = hex_digit(self.s[self.p + i]);
            if d < 0 {
                return None;
            }
            cp = (cp << 4) | d as u32;
        }
        self.p += 4;
        Some(cp)
    }

    fn string(&mut self) -> Option<String> {
        let mut out = Vec::new();
        self.p += 1; // opening quote
        loop {
            let start = self.p;
            let mut q = self.p;
            while q < self.s.len() && self.s[q] != b'"' && self.s[q] != b'\\' && self.s[q] >= 0x20 {
                q += 1;
            }
            out.extend_from_slice(&self.s[start..q]);
            self.p = q;
            if self.p >= self.s.len() {
                return None;
            }
            let c = self.s[self.p];
            self.p += 1;
            if c == b'"' {
                return Some(into_string(out));
            }
            if c != b'\\' || self.p >= self.s.len() {
                return None; // raw control character or dangling escape
            }
            let e = self.s[self.p];
            self.p += 1;
            match e {
                b'"' => out.push(b'"'),
                b'\\' => out.push(b'\\'),
                b'/' => out.push(b'/'),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'u' => {
                    let mut cp = self.hex4()?;
                    if (0xD800..=0xDBFF).contains(&cp) {
                        let mut lo = 0;
                        if self.s.len() - self.p >= 6 && self.s[self.p] == b'\\' && self.s[self.p + 1] == b'u' {
                            self.p += 2;
                            lo = self.hex4()?;
                        }
                        cp = if (0xDC00..=0xDFFF).contains(&lo) {
                            0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00)
                        } else {
                            0xFFFD
                        };
                    } else if (0xDC00..=0xDFFF).contains(&cp) {
                        cp = 0xFFFD;
                    }
                    utf8(&mut out, cp);
                }
                _ => return None,
            }
        }
    }

    fn number(&mut self) -> Option<Value> {
        let s = self.p;
        if self.p < self.s.len() && self.s[self.p] == b'-' {
            self.p += 1;
        }
        while self.p < self.s.len() && matches!(self.s[self.p], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
            self.p += 1;
        }
        let n = self.p - s;
        if n == 0 || n >= 64 {
            return None;
        }
        let mut buf = [0u8; 64];
        buf[..n].copy_from_slice(&self.s[s..self.p]);
        let mut stop = ptr::null_mut();
        // A null locale is "C": '.' is always the decimal point.
        let value = unsafe { strtod_l(buf.as_ptr().cast(), &mut stop, ptr::null_mut()) };
        if stop as usize != buf.as_ptr() as usize + n {
            return None;
        }
        Some(Value::Number(value))
    }

    fn array(&mut self) -> Option<Value> {
        self.p += 1;
        let mut items = Vec::new();
        self.ws();
        if self.p < self.s.len() && self.s[self.p] == b']' {
            self.p += 1;
            return Some(Value::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.ws();
            if self.p >= self.s.len() {
                return None;
            }
            match self.s[self.p] {
                b',' => self.p += 1,
                b']' => {
                    self.p += 1;
                    return Some(Value::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn object(&mut self) -> Option<Value> {
        self.p += 1;
        let mut members = Vec::new();
        self.ws();
        if self.p < self.s.len() && self.s[self.p] == b'}' {
            self.p += 1;
            return Some(Value::Object(members));
        }
        loop {
            self.ws();
            if self.p >= self.s.len() || self.s[self.p] != b'"' {
                return None;
            }
            let key = self.string()?;
            self.ws();
            if self.p >= self.s.len() || self.s[self.p] != b':' {
                return None;
            }
            self.p += 1;
            let value = self.value()?;
            members.push((key, value));
            self.ws();
            if self.p >= self.s.len() {
                return None;
            }
            match self.s[self.p] {
                b',' => self.p += 1,
                b'}' => {
                    self.p += 1;
                    return Some(Value::Object(members));
                }
                _ => return None,
            }
        }
    }

    fn value(&mut self) -> Option<Value> {
        self.ws();
        if self.p >= self.s.len() {
            return None;
        }
        match self.s[self.p] {
            c @ (b'{' | b'[') => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return None;
                }
                let v = if c == b'{' { self.object() } else { self.array() };
                self.depth -= 1;
                v
            }
            b'"' => self.string().map(Value::String),
            b't' => self.literal(b"true").then_some(Value::Bool(true)),
            b'f' => self.literal(b"false").then_some(Value::Bool(false)),
            b'n' => self.literal(b"null").then_some(Value::Null),
            _ => self.number(),
        }
    }
}

/// Parses a complete document; trailing non-whitespace is an error.
pub fn parse(text: &[u8]) -> Option<Value> {
    let mut parser = Parser { s: text, p: 0, depth: 0 };
    let v = parser.value()?;
    parser.ws();
    (parser.p == text.len()).then_some(v)
}

/// Parses the first value in `text` and ignores whatever follows it.
pub fn parse_prefix(text: &[u8]) -> Option<Value> {
    Parser { s: text, p: 0, depth: 0 }.value()
}

/// Overwrites every string in the tree before it is freed (used for credentials).
pub fn wipe(v: &mut Value) {
    match v {
        Value::String(s) => secure_zero(unsafe { s.as_mut_vec() }),
        Value::Array(items) => items.iter_mut().for_each(wipe),
        Value::Object(members) => {
            for (k, v) in members {
                secure_zero(unsafe { k.as_mut_vec() });
                wipe(v);
            }
        }
        _ => {}
    }
}

/// Appends `s` as a quoted, escaped JSON string literal.
pub fn append_quoted(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str("\\u00");
                out.push(HEX[(c as usize) >> 4] as char);
                out.push(HEX[(c as usize) & 15] as char);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        let v = parse(br#" {"a": [1, -2.5e1, "x\u00e9\ud83d\ude00"], "b": {"c": true, "d": null}} "#).unwrap();
        assert_eq!(v["a"].items().len(), 3);
        assert_eq!(v["a"].items()[1].num(0.0), -25.0);
        assert_eq!(v["a"].items()[2].str(), "x\u{e9}\u{1f600}");
        assert!(matches!(v["b"]["c"], Value::Bool(true)));
        assert!(matches!(v["b"]["d"], Value::Null));
        assert!(matches!(v["missing"]["deeper"], Value::Null));
        assert!(parse(b"{\"a\": 1} x").is_none());
        assert!(parse_prefix(b"{\"a\": 1} x").is_some());
        assert!(parse(b"[1-2]").is_none());
        let mut quoted = String::new();
        append_quoted(&mut quoted, "a\"b\\c\n\u{1}");
        assert_eq!(quoted, "\"a\\\"b\\\\c\\n\\u0001\"");
    }
}
