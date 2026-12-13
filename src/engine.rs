//! Ties the data sources together. Not thread-safe: drive one Engine from one queue.

use alloc::string::String;
use alloc::vec::Vec;

use crate::costs::{CostScanner, CostSummary, DayUsage};
use crate::format::*;
use crate::json::append_quoted;
use crate::os::tzset;
use crate::storage::{StorageInfo, measure_storage};
use crate::usage::*;
use crate::util::*;

/// Why the limits may be missing or stale.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum NoticeKind {
    #[default]
    None,
    SignedOut,   // Claude Code has no sign-in on this Mac
    Renew,       // Claude Code's sign-in ran out; it renews it the next time it runs
    NoAccess,    // the sign-in can't read usage limits (an API key, not a Claude plan)
    BadResponse, // the server answered with something unexpected
    RateLimited, // the server asked Usage? to check less often
    Offline,
}

impl NoticeKind {
    pub fn from_index(i: i32) -> NoticeKind {
        match i {
            1 => NoticeKind::SignedOut,
            2 => NoticeKind::Renew,
            3 => NoticeKind::NoAccess,
            4 => NoticeKind::BadResponse,
            5 => NoticeKind::RateLimited,
            6 => NoticeKind::Offline,
            _ => NoticeKind::None,
        }
    }
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub updated_at: i64,            // last successful limits fetch
    pub windows: Vec<LimitWindow>,  // last known limits (kept when a fetch fails)
    pub notice_kind: NoticeKind,
    pub notice: String,             // one-line title for notice_kind; empty when fine
    pub http_status: i32,           // for BadResponse
    pub retry_at: i64,              // for RateLimited: when Usage? checks again
    pub account: Account,
    pub cost: CostSummary,
    pub storage: StorageInfo,
}

#[derive(Default)]
pub struct Engine {
    creds: Credentials,
    rejected_token: u64, // hash of a token the API refused; wait for Claude Code to renew it
    account_read_at: i64,
    last_fetch_at: i64,
    retry_after: i64,
    rate_limit_strikes: i32,
    last_error: FetchError,
    last_status: i32,
    storage_at: i64,
    scanner: CostScanner,
    snap: Snapshot,
}

impl Engine {
    pub fn snapshot(&self) -> &Snapshot {
        &self.snap
    }

    fn token_hash(&self) -> u64 {
        if self.creds.valid() { fnv1a(self.creds.access_token.as_bytes(), FNV_BASIS) } else { 0 }
    }

