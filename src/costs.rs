//! Estimated cost and token totals from Claude Code's local session logs
//! (~/.claude/projects/**/*.jsonl), priced at Anthropic API list rates.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{CStr, c_char};
use core::ptr;

use crate::os::*;
use crate::pages::PageArray;
use crate::util::*;

/// $ per million tokens. Cache writes cost 1.25x input (5-minute TTL) or 2x input (1-hour TTL).
pub struct Price {
    model: &'static str,
    input: f64,
    output: f64,
    cache_read: f64,
    long_context_above: i64, // prompt size that switches the whole request to long rates; 0 = flat
    input_long: f64,
    output_long: f64,
    cache_read_long: f64,
    fast_multiplier: f64, // `"speed": "fast"` responses
}

const HISTORY_DAYS: i32 = 32; // full days kept before today
const DAYS: usize = HISTORY_DAYS as usize + 1; // ... plus today
const SLOT_SECONDS: i64 = 900; // 15 minutes: every UTC offset is a multiple of this
const INITIAL_BUFFER: usize = 1 << 20;
const MAX_LINE: usize = 64 << 20;
const FAST: u32 = 1;
const LONG: u32 = 2;

const fn flat(model: &'static str, input: f64, output: f64, read: f64, fast: f64) -> Price {
    Price {
        model,
        input,
        output,
        cache_read: read,
        long_context_above: 0,
        input_long: input,
        output_long: output,
        cache_read_long: read,
        fast_multiplier: fast,
    }
}

#[allow(clippy::too_many_arguments)]
const fn tiered(model: &'static str, input: f64, output: f64, read: f64, above: i64, in2: f64, out2: f64, read2: f64) -> Price {
    Price {
        model,
        input,
        output,
        cache_read: read,
        long_context_above: above,
        input_long: in2,
        output_long: out2,
        cache_read_long: read2,
        fast_multiplier: 1.0,
    }
}

// Anthropic API list prices, October 2026. Matched by longest model-name prefix.
static PRICES: [Price; 23] = [
    flat("claude-fable-5-1", 10.0, 50.0, 0.25, 1.0),
    flat("claude-mythos-5-1", 10.0, 50.0, 0.25, 1.0),
    flat("claude-fable-5", 10.0, 50.0, 1.0, 1.0),
    flat("claude-mythos-5", 10.0, 50.0, 1.0, 1.0),
    flat("claude-opus-5-5", 4.0, 20.0, 0.2, 2.0),
    flat("claude-opus-5", 5.0, 25.0, 0.5, 2.0),
    flat("claude-opus-4-8", 5.0, 25.0, 0.5, 1.0),
    flat("claude-opus-4-7", 5.0, 25.0, 0.5, 1.0),
    flat("claude-opus-4-6", 5.0, 25.0, 0.5, 1.0),
    flat("claude-opus-4-5", 5.0, 25.0, 0.5, 1.0),
    flat("claude-opus-4-1", 15.0, 75.0, 1.5, 1.0),
    flat("claude-opus-4", 15.0, 75.0, 1.5, 1.0),
    flat("claude-sonnet-5-5", 2.0, 10.0, 0.2, 1.0),
    flat("claude-sonnet-5", 2.0, 10.0, 0.2, 1.0),
    flat("claude-sonnet-4-6", 3.0, 15.0, 0.3, 1.0),
    tiered("claude-sonnet-4-5", 3.0, 15.0, 0.3, 200000, 6.0, 22.5, 0.6),
    tiered("claude-sonnet-4", 3.0, 15.0, 0.3, 200000, 6.0, 22.5, 0.6),
    flat("claude-3-7-sonnet", 3.0, 15.0, 0.3, 1.0),
    flat("claude-3-5-sonnet", 3.0, 15.0, 0.3, 1.0),
    tiered("claude-haiku-5-5", 0.1, 0.5, 0.01, 100000, 0.5, 2.5, 0.05),
    flat("claude-haiku-4-5", 1.0, 5.0, 0.1, 1.0),
    flat("claude-3-5-haiku", 0.8, 4.0, 0.08, 1.0),
    flat("claude-3-haiku", 0.25, 1.25, 0.03, 1.0),
];

