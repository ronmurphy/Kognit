//! What an ACP agent reports about its token use, and how Kognit words it.
//!
//! Claude Code's adapter sends `usage_update` notifications: how many
//! tokens the conversation fills in the model's context window and how big
//! that window is, the session's cost so far at the end of each model
//! cycle, and, for a claude.ai subscription, the plan's usage limits
//! (`_meta["_claude/rateLimit"]`) when they change. The status bar shows
//! them as small bars (`usage_card.rs`), the hover and the Usage pane as
//! a card of full ones.
//!
//! What is drawn is a list of [`Meter`]s (a name, a percentage, a line
//! under the bar), built by [`meters`] from whatever the agent sent. The
//! context window is ACP's own `used`/`size`, so any agent that sends
//! `usage_update` gets that meter. Plan limits are not part of ACP: each
//! agent puts its own in `_meta` under a key of its own, read by one
//! function per agent in [`LIMIT_READERS`].

use chrono::{Local, NaiveDateTime, TimeZone};
use serde_json::Value;

/// The plan-limit readers, one per agent: the `_meta` key it uses and a
/// function that turns what is under it into a [`PlanLimit`]. Another
/// agent's limits need one line here (and its reader, if its fields
/// differ from Claude Code's).
const LIMIT_READERS: &[(&str, LimitReader)] = &[("_claude/rateLimit", PlanLimit::from_json)];

/// A function that reads one agent's plan limit from its `_meta` entry.
/// (`fn(..)` is a plain function pointer: no captured state.)
type LimitReader = fn(&Value) -> Option<PlanLimit>;

/// One `usage_update`, as Kognit keeps it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    /// Tokens the conversation fills in the context window now.
    pub used: u64,
    /// The context window's size, in tokens.
    pub size: u64,
    /// What the session has cost so far, in US dollars, at API prices
    /// (a subscription is not charged this). Sent at the end of each model
    /// cycle only, which is how that end is told from the reports sent
    /// while the reply streams.
    pub cost: Option<f64>,
    /// The plan limits that changed, when the agent passed any on.
    pub limits: Vec<PlanLimit>,
}

/// One of a claude.ai plan's usage limits, from Claude Code's
/// `rate_limit_info`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanLimit {
    /// Which limit: `five_hour`, `seven_day`, `seven_day_opus`, ...
    pub kind: String,
    /// `allowed`, `allowed_warning` (getting close) or `rejected` (used up).
    pub status: String,
    /// How much of it is used, 0 to 100, when known.
    pub used_percent: Option<f64>,
    /// When it resets, in Unix seconds, when known.
    pub resets_at: Option<u64>,
}

impl PlanLimit {
    /// Read Claude Code's `rate_limit_info`. `None` when it has no status.
    pub fn from_json(info: &Value) -> Option<Self> {
        let status = info.get("status")?.as_str()?.to_owned();
        let kind = info
            .get("rateLimitType")
            .and_then(Value::as_str)
            .unwrap_or("plan")
            .to_owned();
        // A fraction (0.43) as the API's headers give it; a value over 1
        // must already be a percentage.
        let used_percent = info.get("utilization").and_then(Value::as_f64).map(|u| {
            if u <= 1.0 {
                u * 100.0
            } else {
                u
            }
        });
        // Seconds, though a value this large can only be milliseconds.
        let resets_at = info.get("resetsAt").and_then(Value::as_f64).map(|t| {
            let secs = if t > 1e12 { t / 1000.0 } else { t };
            secs as u64
        });
        Some(Self {
            kind,
            status,
            used_percent,
            resets_at,
        })
    }

    /// The meter's heading: "Session (5 h)", "Weekly (7 day)". A kind
    /// Kognit does not know (another agent's) is shown as it is written,
    /// `requests_per_day` as "Requests per day".
    pub fn title(&self) -> String {
        let known = match self.kind.as_str() {
            "five_hour" => "Session (5 h)",
            "seven_day" => "Weekly (7 day)",
            "seven_day_opus" => "Weekly Opus",
            "seven_day_sonnet" => "Weekly Sonnet",
            "overage" | "seven_day_overage_included" => "Extra usage",
            "plan" => "Plan limit",
            _ => "",
        };
        if !known.is_empty() {
            return known.to_owned();
        }
        let words = self.kind.replace(['_', '-'], " ");
        // Upper-case the first letter only. `chars()` walks letters, not
        // bytes, so a name that starts with "é" is safe.
        let mut chars = words.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => "Plan limit".to_owned(),
        }
    }

    /// The status bar's room for a name: "5h", "7d".
    fn short(&self) -> String {
        match self.kind.as_str() {
            "five_hour" => "5h".to_owned(),
            "seven_day" => "7d".to_owned(),
            "seven_day_opus" => "7d Opus".to_owned(),
            "seven_day_sonnet" => "7d Sonnet".to_owned(),
            "overage" | "seven_day_overage_included" => "extra".to_owned(),
            _ => self.title().chars().take(10).collect(),
        }
    }

    /// How close it is to used up.
    pub fn level(&self) -> Level {
        match (self.status.as_str(), self.used_percent) {
            ("rejected", _) => Level::Out,
            ("allowed_warning", _) => Level::Close,
            (_, Some(p)) if p >= 100.0 => Level::Out,
            (_, Some(p)) if p >= 80.0 => Level::Close,
            _ => Level::Fine,
        }
    }
}