    /// Fetches limits (at most every 30 s) and reads new log lines. Disk usage is only measured
    /// when asked for, at most once a minute.
    pub fn refresh(&mut self, now: i64, measure_storage_now: bool) {
        unsafe { tzset() }; // pick up time zone changes

        if !self.creds.valid() || self.creds.expired(now) || self.token_hash() == self.rejected_token {
            // Claude Code renews its own token; re-read the Keychain until a usable one shows up.
            let before = self.token_hash();
            let mut fresh = Credentials::default();
            if read_credentials(&mut fresh) {
                self.creds = fresh;
            }
            if self.token_hash() != before {
                // a new sign-in: check with it right away
                self.last_fetch_at = 0;
                if self.last_error == FetchError::Unauthorized {
                    self.last_error = FetchError::None;
                }
            }
        }
        if self.snap.account.email.is_empty() || now - self.account_read_at >= 600 {
            self.snap.account = read_account(&self.creds);
            self.account_read_at = now;
        }

        let usable = self.creds.valid() && !self.creds.expired(now) && self.token_hash() != self.rejected_token;
        // The endpoint rate-limits bursts, so repeated menu clicks reuse a fetch from the last 30 s.
        if usable && now >= self.retry_after && now - self.last_fetch_at >= 30 {
            self.last_fetch_at = now;
            let r = fetch_usage(&self.creds.access_token);
            self.last_error = r.error;
            self.last_status = r.http_status;
            match r.error {
                FetchError::None => {
                    self.snap.windows = r.windows;
                    self.snap.updated_at = now;
                    self.rate_limit_strikes = 0;
                    self.retry_after = 0;
                }
                FetchError::Unauthorized => self.rejected_token = self.token_hash(),
                FetchError::RateLimited => {
                    self.rate_limit_strikes = (self.rate_limit_strikes + 1).min(5);
                    self.retry_after = now
                        + if r.retry_after > 0 {
                            clamp(r.retry_after as i64, 30, 3600)
                        } else {
                            60i64 << self.rate_limit_strikes
                        };
                }
                _ => {}
            }
        }

        // Transient failures stay quiet while the last update is recent; the card shows its age.
        let fresh = self.snap.updated_at > 0 && now - self.snap.updated_at < 900;
        let kind = if !self.creds.valid() {
            NoticeKind::SignedOut
        } else if !usable || self.last_error == FetchError::Unauthorized {
            NoticeKind::Renew
        } else if self.last_error == FetchError::Forbidden {
            NoticeKind::NoAccess
        } else if self.last_error == FetchError::BadResponse {
            NoticeKind::BadResponse
        } else if self.last_error == FetchError::RateLimited && !fresh {
            NoticeKind::RateLimited
        } else if self.last_error == FetchError::Network && !fresh {
            NoticeKind::Offline
        } else {
            NoticeKind::None
        };
        self.snap.notice_kind = kind;
        self.snap.http_status = self.last_status;
        self.snap.retry_at = if kind == NoticeKind::RateLimited { self.retry_after } else { 0 };
        self.snap.notice = notice_title(kind, self.last_status);

        self.scanner.update(now);
        self.snap.cost = self.scanner.summarize(now, weekly_window_end(&self.snap.windows, now));

        if measure_storage_now && (self.storage_at == 0 || now - self.storage_at >= 60) {
            self.snap.storage = measure_storage();
            self.storage_at = now;
        }
    }
}

/// The one-line title of a notice ("" for none).
pub fn notice_title(kind: NoticeKind, http_status: i32) -> String {
    let title = match kind {
        NoticeKind::None => "",
        NoticeKind::SignedOut => "Claude Code isn't signed in",
        NoticeKind::Renew => "Claude Code's sign-in needs renewing",
        NoticeKind::NoAccess => "This sign-in can't show usage limits",
        NoticeKind::BadResponse => {
            let mut s = String::from("Claude sent an unexpected reply (HTTP ");
            push_int(&mut s, http_status as i64);
            s.push(')');
            return s;
        }
        NoticeKind::RateLimited => "Claude is limiting how often Usage? checks",
        NoticeKind::Offline => "You're offline",
    };
    String::from(title)
}

/// What to do about a notice, in one line for the command line ("" when there's nothing to do).
pub fn notice_hint(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::SignedOut => "Run claude and sign in with your Claude account.",
        NoticeKind::Renew => "Claude Code renews it each time it runs: run claude, type /usage, then check again.",
        NoticeKind::NoAccess => "Usage? needs a Claude plan sign-in, not an API key: run /login in Claude Code.",
        NoticeKind::BadResponse => "Try again in a minute.",
        NoticeKind::RateLimited => "Try again in a few minutes.",
        NoticeKind::Offline => "Check your internet connection.",
        NoticeKind::None => "",
    }
}

/// End of the weekly window used for "current window" cost (all-models weekly if present).
pub fn weekly_window_end(windows: &[LimitWindow], now: i64) -> i64 {
    let mut pick: Option<&LimitWindow> = None;
    for w in windows {
        if w.is_session || w.window_minutes < 10080 || w.resets_at <= 0 {
            continue;
        }
        if pick.is_none() || w.title == "Weekly" {
            pick = Some(w); // prefer the all-models window
        }
    }
    pick.map_or(0, |w| effective_window(w, now).resets_at)
}

fn append_usage(out: &mut String, u: &DayUsage) {
    out.push_str("{\"usd\":");
    push_f64(out, c"%.2f", u.cost);
    out.push_str(",\"tokens\":");
    push_uint(out, u.tokens);
    out.push('}');
}