fn find_price(name: &str) -> Option<&'static Price> {
    let mut best: Option<&'static Price> = None;
    let mut best_length = 0;
    for p in &PRICES {
        let n = p.model.len();
        if n > best_length && name.starts_with(p.model) && (name.len() == n || name.as_bytes()[n] == b'-') {
            best = Some(p);
            best_length = n;
        }
    }
    best
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// "us.anthropic.claude-opus-4-5-20251101-v1:0", "claude-opus-4-5@20251101", "claude-opus-5-5[1m]"
/// -> "claude-opus-4-5" / "claude-opus-5-5".
fn normalize_model(raw: &[u8]) -> String {
    let mut m = raw;
    if let Some(a) = find_bytes(m, b"anthropic.") {
        m = &m[a + 10..];
    }
    if let Some(cut) = m.iter().position(|&c| c == b'@' || c == b'[') {
        m = &m[..cut];
    }
    if let Some(v) = m.windows(2).rposition(|w| w == b"-v") {
        if m[v..].contains(&b':') {
            m = &m[..v];
        }
    }
    if m.len() > 9 && m[m.len() - 9] == b'-' && m[m.len() - 8..].iter().all(|c| c.is_ascii_digit()) {
        m = &m[..m.len() - 9];
    }
    String::from_utf8_lossy(m).into_owned()
}

// ---------------------------------------------------------------------------------------------
// Zero-copy reader for one JSONL line. It extracts only the fields we price and skips the rest
// (message content can be megabytes) with memchr-driven string skipping. Positions are indices
// into the line.

#[derive(Default)]
struct Line<'a> {
    kind: &'a [u8],
    timestamp: &'a [u8],
    request_id: &'a [u8],
    session_id: &'a [u8],
    message_id: &'a [u8],
    model: &'a [u8],
    speed: &'a [u8],
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: i64,
    has_usage: bool,
}

fn find_byte(hay: &[u8], c: u8) -> Option<usize> {
    let p = unsafe { memchr(hay.as_ptr().cast(), c as i32, hay.len()) };
    if p.is_null() { None } else { Some(p as usize - hay.as_ptr() as usize) }
}

#[inline]
fn skip_space(b: &[u8], p: &mut usize) {
    while *p < b.len() && b[*p] <= b' ' {
        *p += 1;
    }
}

/// `p` is at an opening quote; leaves it after the closing quote. Escapes are not decoded.
#[inline]
fn read_string<'a>(b: &'a [u8], p: &mut usize) -> Option<&'a [u8]> {
    let s = *p + 1;
    *p = s;
    loop {
        let q = *p + find_byte(&b[*p..], b'"')?;
        let mut k = q;
        while k > s && b[k - 1] == b'\\' {
            k -= 1;
        }
        *p = q + 1;
        if (q - k) & 1 == 0 {
            return Some(&b[s..q]);
        }
    }
}

fn skip_value(b: &[u8], p: &mut usize) -> bool {
    skip_space(b, p);
    if *p >= b.len() {
        return false;
    }
    if b[*p] == b'"' {
        return read_string(b, p).is_some();
    }
    if b[*p] == b'{' || b[*p] == b'[' {
        let mut depth = 0;
        while *p < b.len() {
            let c = b[*p];
            if c == b'"' {
                if read_string(b, p).is_none() {
                    return false;
                }
                continue;
            }
            if c == b'{' || c == b'[' {
                depth += 1;
            } else if c == b'}' || c == b']' {
                depth -= 1;
                if depth == 0 {
                    *p += 1;
                    return true;
                }
            }
            *p += 1;
        }
        return false;
    }
    while *p < b.len() && b[*p] != b',' && b[*p] != b'}' && b[*p] != b']' && b[*p] > b' ' {
        *p += 1;
    }
    true
}

fn read_text<'a>(b: &'a [u8], p: &mut usize, out: &mut &'a [u8]) -> bool {
    if *p < b.len() && b[*p] == b'"' {
        return match read_string(b, p) {
            Some(s) => {
                *out = s;
                true
            }
            None => false,
        };
    }
    skip_value(b, p)
}

