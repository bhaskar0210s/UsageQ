//! Notifications at chosen percentages ("Notify at" in Settings).

use alloc::string::String;
use alloc::vec::Vec;

use crate::os::floor;
use crate::usage::{LimitWindow, effective_window};
use crate::util::{c_strtol, push_int};

// resets_at can move by a minute between responses; a new period moves it by hours.
const SAME_PERIOD: i64 = 15 * 60;

/// "50,75" -> [50, 75]: whole percentages from 1 to 100, sorted, without repeats. Anything else
/// between the commas is skipped.
pub fn parse_thresholds(text: &str) -> Vec<i32> {
    let mut out = Vec::new();
    for part in text.split(',') {
        let part = part.trim_matches(' ');
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let value = part.bytes().fold(0, |v, c| v * 10 + (c - b'0') as i32);
        if (1..=100).contains(&value) {
            out.push(value);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// [50, 75] -> "50,75"
pub fn format_thresholds(thresholds: &[i32]) -> String {
    let mut out = String::new();
    for &t in thresholds {
        if !out.is_empty() {
            out.push(',');
        }
        push_int(&mut out, t as i64);
    }
    out
}

pub struct Alert {
    pub window: LimitWindow, // the limit as it is now
    pub percent: i32,        // the threshold it reached
}

struct Mark {
    title: String,
    resets_at: i64,
    percent: i32,
}

/// Remembers, for each limit and reset period, the highest threshold already announced, so each
/// threshold notifies once per period. Reaching several at once gives one alert, for the highest.
#[derive(Default)]
pub struct AlertTracker {
    marks: Vec<Mark>,
}

impl AlertTracker {
    /// `thresholds` sorted ascending, as parse_thresholds returns them.
    pub fn check(&mut self, windows: &[LimitWindow], thresholds: &[i32], now: i64) -> Vec<Alert> {
        let mut alerts = Vec::new();
        for raw in windows {
            let w = effective_window(raw, now);
            if w.resets_at <= 0 {
                continue; // not started yet
            }
            let index = match self.marks.iter().position(|m| m.title == w.title) {
                Some(index) => index,
                None => {
                    self.marks.push(Mark { title: w.title.clone(), resets_at: w.resets_at, percent: 0 });
                    self.marks.len() - 1
                }
            };
            let mark = &mut self.marks[index];
            if (mark.resets_at - w.resets_at).abs() > SAME_PERIOD {
                mark.percent = 0; // a new period
            }
            mark.resets_at = w.resets_at;
            // Compare what the card shows ("75%" for 74.6), so the alert never disagrees with it.
            let shown = unsafe { floor(w.used_percent + 0.5) };
            let mut reached = 0;
            for &t in thresholds {
                if shown >= t as f64 {
                    reached = t;
                }
            }
            if reached > mark.percent {
                mark.percent = reached;
                alerts.push(Alert { window: w, percent: reached });
            }
        }
        alerts
    }

    /// One line per limit, kept between launches so a restart doesn't announce a threshold again.
    pub fn save(&self) -> String {
        let mut out = String::new();
        for m in &self.marks {
            if m.percent <= 0 {
                continue;
            }
            out.push_str(&m.title);
            out.push('\t');
            push_int(&mut out, m.resets_at);
            out.push('\t');
            push_int(&mut out, m.percent as i64);
            out.push('\n');
        }
        out
    }

    pub fn load(&mut self, text: &str) {
        self.marks.clear();
        let mut text = text;
        while !text.is_empty() {
            let (line, rest) = text.split_once('\n').unwrap_or((text, ""));
            text = rest;
            let Some(a) = line.find('\t') else { continue };
            let Some(b) = line[a + 1..].find('\t').map(|b| a + 1 + b) else { continue };
            if a == 0 {
                continue;
            }
            let resets_at = c_strtol(line[a + 1..b].as_bytes()).0;
            let percent = c_strtol(line[b + 1..].as_bytes()).0 as i32;
            if resets_at > 0 && percent > 0 && percent <= 100 {
                self.marks.push(Mark { title: String::from(&line[..a]), resets_at, percent });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const NOW: i64 = 1_800_000_000;
    const HOUR: i64 = 3600;

    fn session(used: f64, resets_at: i64) -> LimitWindow {
        LimitWindow { title: String::from("Session"), used_percent: used, resets_at, window_minutes: 300, is_session: true }
    }

    fn s(used: f64) -> LimitWindow {
        session(used, NOW + 2 * HOUR)
    }

    fn weekly(used: f64, resets_at: i64) -> LimitWindow {
        LimitWindow {
            title: String::from("Fable weekly"),
            used_percent: used,
            resets_at,
            window_minutes: 10080,
            is_session: false,
        }
    }

    fn w(used: f64) -> LimitWindow {
        weekly(used, NOW + 4 * 24 * HOUR)
    }

    // The percentages announced for `windows`, in order.
    fn fire(t: &mut AlertTracker, windows: &[LimitWindow], at: &[i32]) -> Vec<i32> {
        t.check(windows, at, NOW).iter().map(|a| a.percent).collect()
    }

    #[test]
    fn parse() {
        assert_eq!(parse_thresholds("50,75"), vec![50, 75]);
        assert_eq!(parse_thresholds("75,50,50"), vec![50, 75]);
        assert_eq!(parse_thresholds("0,101,abc,,5"), vec![5]);
        assert!(parse_thresholds("").is_empty());
        assert!(parse_thresholds(",,,").is_empty());
        assert_eq!(parse_thresholds("100"), vec![100]);
        assert_eq!(parse_thresholds(" 50 , 75 "), vec![50, 75]);
        assert_eq!(parse_thresholds("1000,-5,5.5,90"), vec![90]);
        assert_eq!(format_thresholds(&[50, 75]), "50,75");
        assert!(format_thresholds(&[]).is_empty());
        assert_eq!(format_thresholds(&parse_thresholds("90,50,75,50")), "50,75,90");
    }

    #[test]
    fn crossing() {
        let at = [50, 75];
        let mut t = AlertTracker::default();
        assert!(fire(&mut t, &[s(40.0)], &at).is_empty());
        assert_eq!(fire(&mut t, &[s(52.0)], &at), vec![50]);
        assert!(fire(&mut t, &[s(60.0)], &at).is_empty()); // 50 is done for this period
        assert_eq!(fire(&mut t, &[s(80.0)], &at), vec![75]);
        assert!(fire(&mut t, &[s(95.0)], &at).is_empty());
        assert_eq!(fire(&mut t, &[s(100.0)], &[50, 75, 100]), vec![100]); // a value added later

        let mut jump = AlertTracker::default();
        assert!(fire(&mut jump, &[s(40.0)], &at).is_empty());
        assert_eq!(fire(&mut jump, &[s(80.0)], &at), vec![75]); // both passed: one alert, the highest

        let mut start = AlertTracker::default(); // already past both when the app starts
        assert_eq!(fire(&mut start, &[s(90.0)], &at), vec![75]);
        assert!(fire(&mut start, &[s(90.0)], &at).is_empty());

        let mut rounding = AlertTracker::default(); // 74.6% shows as 75% on the card
        assert_eq!(fire(&mut rounding, &[s(74.6)], &at), vec![75]);
        let mut below = AlertTracker::default();
        assert_eq!(fire(&mut below, &[s(74.4)], &at), vec![50]);

        let mut none = AlertTracker::default();
        assert!(fire(&mut none, &[s(90.0)], &[]).is_empty());
    }

    #[test]
    fn periods() {
        let at = [50, 75];
        let mut t = AlertTracker::default();
        assert_eq!(fire(&mut t, &[s(55.0)], &at), vec![50]);
        assert!(fire(&mut t, &[session(56.0, NOW + 2 * HOUR + 60)], &at).is_empty()); // moved a minute: same period
        assert_eq!(fire(&mut t, &[session(55.0, NOW + 7 * HOUR)], &at), vec![50]); // next session

        // Past its reset the window counts as fresh (0%), so nothing fires until new numbers arrive.
        let mut stale = AlertTracker::default();
        assert!(fire(&mut stale, &[session(90.0, NOW - 60)], &at).is_empty());
        assert!(fire(&mut stale, &[weekly(90.0, NOW - 60)], &at).is_empty());
    }

    #[test]
    fn limits_are_separate() {
        let at = [50, 75];
        let mut t = AlertTracker::default();
        let first = t.check(&[s(60.0), w(80.0)], &at, NOW);
        assert_eq!(first.len(), 2);
        assert!(first[0].window.title == "Session" && first[0].percent == 50);
        assert!(first[1].window.title == "Fable weekly" && first[1].percent == 75);
        assert_eq!(fire(&mut t, &[s(76.0), w(85.0)], &at), vec![75]);
    }

    #[test]
    fn save_load() {
        let at = [50, 75];
        let mut t = AlertTracker::default();
        assert_eq!(fire(&mut t, &[s(60.0), w(80.0)], &at).len(), 2);
        let saved = t.save();
        assert_eq!(saved, "Session\t1800007200\t50\nFable weekly\t1800345600\t75\n");

        let mut restarted = AlertTracker::default();
        restarted.load(&saved);
        assert!(fire(&mut restarted, &[s(60.0), w(80.0)], &at).is_empty()); // no repeats after a relaunch
        assert_eq!(fire(&mut restarted, &[s(76.0), w(80.0)], &at), vec![75]);

        let mut garbage = AlertTracker::default();
        garbage.load("no tabs here\n\t1\t2\nSession\tx\t50\nSession\t5\t500\n");
        assert!(garbage.save().is_empty());
        assert_eq!(fire(&mut garbage, &[s(60.0)], &at), vec![50]);
    }

    #[test]
    fn effective() {
        let s = effective_window(&session(80.0, NOW - 1), NOW);
        assert!(s.used_percent == 0.0 && s.resets_at == 0);
        let w = effective_window(&weekly(80.0, NOW - 1), NOW);
        assert!(w.used_percent == 0.0 && w.resets_at == NOW - 1 + 7 * 24 * HOUR);
        let live = effective_window(&session(80.0, NOW + 2 * HOUR), NOW);
        assert_eq!(live.used_percent, 80.0);
    }
}