fn append_models(o: &mut String, models: &[crate::costs::ModelUsage]) {
    let mut first = true;
    for m in models {
        if m.model.is_empty() {
            continue;
        }
        o.push_str(if first { "{\"model\": " } else { ", {\"model\": " });
        first = false;
        append_quoted(o, &m.model);
        o.push_str(", \"usd\": ");
        push_f64(o, c"%.2f", m.cost);
        o.push_str(", \"tokens\": ");
        push_uint(o, m.tokens);
        o.push('}');
    }
}

fn pad(mut s: String, width: usize) -> String {
    // Width in characters; strings here are ASCII except the middle dot and dash.
    let visible = s.chars().count();
    for _ in visible..width {
        s.push(' ');
    }
    s
}

fn quoted_or_null(o: &mut String, value: Option<&str>) {
    match value {
        Some(v) => append_quoted(o, v),
        None => o.push_str("null"),
    }
}

pub fn snapshot_json(s: &Snapshot, now: i64) -> String {
    let mut o = String::from("{\n  \"updated_at\": ");
    quoted_or_null(&mut o, (s.updated_at != 0).then(|| format_iso_time(s.updated_at)).as_deref());
    o.push_str(",\n  \"notice\": ");
    quoted_or_null(&mut o, (!s.notice.is_empty()).then_some(s.notice.as_str()));
    o.push_str(",\n  \"notice_hint\": ");
    quoted_or_null(&mut o, (!s.notice.is_empty()).then(|| notice_hint(s.notice_kind)));

    o.push_str(",\n  \"account\": {\"email\": ");
    append_quoted(&mut o, &s.account.email);
    o.push_str(", \"plan\": ");
    append_quoted(&mut o, &s.account.plan);
    o.push_str("},\n  \"limits\": [");
    for (i, raw) in s.windows.iter().enumerate() {
        let w = effective_window(raw, now);
        let pace = compute_pace(&w, now);
        o.push_str(if i > 0 { ",\n    {" } else { "\n    {" });
        o.push_str("\"name\": ");
        append_quoted(&mut o, &w.title);
        o.push_str(", \"used_percent\": ");
        push_f64(&mut o, c"%.1f", w.used_percent);
        o.push_str(", \"left_percent\": ");
        push_f64(&mut o, c"%.1f", (100.0 - w.used_percent).max(0.0));
        o.push_str(", \"window_minutes\": ");
        push_int(&mut o, w.window_minutes as i64);
        o.push_str(", \"resets_at\": ");
        quoted_or_null(&mut o, (w.resets_at != 0).then(|| format_iso_time(w.resets_at)).as_deref());
        o.push_str(", \"resets_in\": ");
        quoted_or_null(&mut o, (w.resets_at != 0).then(|| format_countdown(w.resets_at - now)).as_deref());
        o.push_str(", \"pace\": ");
        if pace.valid {
            o.push_str("{\"expected_percent\": ");
            push_f64(&mut o, c"%.1f", pace.expected);
            o.push_str(", \"delta_percent\": ");
            push_f64(&mut o, c"%.1f", pace.delta);
            o.push_str(", \"lasts_until_reset\": ");
            o.push_str(if pace.lasts_to_reset { "true" } else { "false" });
            o.push_str(", \"runs_out_in_seconds\": ");
            if pace.has_eta {
                push_int(&mut o, pace.eta_seconds as i64);
            } else {
                o.push_str("null");
            }
            o.push_str(", \"summary\": ");
            append_quoted(&mut o, &pace_text(&pace));
            o.push('}');
        } else {
            o.push_str("null");
        }
        o.push('}');
    }
    o.push_str(if s.windows.is_empty() { "]" } else { "\n  ]" });

    let c = &s.cost;
    o.push_str(",\n  \"cost\": ");
    if !c.valid {
        o.push_str("null");
    } else {
        o.push_str("{\n    \"note\": \"Estimated from local Claude Code logs at API list prices\",");
        o.push_str("\n    \"today\": ");
        append_usage(&mut o, &c.today);
        o.push_str(",\n    \"last_30_days\": ");
        append_usage(&mut o, &c.last30);
        if c.has_window {
            o.push_str(",\n    \"current_window\": {\"start\": ");
            append_quoted(&mut o, &format_iso_time(c.window_start));
            o.push_str(", \"end\": ");
            append_quoted(&mut o, &format_iso_time(c.window_end));
            o.push_str(", \"usage\": ");
            append_usage(&mut o, &c.window);
            o.push_str("},\n    \"previous_window\": ");
            append_usage(&mut o, &c.previous_window);
        }
        o.push_str(",\n    \"top_model\": ");
        append_quoted(&mut o, &c.top_model);
        o.push_str(",\n    \"top_models\": [");
        append_models(&mut o, &c.top_models);
        o.push(']');
        o.push_str(",\n    \"daily\": [");
        for (i, day_usage) in c.days.iter().enumerate() {
            // Noon of each day keeps the date right across DST changes.
            let day = local_midnight(c.first_day + i as i64 * 86400 + 43200, 0);
            o.push_str(if i > 0 { ",\n      {\"date\": " } else { "\n      {\"date\": " });
            append_quoted(&mut o, &format_iso_date(day));
            o.push_str(", \"usd\": ");
            push_f64(&mut o, c"%.2f", day_usage.cost);
            o.push_str(", \"tokens\": ");
            push_uint(&mut o, day_usage.tokens);
            o.push_str(", \"top_models\": [");
            append_models(&mut o, &c.day_models[i]);
            o.push_str("]}");
        }
        o.push_str("\n    ]\n  }");
    }

    o.push_str(",\n  \"storage\": ");
    if s.storage.valid {
        o.push_str("{\"total_bytes\": ");
        push_uint(&mut o, s.storage.total);
        o.push('}');
    } else {
        o.push_str("null");
    }
    o.push_str("\n}\n");
    o
}