fn read_count(b: &[u8], p: &mut usize, out: &mut i64) -> bool {
    if *p < b.len() && b[*p].is_ascii_digit() {
        let mut v: i64 = 0;
        while *p < b.len() && b[*p].is_ascii_digit() {
            if v < 1 << 40 {
                v = v * 10 + (b[*p] - b'0') as i64;
            }
            *p += 1;
        }
        *out = v;
        return if *p < b.len() && matches!(b[*p], b'.' | b'e' | b'E') { skip_value(b, p) } else { true };
    }
    skip_value(b, p) // null, negative or malformed: ignore
}

fn members<'a>(b: &'a [u8], p: &mut usize, mut on_member: impl FnMut(&'a [u8], &mut usize) -> bool) -> bool {
    skip_space(b, p);
    if *p >= b.len() || b[*p] != b'{' {
        return skip_value(b, p);
    }
    *p += 1;
    skip_space(b, p);
    if *p < b.len() && b[*p] == b'}' {
        *p += 1;
        return true;
    }
    loop {
        skip_space(b, p);
        if *p >= b.len() || b[*p] != b'"' {
            return false;
        }
        let Some(key) = read_string(b, p) else { return false };
        skip_space(b, p);
        if *p >= b.len() || b[*p] != b':' {
            return false;
        }
        *p += 1;
        skip_space(b, p);
        if !on_member(key, p) {
            return false;
        }
        skip_space(b, p);
        if *p >= b.len() {
            return false;
        }
        match b[*p] {
            b',' => *p += 1,
            b'}' => {
                *p += 1;
                return true;
            }
            _ => return false,
        }
    }
}

/// Whether `b` contains `"usage":`. NEON tests 16 start positions at once for the key's first and
/// last bytes; only the few positions where both match get a full compare.
fn has_usage_key(b: &[u8]) -> bool {
    use core::arch::aarch64::*;
    const KEY: &[u8; 8] = b"\"usage\":";
    const LEN: usize = KEY.len();
    let mut p = 0;
    unsafe {
        let quote = vdupq_n_u8(b'"');
        let colon = vdupq_n_u8(b':');
        while b.len() - p >= 16 + LEN - 1 {
            let at = b.as_ptr().add(p);
            let hits = vandq_u8(vceqq_u8(vld1q_u8(at), quote), vceqq_u8(vld1q_u8(at.add(LEN - 1)), colon));
            if vmaxvq_u8(hits) != 0 {
                let mut lanes = [0u8; 16];
                vst1q_u8(lanes.as_mut_ptr(), hits);
                for (i, &lane) in lanes.iter().enumerate() {
                    if lane != 0 && b[p + i + 1..p + i + LEN - 1] == KEY[1..LEN - 1] {
                        return true;
                    }
                }
            }
            p += 16;
        }
    }
    while b.len() - p >= LEN {
        if &b[p..p + LEN] == KEY {
            return true;
        }
        p += 1;
    }
    false
}

fn parse_line<'a>(b: &'a [u8], l: &mut Line<'a>) -> bool {
    let mut p = 0;
    members(b, &mut p, |k, q| match k {
        b"type" => read_text(b, q, &mut l.kind),
        b"timestamp" => read_text(b, q, &mut l.timestamp),
        b"requestId" => read_text(b, q, &mut l.request_id),
        b"sessionId" => read_text(b, q, &mut l.session_id),
        b"message" => members(b, q, |k2, r| match k2 {
            b"id" => read_text(b, r, &mut l.message_id),
            b"model" => read_text(b, r, &mut l.model),
            b"usage" => {
                l.has_usage = true;
                members(b, r, |k3, s| match k3 {
                    b"input_tokens" => read_count(b, s, &mut l.input),
                    b"output_tokens" => read_count(b, s, &mut l.output),
                    b"cache_read_input_tokens" => read_count(b, s, &mut l.cache_read),
                    b"cache_creation_input_tokens" => read_count(b, s, &mut l.cache_write),
                    b"speed" => read_text(b, s, &mut l.speed),
                    b"cache_creation" => members(b, s, |k4, t| match k4 {
                        b"ephemeral_1h_input_tokens" => read_count(b, t, &mut l.cache_write_1h),
                        _ => skip_value(b, t),
                    }),
                    _ => skip_value(b, s),
                })
            }
            _ => skip_value(b, r),
        }),
        _ => skip_value(b, q),
    })
}