impl Usage {
    /// Read a `usage_update`'s fields. `meta` is its `_meta`, where Claude
    /// Code puts the plan limit.
    pub fn new(used: u64, size: u64, cost: Option<f64>, meta: Option<&Value>) -> Self {
        // Each reader whose key is in the meta adds the limit it finds.
        let limits = LIMIT_READERS
            .iter()
            .filter_map(|(key, read)| read(meta?.get(*key)?))
            .collect();
        Self {
            used,
            size,
            cost,
            limits,
        }
    }

    /// How full the context window is, 0 to 100. `None` when the agent
    /// did not say how big the window is.
    pub fn context_percent(&self) -> Option<u64> {
        // `checked_div` is `None` for a size of 0, instead of a panic.
        (self.used * 100).checked_div(self.size)
    }
}

/// How close a meter is to full, which sets its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Fine,
    /// 80% or more, or the agent says it is close.
    Close,
    /// Used up: the agent will refuse until it resets.
    Out,
}

/// One bar to draw: the context window, or one plan limit.
#[derive(Debug, Clone, PartialEq)]
pub struct Meter {
    /// "Context window", "Session (5 h)".
    pub title: String,
    /// The status bar's name for it: "ctx", "5h".
    pub short: String,
    /// How full, 0 to 100, when known. The bar is empty when not.
    pub percent: Option<f64>,
    /// What is written at the bar's right: "38%", or "used up" when the
    /// agent said so without a number.
    pub value: String,
    /// The small line under the bar: "124,000 of 200,000 tokens",
    /// "Resets Fri, Nov 13 at 18:00".
    pub note: String,
    pub level: Level,
    /// Drawn in the status bar too, not only in the card.
    pub in_status_bar: bool,
}

/// The meters for one agent's latest report and the limits seen: the
/// context window first, then each plan limit.
pub fn meters(usage: Option<&Usage>, limits: &[PlanLimit]) -> Vec<Meter> {
    let mut out = Vec::new();
    // `if let ... && let ...` would read better, but needs Rust 2024; two
    // nested `if let`s say the same: a report, and a window size in it.
    if let Some(u) = usage {
        if let Some(pct) = u.context_percent() {
            out.push(Meter {
                title: "Context window".to_owned(),
                short: "ctx".to_owned(),
                percent: Some(pct as f64),
                value: format!("{pct}%"),
                note: format!("{} of {} tokens", thousands(u.used), thousands(u.size)),
                // A full context is compacted, not refused: never "used up".
                level: if pct >= 80 { Level::Close } else { Level::Fine },
                in_status_bar: true,
            });
        }
    }
    for limit in limits {
        let level = limit.level();
        // Used up with no number given: draw it full.
        let percent = match (limit.used_percent, level) {
            (None, Level::Out) => Some(100.0),
            (p, _) => p,
        };
        let value = match (limit.used_percent, level) {
            (Some(p), _) => format!("{p:.0}%"),
            (None, Level::Out) => "used up".to_owned(),
            (None, Level::Close) => "nearly used up".to_owned(),
            (None, Level::Fine) => "fine".to_owned(),
        };
        let note = match limit.resets_at {
            Some(at) => reset_note(at),
            None => String::new(),
        };
        // The two limits everyone has stay in the status bar when their
        // number is known; the rest join them only when close.
        let common = matches!(limit.kind.as_str(), "five_hour" | "seven_day");
        out.push(Meter {
            title: limit.title(),
            short: limit.short(),
            percent,
            value,
            note,
            level,
            in_status_bar: level != Level::Fine || (common && limit.used_percent.is_some()),
        });
    }
    out
}

/// "Resets at 20:00" for later today, else "Resets Fri, Nov 13 at 18:00".
fn reset_note(at: u64) -> String {
    match Local.timestamp_opt(at as i64, 0).single() {
        Some(t) => reset_words(t.naive_local(), Local::now().naive_local()),
        None => String::new(),
    }
}