pub fn snapshot_text(s: &Snapshot, now: i64) -> String {
    let mut o = String::from("Claude");
    if !s.account.email.is_empty() {
        o.push_str(" \u{B7} ");
        o.push_str(&s.account.email);
    }
    if !s.account.plan.is_empty() {
        o.push_str(" \u{B7} ");
        o.push_str(&s.account.plan);
    }
    if s.updated_at != 0 {
        o.push_str(" \u{B7} updated ");
        o.push_str(&format_ago(now - s.updated_at));
    } else {
        o.push_str(" \u{B7} limits unavailable");
    }
    o.push('\n');
    if !s.notice.is_empty() {
        o.push_str("! ");
        o.push_str(&s.notice);
        o.push_str("\n  ");
        o.push_str(notice_hint(s.notice_kind));
        o.push('\n');
    }
    for raw in &s.windows {
        let w = effective_window(raw, now);
        let mut used = format_percent(w.used_percent);
        used.push_str(" used");
        let mut line = pad(w.title.clone(), 15);
        line.push_str(&pad(used, 10));
        if w.resets_at != 0 {
            let mut resets = String::from("resets in ");
            resets.push_str(&format_countdown(w.resets_at - now));
            line.push_str(&pad(resets, 19));
        }
        line.push_str(&pace_text(&compute_pace(&w, now)));
        while line.ends_with(' ') {
            line.pop();
        }
        o.push_str(&line);
        o.push('\n');
    }
    let c = &s.cost;
    if c.valid {
        let mut row = |label: String, u: DayUsage| {
            o.push_str(&pad(label, 15));
            o.push_str(&pad(format_usd(u.cost), 12));
            o.push_str(&format_tokens(u.tokens as f64));
            o.push_str(" tokens\n");
        };
        row(String::from("Today"), c.today);
        if c.has_window {
            row(String::from("This week"), c.window);
            row(String::from("Last week"), c.previous_window);
        }
        row(String::from("Last 30 days"), c.last30);
        for m in &c.top_models {
            // the 30 days' top two models
            if !m.model.is_empty() {
                let mut label = String::from("  ");
                label.push_str(&model_display_name(&m.model));
                row(label, DayUsage { cost: m.cost, tokens: m.tokens });
            }
        }
    }
    if s.storage.valid {
        o.push_str(&pad(String::from("Storage"), 15));
        o.push_str(&format_bytes(s.storage.total));
        o.push('\n');
    }
    o
}