fn message_cost(p: Option<&Price>, l: &Line, flags: u32) -> f64 {
    let Some(p) = p else { return 0.0 };
    let long_rates = flags & LONG != 0;
    let input = if long_rates { p.input_long } else { p.input };
    let output = if long_rates { p.output_long } else { p.output };
    let read = if long_rates { p.cache_read_long } else { p.cache_read };
    let write_1h = clamp(l.cache_write_1h, 0, l.cache_write);
    let write_5m = l.cache_write - write_1h;
    let usd = (l.input as f64 * input
        + l.output as f64 * output
        + l.cache_read as f64 * read
        + write_5m as f64 * input * 1.25
        + write_1h as f64 * input * 2.0)
        / 1e6;
    if flags & FAST != 0 { usd * p.fast_multiplier } else { usd }
}

fn output_cost(p: Option<&Price>, tokens: u32, flags: u32) -> f64 {
    let Some(p) = p else { return 0.0 };
    let usd = tokens as f64 * (if flags & LONG != 0 { p.output_long } else { p.output }) / 1e6;
    if flags & FAST != 0 { usd * p.fast_multiplier } else { usd }
}

// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
pub struct DayUsage {
    pub cost: f64,
    pub tokens: u64,
}

impl core::ops::AddAssign for DayUsage {
    fn add_assign(&mut self, o: DayUsage) {
        self.cost += o.cost;
        self.tokens += o.tokens;
    }
}

#[derive(Clone, Default)]
pub struct ModelUsage {
    pub model: String, // model id, e.g. "claude-opus-5-5"; empty = no entry
    pub cost: f64,
    pub tokens: u64,
}

#[derive(Clone, Default)]
pub struct CostSummary {
    pub valid: bool,
    pub first_day: i64,                      // local midnight of days[0]
    pub days: [DayUsage; 30],                // oldest first; days[29] is today
    pub day_models: [[ModelUsage; 2]; 30],   // each day's top two models by cost
    pub today: DayUsage,
    pub last30: DayUsage,
    pub has_window: bool, // a weekly limit window is known
    pub window_start: i64,
    pub window_end: i64,
    pub window: DayUsage,
    pub previous_window: DayUsage,
    pub top_models: [ModelUsage; 2], // top two models over the last 30 days, by cost
    pub top_model: String,           // top_models[0].model
    pub messages: u64,               // deduplicated API responses in the scanned range
    pub unpriced_models: bool,       // tokens from a model with no known price
}

#[derive(Clone, Copy, Default)]
struct Slot {
    cost: f64,
    tokens: u64,
}

/// One deduplicated API response. Claude Code logs a response once per content block and in
/// every session that resumes it; repeats differ only in (partial) output tokens.
#[derive(Clone, Copy, Default)]
struct Entry {
    key: u64,
    output: u32,
    meta: u32, // slot | model << 12 | flags << 20
}

#[derive(Clone, Copy, Default)]
struct FileState {
    inode: u64,
    offset: u64,
}

struct Model {
    name: String,
    price: Option<&'static Price>,
}

/// Puts `entry` into an open-addressing table, or finds the slot already holding its key.
fn probe(table: &[Entry], key: u64) -> usize {
    let mask = table.len() - 1;
    let mut i = mix(key) as usize & mask;
    loop {
        let e = &table[i];
        if e.key == key || e.key == 0 {
            return i;
        }
        i = (i + 1) & mask;
    }
}

