//! Times shown to the user, in their own time zone.
//!
//! Kognit stores times in UTC (saved chats, file names) because UTC sorts
//! and compares cleanly. But a History row that says "01:22" when the
//! user's clock says 20:22 reads as the wrong session, so everything a
//! person reads goes through here and comes out local and relative:
//! "just now", "12 min ago", "today 20:22", "yesterday 20:44",
//! "Nov 6 17:42".

use chrono::{DateTime, Datelike, Local, NaiveDateTime, TimeZone, Utc};

/// Describe `then` as seen at `now`. Both are local wall-clock times
/// (`NaiveDateTime` is a date and time with no zone attached), which keeps
/// this function pure and easy to test.
pub fn describe(then: NaiveDateTime, now: NaiveDateTime) -> String {
    // `signed_duration_since` gives a negative duration when `then` is in
    // the future (a clock that moved back); those skip the "ago" forms.
    let ago = now.signed_duration_since(then);
    if ago.num_seconds() >= 0 && ago.num_minutes() < 1 {
        return "just now".into();
    }
    if ago.num_seconds() >= 0 && ago.num_minutes() < 60 {
        return format!("{} min ago", ago.num_minutes());
    }
    // Calendar days between the two dates, not 24-hour periods: 23:50
    // last night is "yesterday" even at 00:10.
    let days = now.date().signed_duration_since(then.date()).num_days();
    let time = then.format("%H:%M");
    match days {
        0 => format!("today {time}"),
        1 => format!("yesterday {time}"),
        // `%-d` is the day without a leading zero: "Nov 6", not "Nov 06".
        _ if then.year() == now.year() => then.format("%b %-d %H:%M").to_string(),
        _ => then.format("%Y-%m-%d").to_string(),
    }
}

/// A Unix time (seconds since 1970, UTC), described in local time.
pub fn from_unix(secs: u64) -> String {
    // `single()` is None only for times that do not exist or are ambiguous
    // in the local zone; a file's timestamp never is, but be safe.
    match Local.timestamp_opt(secs as i64, 0).single() {
        Some(t) => describe(t.naive_local(), Local::now().naive_local()),
        None => String::new(),
    }
}

/// A UTC time written as text, described in local time. Takes RFC 3339
/// (`2026-11-09T01:22:05Z`, what ACP agents send; an explicit offset is
/// honoured) and Kognit's own `YYYY-MM-DD HH:MM` (saved chats). Anything
/// else comes back unchanged, so an odd agent's format still shows.
pub fn from_utc_text(text: &str) -> String {
    match parse_utc(text) {
        Some(t) => describe(
            t.with_timezone(&Local).naive_local(),
            Local::now().naive_local(),
        ),
        None => text.to_owned(),
    }
}

fn parse_utc(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(text) {
        return Some(t.with_timezone(&Utc));
    }
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M")
        .ok()
        .map(|n| n.and_utc())
}

/// Seconds since 1970 right now.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn recent_times_read_as_ago_then_days_then_dates() {
        let now = at("2026-11-08 20:22:00");
        assert_eq!(describe(at("2026-11-08 20:21:40"), now), "just now");
        assert_eq!(describe(at("2026-11-08 20:10:00"), now), "12 min ago");
        assert_eq!(describe(at("2026-11-08 09:05:00"), now), "today 09:05");
        assert_eq!(describe(at("2026-11-07 20:44:00"), now), "yesterday 20:44");
        assert_eq!(describe(at("2026-11-06 17:42:00"), now), "Nov 6 17:42");
        assert_eq!(describe(at("2025-11-06 17:42:00"), now), "2025-11-06");
    }

    #[test]
    fn yesterday_is_by_calendar_not_by_24_hours() {
        let now = at("2026-11-09 00:10:00");
        assert_eq!(describe(at("2026-11-08 22:50:00"), now), "yesterday 22:50");
    }

    #[test]
    fn utc_text_parses_both_formats_and_passes_others_through() {
        assert!(parse_utc("2026-11-09T01:22:05Z").is_some());
        assert!(parse_utc("2026-11-09T01:22:05.123+00:00").is_some());
        assert_eq!(
            parse_utc("2026-11-09 01:22"),
            parse_utc("2026-11-09T01:22:00Z")
        );
        assert_eq!(from_utc_text("last Tuesday"), "last Tuesday");
    }
}
