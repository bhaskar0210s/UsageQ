//! Claude subscription limits: credentials, account info, and the OAuth usage endpoint.

use alloc::string::String;
use alloc::vec::Vec;

use crate::format::format_countdown;
use crate::json;
use crate::os::{fabs, lround};
use crate::proc::run_process;
use crate::util::*;

#[derive(Clone, Default)]
pub struct Credentials {
    pub access_token: String,
    pub expires_at: i64, // unix seconds, 0 = unknown
    pub subscription_type: String,
    pub rate_limit_tier: String,
}

impl Credentials {
    pub fn valid(&self) -> bool {
        !self.access_token.is_empty()
    }

    pub fn expired(&self, now: i64) -> bool {
        self.expires_at > 0 && now >= self.expires_at - 30
    }
}

#[derive(Clone, Default)]
pub struct Account {
    pub email: String,
    pub plan: String, // "Team Premium", "Max 20x", ...
}

#[derive(Clone, Default)]
pub struct LimitWindow {
    pub title: String, // "Session", "Weekly", "Fable weekly"
    pub used_percent: f64,
    pub resets_at: i64, // unix seconds, 0 = unknown
    pub window_minutes: i32,
    pub is_session: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum FetchError {
    #[default]
    None,
    Network,
    Unauthorized,
    Forbidden,
    RateLimited,
    BadResponse,
}

#[derive(Default)]
pub struct UsageResult {
    pub error: FetchError,
    pub http_status: i32,
    pub retry_after: i32, // seconds, from a 429's Retry-After header
    pub windows: Vec<LimitWindow>,
}

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// Parses Claude Code's credential JSON and wipes the source buffer.
fn credentials_from_json(text: &mut Vec<u8>, out: &mut Credentials) -> bool {
    let parsed = json::parse(text);
    secure_zero(text);
    if let Some(mut root) = parsed {
        let oauth = &root["claudeAiOauth"];
        let token = oauth["accessToken"].str();
        if !token.is_empty() {
            out.access_token = String::from(token);
            let expires = oauth["expiresAt"].num(0.0);
            out.expires_at = if expires > 1e11 { (expires / 1000.0) as i64 } else { expires as i64 }; // stored in ms
            out.subscription_type = String::from(oauth["subscriptionType"].str());
            out.rate_limit_tier = String::from(oauth["rateLimitTier"].str());
        }
        json::wipe(&mut root);
    }
    out.valid()
}

fn plan_label(subscription: &str, tier: &str, seat: &str, organization_type: &str) -> String {
    let (mut sub, t, s, org) = (lower(subscription), lower(tier), lower(seat), lower(organization_type));
    if sub.is_empty() {
        if org.contains("team") {
            sub = String::from("team");
        } else if org.contains("enterprise") {
            sub = String::from("enterprise");
        } else if t.contains("max") {
            sub = String::from("max");
        } else if t.contains("pro") {
            sub = String::from("pro");
        }
    }
    let label = match sub.as_str() {
        "team" => match s.as_str() {
            "team_tier_1" => "Team Premium",
            "team_standard" => "Team Standard",
            _ => "Team",
        },
        "max" if t.contains("20x") => "Max 20x",
        "max" if t.contains("5x") => "Max 5x",
        "max" => "Max",
        "pro" => "Pro",
        "enterprise" => "Enterprise",
        _ => {
            if let Some(first) = unsafe { sub.as_bytes_mut() }.first_mut() {
                first.make_ascii_uppercase();
            }
            return sub;
        }
    };
    String::from(label)
}

fn token_is_safe(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 4096
        && token.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.~+/=".contains(&c))
}

/// Claude Code's login: Keychain item "Claude Code-credentials" (read through /usr/bin/security,
/// which the item already trusts, so no prompt), then ~/.claude/.credentials.json.
pub fn read_credentials(out: &mut Credentials) -> bool {
    *out = Credentials::default();
    let mut r = run_process(
        c"/usr/bin/security",
        &[c"security", c"find-generic-password", c"-s", c"Claude Code-credentials", c"-w"],
        &[],
        10000,
        1 << 20,
    );
    if r.status == 0 && credentials_from_json(&mut r.out, out) {
        return true;
    }
    secure_zero(&mut r.out);

    let mut path = home_dir();
    path.push_str("/.claude/.credentials.json");
    if let Some(mut text) = read_file(&path, 1 << 20) {
        if credentials_from_json(&mut text, out) {
            return true;
        }
        secure_zero(&mut text);
    }
    false
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > haystack.len() {
        return None;
    }
    haystack[from..].windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}

/// Email from ~/.claude.json, plan from credentials + seat tier.
pub fn read_account(creds: &Credentials) -> Account {
    let mut account = Account::default();
    let mut seat = String::new();
    let mut organization_type = String::new();
    let mut path = home_dir();
    path.push_str("/.claude.json");
    // ~/.claude.json can grow large; only the "oauthAccount" object is parsed.
    if let Some(text) = read_file(&path, 256 << 20) {
        let colon = find(&text, b"\"oauthAccount\"", 0).and_then(|key| find(&text, b":", key));
        if let Some(oauth) = colon.and_then(|colon| json::parse_prefix(&text[colon + 1..])) {
            account.email = String::from(oauth["emailAddress"].str());
            seat = String::from(oauth["seatTier"].str());
            organization_type = String::from(oauth["organizationType"].str());
        }
    }
    account.plan = plan_label(&creds.subscription_type, &creds.rate_limit_tier, &seat, &organization_type);
    account
}

pub fn fetch_usage(access_token: &str) -> UsageResult {
    let mut res = UsageResult::default();
    if !token_is_safe(access_token) {
        res.error = FetchError::Unauthorized;
        return res;
    }
    // The request is made by /usr/bin/curl so TLS and networking never load into this process.
    // The token travels over stdin (config file), never on the command line.
    let mut config = String::with_capacity(640);
    config.push_str("url = \"https://api.anthropic.com/api/oauth/usage\"\n");
    config.push_str("header = \"Authorization: Bearer ");
    config.push_str(access_token);
    config.push_str("\"\n");
    config.push_str("header = \"anthropic-beta: oauth-2025-04-20\"\n");
    config.push_str("header = \"Accept: application/json\"\n");
    config.push_str("user-agent = \"UsageQ/");
    config.push_str(crate::VERSION);
    config.push_str("\"\n");
    config.push_str("proto = \"=https\"\nsilent\nshow-error\nconnect-timeout = 10\nmax-time = 20\n");
    config.push_str("write-out = \"\\n%{http_code} %header{retry-after}\"\n");
    let r = run_process(c"/usr/bin/curl", &[c"curl", c"-q", c"-K", c"-"], config.as_bytes(), 30000, 4 << 20);
    secure_zero_string(&mut config);

    let nl = r.out.iter().rposition(|&c| c == b'\n');
    let Some(nl) = nl.filter(|_| r.status == 0) else {
        res.error = FetchError::Network;
        return res;
    };
    let (status, used) = c_strtol(&r.out[nl + 1..]);
    res.http_status = status as i32;
    // An HTTP-date value parses as 0.
    res.retry_after = (c_strtol(&r.out[nl + 1 + used..]).0 as i32).max(0);
    res.error = match res.http_status {
        200 => match parse_usage(&r.out[..nl]) {
            Some(windows) => {
                res.windows = windows;
                FetchError::None
            }
            None => FetchError::BadResponse,
        },
        401 => FetchError::Unauthorized,
        403 => FetchError::Forbidden,
        429 => FetchError::RateLimited,
        s if s == 0 || s >= 500 => FetchError::Network,
        _ => FetchError::BadResponse,
    };
    res
}

pub fn parse_usage(body: &[u8]) -> Option<Vec<LimitWindow>> {
    let root = json::parse(body)?;
    if !root.is_object() {
        return None;
    }
    let mut out: Vec<LimitWindow> = Vec::new();

    let mut add = |title: String, used: f64, resets_at: &str, minutes: i32, session: bool| {
        if out.iter().any(|w| w.title == title) {
            return;
        }
        // Resets fall on whole minutes but arrive as 11:59:59.8 or 12:00:00.1; round away the jitter.
        let t = parse_iso8601(resets_at.as_bytes());
        out.push(LimitWindow {
            title,
            used_percent: clamp(used, 0.0, 1000.0),
            resets_at: if t > 0 { (t + 30) / 60 * 60 } else { 0 },
            window_minutes: minutes,
            is_session: session,
        });
    };
    let window = |add: &mut dyn FnMut(String, f64, &str, i32, bool), key: &str, title: &str, minutes: i32, session: bool| {
        let v = &root[key];
        if v["utilization"].is_number() {
            add(String::from(title), v["utilization"].num(0.0), v["resets_at"].str(), minutes, session);
        }
    };

    window(&mut add, "five_hour", "Session", 300, true);
    window(&mut add, "seven_day", "Weekly", 10080, false);
    for limit in root["limits"].items() {
        if !limit["percent"].is_number() {
            continue;
        }
        let kind = limit["kind"].str();
        if kind == "session" {
            add(String::from("Session"), limit["percent"].num(0.0), limit["resets_at"].str(), 300, true);
        } else if kind == "weekly" || kind == "weekly_scoped" {
            let name = limit["scope"]["model"]["display_name"].str();
            let all_models = name.is_empty() || lower(name) == "all models";
            let mut title = String::from(if all_models { "Weekly" } else { name });
            if !all_models {
                title.push_str(" weekly");
            }
            add(title, limit["percent"].num(0.0), limit["resets_at"].str(), 10080, false);
        }
    }
    window(&mut add, "seven_day_opus", "Opus weekly", 10080, false);
    window(&mut add, "seven_day_sonnet", "Sonnet weekly", 10080, false);

    // Sessions first, otherwise in order (a stable partition).
    let (mut sessions, others): (Vec<_>, Vec<_>) = out.into_iter().partition(|w| w.is_session);
    sessions.extend(others);
    Some(sessions)
}

/// A window whose reset time has passed is shown as fresh (0%) until the next fetch.
pub fn effective_window(w: &LimitWindow, now: i64) -> LimitWindow {
    let mut r = w.clone();
    if r.resets_at > 0 && now >= r.resets_at {
        r.used_percent = 0.0;
        let period = r.window_minutes as i64 * 60;
        if !r.is_session && period > 0 {
            while r.resets_at <= now {
                r.resets_at += period;
            }
        } else {
            r.resets_at = 0; // a new session starts with the next message
        }
    }
    r
}

#[derive(Clone, Copy, Default)]
pub struct Pace {
    pub valid: bool,
    pub expected: f64, // % that would be used at an even pace
    pub delta: f64,    // actual - expected
    pub lasts_to_reset: bool,
    pub has_eta: bool,
    pub eta_seconds: f64,
}

/// Linear burn since the window started.
pub fn compute_pace(w: &LimitWindow, now: i64) -> Pace {
    let mut pace = Pace::default();
    if w.resets_at <= 0 || w.window_minutes <= 0 {
        return pace;
    }
    let duration = w.window_minutes as f64 * 60.0;
    let until_reset = (w.resets_at - now) as f64;
    if until_reset <= 0.0 || until_reset > duration {
        return pace;
    }
    let elapsed = clamp(duration - until_reset, 0.0, duration);
    let expected = clamp(elapsed / duration * 100.0, 0.0, 100.0);
    let actual = clamp(w.used_percent, 0.0, 100.0);
    if elapsed <= 0.0 && actual > 0.0 {
        return pace;
    }
    if w.is_session && (actual >= 100.0 || expected < 3.0) {
        return pace;
    }

    pace.valid = true;
    pace.expected = expected;
    pace.delta = actual - expected;
    if actual >= 100.0 {
        pace.has_eta = true;
        pace.eta_seconds = 0.0;
    } else if elapsed > 0.0 && actual > 0.0 {
        let to_empty = (100.0 - actual) * elapsed / actual;
        if to_empty >= until_reset {
            pace.lasts_to_reset = true;
        } else {
            pace.has_eta = true;
            pace.eta_seconds = to_empty;
        }
    } else if elapsed > 0.0 {
        pace.lasts_to_reset = true;
    }
    pace
}

/// "12% in reserve · lasts until reset", "10% over pace · 100% in 2d 17h"; empty when there is
/// nothing to say.
pub fn pace_text(pace: &Pace) -> String {
    if !pace.valid {
        return String::new();
    }
    let delta = unsafe { lround(fabs(pace.delta)) };
    let mut text = if delta == 0 {
        String::from("on pace")
    } else {
        let mut s = int(delta);
        s.push_str(if pace.delta < 0.0 { "% in reserve" } else { "% over pace" });
        s
    };
    if pace.lasts_to_reset {
        text.push_str(" \u{B7} lasts until reset");
    } else if pace.has_eta {
        let eta = format_countdown(pace.eta_seconds as i64);
        if eta == "now" {
            text.push_str(" \u{B7} at 100% now");
        } else {
            text.push_str(" \u{B7} 100% in ");
            text.push_str(&eta);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_body() {
        let body = br#"{"five_hour": {"utilization": 38.0, "resets_at": "2026-12-13T09:59:59.8+00:00"},
            "seven_day": {"utilization": 12, "resets_at": "2026-12-18T00:00:00.4Z"},
            "limits": [{"kind": "weekly_scoped", "percent": 52, "resets_at": "2026-12-17T10:00:00Z",
                        "scope": {"model": {"display_name": "Fable"}}},
                       {"kind": "session", "percent": 99}],
            "seven_day_opus": null}"#;
        let w = parse_usage(body).unwrap();
        assert_eq!(w.len(), 3);
        assert_eq!(w[0].title, "Session");
        assert_eq!(w[0].resets_at, parse_iso8601(b"2026-12-13T10:00:00Z"));
        assert_eq!(w[1].title, "Weekly");
        assert_eq!(w[2].title, "Fable weekly");
        assert_eq!(w[2].used_percent, 52.0);
        assert!(parse_usage(b"[1]").is_none());
        assert_eq!(plan_label("", "default_claude_max_20x", "", ""), "Max 20x");
        assert_eq!(plan_label("team", "", "team_tier_1", ""), "Team Premium");
        assert_eq!(plan_label("business", "", "", ""), "Business");
    }
}