/// Keeps a running total of Claude Code's usage per 15 minutes and per model and day.
pub struct CostScanner {
    base: i64, // covered time range [base, end)
    end: i64,
    day_key: i32,
    gmt_offset: i64,
    day_start: Vec<i32>, // first slot of each day, plus one past the end
    slots: PageArray<Slot>, // 15-minute buckets
    slot_day: Vec<u8>,
    models: Vec<Model>,
    raw_models: Vec<(Vec<u8>, usize)>, // raw log name -> models index
    model_cost: Vec<f64>,              // models.len() x days
    model_tokens: Vec<u64>,            // models.len() x days
    table: PageArray<Entry>,           // open addressing, 16 bytes per response
    used: usize,
    files: U64Map<FileState>,
    buffer: PageArray<u8>, // read buffer, released after every update
    messages: u64,
    unpriced: bool,
}

impl Default for CostScanner {
    fn default() -> Self {
        CostScanner::new()
    }
}

impl CostScanner {
    pub const fn new() -> CostScanner {
        CostScanner {
            base: 0,
            end: 0,
            day_key: -1,
            gmt_offset: 0,
            day_start: Vec::new(),
            slots: PageArray::new(),
            slot_day: Vec::new(),
            models: Vec::new(),
            raw_models: Vec::new(),
            model_cost: Vec::new(),
            model_tokens: Vec::new(),
            table: PageArray::new(),
            used: 0,
            files: U64Map::new(),
            buffer: PageArray::new(),
            messages: 0,
            unpriced: false,
        }
    }

    fn reset(&mut self, now: i64) {
        let tm = localtime(now);
        self.day_key = (tm.tm_year + 1900) * 1000 + tm.tm_yday;
        self.gmt_offset = tm.tm_gmtoff;
        self.base = local_midnight(now, -HISTORY_DAYS);
        self.end = local_midnight(now, 1);

        let slot_count = ((self.end - self.base + SLOT_SECONDS - 1) / SLOT_SECONDS) as usize;
        self.slots.allocate(slot_count);
        self.slot_day = vec![0; slot_count];
        self.day_start = vec![0; DAYS + 1];
        for d in 0..=DAYS {
            self.day_start[d] = ((local_midnight(now, d as i32 - HISTORY_DAYS) - self.base) / SLOT_SECONDS) as i32;
        }
        for d in 0..DAYS {
            let mut s = self.day_start[d];
            while s < self.day_start[d + 1] && (s as usize) < slot_count {
                self.slot_day[s as usize] = d as u8;
                s += 1;
            }
        }

        self.models.clear();
        self.raw_models.clear();
        self.model_cost.clear();
        self.model_tokens.clear();
        self.table.allocate(1 << 14);
        self.used = 0;
        self.files.clear();
        self.messages = 0;
        self.unpriced = false;
    }

    /// Reads lines appended since the previous call. The first call (and the first call of each
    /// new local day) rescans everything modified in the last month.
    pub fn update(&mut self, now: i64) {
        let tm = localtime(now);
        if (tm.tm_year + 1900) * 1000 + tm.tm_yday != self.day_key || tm.tm_gmtoff != self.gmt_offset {
            self.reset(now);
        }

        let home = home_dir();
        let mut roots: Vec<String> = Vec::new();
        for suffix in ["/.claude/projects", "/.config/claude/projects"] {
            let mut root = home.clone();
            root.push_str(suffix);
            roots.push(root);
        }
        unsafe {
            let dir = getenv(c"CLAUDE_CONFIG_DIR".as_ptr());
            if !dir.is_null() && *dir != 0 {
                let mut custom = cstr_string(dir);
                custom.push_str("/projects");
                if !roots.contains(&custom) {
                    roots.push(custom);
                }
            }
        }
        for root in &roots {
            self.scan_tree(root);
        }
        self.buffer.release(); // don't hold the read buffer between scans
    }