/// [`reset_note`] with the clock passed in, so a test can fix it.
fn reset_words(at: NaiveDateTime, now: NaiveDateTime) -> String {
    if at <= now {
        return "Resets now".to_owned();
    }
    let time = at.format("%H:%M");
    let days = at.date().signed_duration_since(now.date()).num_days();
    match days {
        0 => format!("Resets at {time}"),
        1 => format!("Resets tomorrow at {time}"),
        // `%a` is the short weekday, `%-d` the day without a leading zero.
        _ => format!("Resets {} at {time}", at.format("%a, %b %-d")),
    }
}

/// Keep the newest report of each limit in `limits`.
pub fn note_limit(limits: &mut Vec<PlanLimit>, limit: PlanLimit) {
    match limits.iter_mut().find(|l| l.kind == limit.kind) {
        Some(old) => *old = limit,
        None => limits.push(limit),
    }
}

/// 124000 as "124,000".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        // A comma before each group of three counted from the right.
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_codes_rate_limit_is_read_from_the_meta() {
        let meta = json!({ "_claude/rateLimit": {
            "status": "allowed_warning", "rateLimitType": "five_hour",
            "utilization": 0.91, "resetsAt": 1_794_250_000
        }});
        let u = Usage::new(124_000, 200_000, None, Some(&meta));
        let limit = u.limits[0].clone();
        assert_eq!(limit.title(), "Session (5 h)");
        assert_eq!(limit.used_percent.map(|p| p.round()), Some(91.0));
        assert_eq!(limit.resets_at, Some(1_794_250_000));
        assert_eq!(limit.level(), Level::Close);
        assert_eq!(u.context_percent(), Some(62));
        // Milliseconds and a used-up limit.
        let gone = PlanLimit::from_json(&json!({
            "status": "rejected", "rateLimitType": "seven_day", "resetsAt": 1_794_250_000_000u64
        }))
        .unwrap();
        assert_eq!(gone.resets_at, Some(1_794_250_000));
        assert_eq!(gone.level(), Level::Out);
        // No status, no limit; no meta at all, no limit.
        assert_eq!(PlanLimit::from_json(&json!({ "utilization": 0.5 })), None);
        assert!(Usage::new(1, 2, None, None).limits.is_empty());
        // A comfortable limit.
        let fine = PlanLimit::from_json(&json!({ "status": "allowed", "utilization": 0.2 }));
        assert_eq!(fine.unwrap().level(), Level::Fine);
    }

    #[test]
    fn the_newest_report_of_a_limit_is_kept() {
        let mut limits = Vec::new();
        for u in [0.4, 0.5] {
            let v = json!({"status": "allowed", "rateLimitType": "five_hour", "utilization": u});
            note_limit(&mut limits, PlanLimit::from_json(&v).unwrap());
        }
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].used_percent.map(f64::round), Some(50.0));
        assert_eq!(Usage::new(5, 0, None, None).context_percent(), None);
        assert_eq!(thousands(1_000_000), "1,000,000");
        assert_eq!(thousands(999), "999");
    }

    #[test]
    fn meters_come_from_the_report_and_the_limits() {
        let u = Usage::new(76_000, 200_000, None, None);
        let read = |v: Value| PlanLimit::from_json(&v).unwrap();
        let limits = [
            read(json!({"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.38})),
            read(json!({"status": "allowed", "rateLimitType": "seven_day_opus"})),
            read(json!({"status": "rejected", "rateLimitType": "requests_per_day"})),
        ];
        let m = meters(Some(&u), &limits);
        assert_eq!(m.len(), 4);
        assert_eq!(m[0].title, "Context window");
        assert_eq!(m[0].value, "38%");
        assert_eq!(m[0].note, "76,000 of 200,000 tokens");
        assert_eq!(
            (m[1].title.as_str(), m[1].short.as_str()),
            ("Session (5 h)", "5h")
        );
        assert!(m[1].in_status_bar);
        // A comfortable limit with no number: in the card only.
        assert_eq!(m[2].value, "fine");
        assert!(!m[2].in_status_bar);
        // Another agent's limit, used up without a number: drawn full.
        assert_eq!(m[3].title, "Requests per day");
        assert_eq!((m[3].percent, m[3].level), (Some(100.0), Level::Out));
        assert!(m[3].in_status_bar);
        // No report yet: the limits alone.
        assert_eq!(meters(None, &limits).len(), 3);
    }

    #[test]
    fn reset_times_read_like_a_clock() {
        let at = |text: &str| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap();
        let now = at("2026-11-11 15:00");
        assert_eq!(reset_words(at("2026-11-11 20:00"), now), "Resets at 20:00");
        assert_eq!(
            reset_words(at("2026-11-12 09:30"), now),
            "Resets tomorrow at 09:30"
        );
        assert_eq!(
            reset_words(at("2026-11-13 18:00"), now),
            "Resets Fri, Nov 13 at 18:00"
        );
        assert_eq!(reset_words(at("2026-11-11 14:00"), now), "Resets now");
    }
}