    fn scan_tree(&mut self, root: &str) {
        let root = c_path(root);
        unsafe {
            let mut root_stat: Stat = zeroed();
            if stat(root.as_ptr().cast(), &mut root_stat) != 0 || !is_dir(&root_stat) {
                return;
            }
            let paths = [root.as_ptr() as *mut c_char, ptr::null_mut()];
            let fts = fts_open(paths.as_ptr(), FTS_PHYSICAL | FTS_NOCHDIR | FTS_COMFOLLOW, ptr::null());
            if fts.is_null() {
                return;
            }
            loop {
                let ent = fts_read(fts);
                if ent.is_null() {
                    break;
                }
                if (*ent).fts_info != FTS_F {
                    continue;
                }
                let len = (*ent).fts_pathlen as usize;
                let path = core::slice::from_raw_parts((*ent).fts_path.cast::<u8>(), len);
                if len < 6 || &path[len - 6..] != b".jsonl" {
                    continue;
                }
                let st = &*(*ent).fts_statp;
                if st.st_mtimespec.tv_sec < self.base {
                    continue; // nothing in range
                }
                let (state, _) = self.files.entry(fnv1a(path, FNV_BASIS));
                if state.inode != st.st_ino {
                    state.inode = st.st_ino;
                    state.offset = 0;
                }
                let size = st.st_size as u64;
                if size < state.offset {
                    state.offset = 0; // rewritten: re-read (dedup prevents double counting)
                }
                if size > state.offset {
                    let mut copy = *state;
                    self.scan_file(CStr::from_ptr((*ent).fts_path), &mut copy);
                    *self.files.entry(fnv1a(path, FNV_BASIS)).0 = copy;
                }
            }
            fts_close(fts);
        }
    }

    fn scan_file(&mut self, path: &CStr, state: &mut FileState) {
        let fd = unsafe { open(path.as_ptr(), O_RDONLY | O_CLOEXEC) };
        if fd < 0 {
            return;
        }
        let mut buffer = core::mem::take(&mut self.buffer);
        if buffer.is_empty() && !buffer.allocate(INITIAL_BUFFER) {
            unsafe { close(fd) };
            return;
        }
        let mut line_start = state.offset; // file offset of buffer[0]
        let mut have = 0usize;
        let mut skipping = false; // inside a line too long to buffer
        loop {
            if have == buffer.len() {
                if buffer.len() < MAX_LINE && buffer.grow(buffer.len() * 2) {
                    // keep reading into the larger buffer
                } else {
                    skipping = true;
                    line_start += have as u64;
                    have = 0;
                }
            }
            let n = unsafe {
                pread(fd, buffer.as_mut_ptr().add(have).cast(), buffer.len() - have, (line_start + have as u64) as i64)
            };
            if n < 0 && errno() == EINTR {
                continue;
            }
            if n <= 0 {
                break;
            }
            have += n as usize;

            let mut line = 0;
            while let Some(nl) = find_byte(&buffer[line..have], b'\n') {
                let nl = line + nl;
                if skipping {
                    skipping = false;
                } else {
                    self.ingest(&buffer[line..nl]);
                }
                line = nl + 1;
            }
            if line > 0 {
                buffer.copy_within(line..have, 0);
                have -= line;
                line_start += line as u64;
                if !skipping {
                    state.offset = line_start; // a trailing partial line is re-read next time
                }
            }
        }
        unsafe { close(fd) };
        self.buffer = buffer;
    }

    fn model_index(&mut self, raw: &[u8]) -> Option<usize> {
        if raw.is_empty() || raw[0] == b'<' {
            return None; // "<synthetic>" placeholder messages
        }
        for (name, index) in &self.raw_models {
            if name.as_slice() == raw {
                return Some(*index);
            }
        }
        let name = normalize_model(raw);
        let index = match self.models.iter().rposition(|m| m.name == name) {
            Some(index) => index,
            None => {
                if self.models.len() >= 255 {
                    return None;
                }
                let price = find_price(&name);
                self.models.push(Model { name, price });
                self.model_cost.resize(self.models.len() * DAYS, 0.0);
                self.model_tokens.resize(self.models.len() * DAYS, 0);
                self.models.len() - 1
            }
        };
        self.raw_models.push((raw.to_vec(), index));
        Some(index)
    }

    fn grow(&mut self) {
        let mut bigger = PageArray::<Entry>::new();
        if !bigger.allocate(self.table.len() * 2) {
            return; // out of memory: keep probing the full table
        }
        for e in self.table.iter() {
            if e.key != 0 {
                let i = probe(&bigger, e.key);
                bigger[i] = *e;
            }
        }
        self.table = bigger;
    }

    fn ingest(&mut self, line: &[u8]) {
        if line.len() < 64 || !has_usage_key(line) {
            return;
        }
        let mut l = Line::default();
        if !parse_line(line, &mut l) || l.kind != b"assistant" || !l.has_usage {
            return;
        }
        if l.input <= 0 && l.output <= 0 && l.cache_read <= 0 && l.cache_write <= 0 {
            return;
        }
        let ts = parse_iso8601(l.timestamp);
        if ts < self.base || ts >= self.end {
            return;
        }
        let slot = (ts - self.base) / SLOT_SECONDS;
        if slot < 0 || slot >= self.slots.len() as i64 {
            return;
        }
        let slot = slot as usize;
        let Some(model) = self.model_index(l.model) else { return };
        let price = self.models[model].price;

        let mut flags = 0;
        if l.speed == b"fast" {
            flags |= FAST;
        }
        if let Some(p) = price {
            if p.long_context_above > 0 && l.input + l.cache_read + l.cache_write > p.long_context_above {
                flags |= LONG;
            }
        }
        let output = l.output.min(u32::MAX as i64) as u32;

        if !l.message_id.is_empty() {
            let mut key = fnv1a(b"|", fnv1a(l.message_id, FNV_BASIS));
            key = fnv1a(if l.request_id.is_empty() { l.session_id } else { l.request_id }, key);
            if key == 0 {
                key = 1;
            }
            let i = probe(&self.table, key);
            let entry = self.table[i];
            if entry.key == key {
                if output > entry.output {
                    // a later copy carries the final output count
                    let delta = output - entry.output;
                    self.table[i].output = output;
                    let s = (entry.meta & 0xFFF) as usize;
                    let m = ((entry.meta >> 12) & 0xFF) as usize;
                    let cost = output_cost(self.models[m].price, delta, entry.meta >> 20);
                    self.slots[s].cost += cost;
                    self.slots[s].tokens += delta as u64;
                    let cell = m * DAYS + self.slot_day[s] as usize;
                    self.model_cost[cell] += cost;
                    self.model_tokens[cell] += delta as u64;
                }
                return;
            }
            self.table[i] = Entry { key, output, meta: slot as u32 | (model as u32) << 12 | flags << 20 };
            self.used += 1;
            if self.used * 4 >= self.table.len() * 3 {
                self.grow();
            }
        }

        let cost = message_cost(price, &l, flags);
        let tokens = (l.input + l.output + l.cache_read + l.cache_write) as u64;
        if price.is_none() {
            self.unpriced = true;
        }
        self.slots[slot].cost += cost;
        self.slots[slot].tokens += tokens;
        let cell = model * DAYS + self.slot_day[slot] as usize;
        self.model_cost[cell] += cost;
        self.model_tokens[cell] += tokens;
        self.messages += 1;
    }

    fn sum_range(&self, from: i64, to: i64) -> DayUsage {
        let mut u = DayUsage::default();
        // Edges snap to the nearest 15-minute boundary.
        let slot_at = |t: i64| (t - self.base + SLOT_SECONDS / 2) / SLOT_SECONDS;
        let a = (if from < self.base { 0 } else { slot_at(from) }).max(0);
        let b = (if to < self.base { 0 } else { slot_at(to) }).min(self.slots.len() as i64);
        let mut k = a;
        while k < b {
            u.cost += self.slots[k as usize].cost;
            u.tokens += self.slots[k as usize].tokens;
            k += 1;
        }
        u
    }

    /// `window_end`: reset time of the weekly limit window (0 if unknown).
    pub fn summarize(&self, _now: i64, window_end: i64) -> CostSummary {
        let mut s = CostSummary::default();
        if self.slots.is_empty() {
            return s;
        }
        s.valid = true;
        let today = HISTORY_DAYS as usize;
        for i in 0..30 {
            let d = today - 29 + i;
            let mut u = DayUsage::default();
            for k in self.day_start[d]..self.day_start[d + 1] {
                u.cost += self.slots[k as usize].cost;
                u.tokens += self.slots[k as usize].tokens;
            }
            s.days[i] = u;
            s.last30 += u;
        }
        let beats = |u: &ModelUsage, o: &ModelUsage| {
            o.model.is_empty() || u.cost > o.cost || (u.cost == o.cost && u.tokens > o.tokens)
        };
        let place = |top: &mut [ModelUsage; 2], u: ModelUsage| {
            if beats(&u, &top[0]) {
                top[1] = core::mem::take(&mut top[0]);
                top[0] = u;
            } else if beats(&u, &top[1]) {
                top[1] = u;
            }
        };
        for i in 0..30 {
            let d = today - 29 + i;
            for (m, model) in self.models.iter().enumerate() {
                let (cost, tokens) = (self.model_cost[m * DAYS + d], self.model_tokens[m * DAYS + d]);
                if cost <= 0.0 && tokens == 0 {
                    continue;
                }
                place(&mut s.day_models[i], ModelUsage { model: model.name.clone(), cost, tokens });
            }
        }
        s.first_day = self.base + self.day_start[today - 29] as i64 * SLOT_SECONDS;
        s.today = s.days[29];
        if window_end > 0 {
            s.has_window = true;
            s.window_end = window_end;
            s.window_start = window_end - 7 * 86400;
            s.window = self.sum_range(s.window_start, window_end);
            s.previous_window = self.sum_range(s.window_start - 7 * 86400, s.window_start);
        }
        for (m, model) in self.models.iter().enumerate() {
            // the top two over the whole 30 days
            let mut u = ModelUsage { model: String::new(), cost: 0.0, tokens: 0 };
            for d in today - 29..=today {
                u.cost += self.model_cost[m * DAYS + d];
                u.tokens += self.model_tokens[m * DAYS + d];
            }
            if u.cost <= 0.0 && u.tokens == 0 {
                continue;
            }
            u.model = model.name.clone();
            place(&mut s.top_models, u);
        }
        s.top_model = s.top_models[0].model.clone();
        s.messages = self.messages;
        s.unpriced_models = self.unpriced;
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models() {
        assert_eq!(normalize_model(b"us.anthropic.claude-opus-4-5-20251101-v1:0"), "claude-opus-4-5");
        assert_eq!(normalize_model(b"claude-opus-4-5@20251101"), "claude-opus-4-5");
        assert_eq!(normalize_model(b"claude-opus-5-5[1m]"), "claude-opus-5-5");
        assert_eq!(find_price("claude-opus-4-5").map(|p| p.model), Some("claude-opus-4-5"));
        assert_eq!(find_price("claude-opus-4").map(|p| p.model), Some("claude-opus-4"));
        assert_eq!(find_price("claude-opus-45").map(|p| p.model), None);
    }

    #[test]
    fn line() {
        let text = br#"{"type":"assistant","timestamp":"2026-12-13T09:00:00.000Z","requestId":"req_1","message":{"id":"msg_1","model":"claude-opus-5-5","content":[{"type":"text","text":"a \"quoted\" \\ \"usage\": {}"}],"usage":{"input_tokens":12,"cache_creation_input_tokens":100,"cache_read_input_tokens":2000,"cache_creation":{"ephemeral_1h_input_tokens":40},"output_tokens":345.0,"speed":"fast"}},"sessionId":"s"}"#;
        assert!(has_usage_key(text));
        assert!(!has_usage_key(br#"{"type":"user","message":{"content":"no key in here at all, just words"}}"#));
        let mut l = Line::default();
        assert!(parse_line(text, &mut l));
        assert_eq!(l.kind, b"assistant");
        assert_eq!(l.message_id, b"msg_1");
        assert_eq!((l.input, l.output, l.cache_read, l.cache_write, l.cache_write_1h), (12, 345, 2000, 100, 40));
        assert_eq!(l.speed, b"fast");
        let cost = message_cost(find_price("claude-opus-5-5"), &l, FAST);
        let expected = (12.0 * 4.0 + 345.0 * 20.0 + 2000.0 * 0.2 + 60.0 * 4.0 * 1.25 + 40.0 * 4.0 * 2.0) / 1e6 * 2.0;
        assert!((cost - expected).abs() < 1e-12);
    }
}
