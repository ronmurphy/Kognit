//! What an ACP agent reports about its token use, and how Kognit words it.
//!
//! Claude Code's adapter sends `usage_update` notifications: how many
//! tokens the conversation fills in the model's context window and how big
//! that window is, the session's cost so far at the end of each model
//! cycle, and, for a claude.ai subscription, the plan's usage limits
//! (`_meta["_claude/rateLimit"]`) when they change. The status bar shows
//! the context as a percentage, since Claude Code compacts the
//! conversation (summarises older turns) as it nears the limit, and the
//! plan limits once they are close; its tooltip has the rest.

use serde_json::Value;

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
    /// A plan limit that changed, when the agent passed one on.
    pub limit: Option<PlanLimit>,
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

    /// The limit's name as a person would say it.
    pub fn name(&self) -> &'static str {
        match self.kind.as_str() {
            "five_hour" => "5-hour limit",
            "seven_day" => "weekly limit",
            "seven_day_opus" => "weekly Opus limit",
            "seven_day_sonnet" => "weekly Sonnet limit",
            "overage" | "seven_day_overage_included" => "extra usage",
            _ => "plan limit",
        }
    }

    /// Close to the limit, or past it: worth showing in the status bar.
    pub fn is_pressing(&self) -> bool {
        self.status != "allowed" || self.used_percent.is_some_and(|p| p >= 80.0)
    }

    /// "5-hour limit: 43% used, resets today 14:00".
    pub fn describe(&self) -> String {
        let mut out = format!("{}: ", self.name());
        out.push_str(&match (self.status.as_str(), self.used_percent) {
            ("rejected", _) => "used up".to_owned(),
            (_, Some(p)) => format!("{p:.0}% used"),
            ("allowed_warning", None) => "nearly used up".to_owned(),
            (_, None) => "fine".to_owned(),
        });
        if let Some(at) = self.resets_at {
            out.push_str(&format!(", resets {}", crate::timefmt::from_unix(at)));
        }
        out
    }
}

impl Usage {
    /// Read a `usage_update`'s fields. `meta` is its `_meta`, where Claude
    /// Code puts the plan limit.
    pub fn new(used: u64, size: u64, cost: Option<f64>, meta: Option<&Value>) -> Self {
        let limit = meta
            .and_then(|m| m.get("_claude/rateLimit"))
            .and_then(PlanLimit::from_json);
        Self {
            used,
            size,
            cost,
            limit,
        }
    }

    /// How full the context window is, 0 to 100. `None` when the agent
    /// did not say how big the window is.
    pub fn context_percent(&self) -> Option<u64> {
        // `checked_div` is `None` for a size of 0, instead of a panic.
        (self.used * 100).checked_div(self.size)
    }

    /// The status bar's tooltip: the context in full, the cost, and the
    /// plan limits seen this session (`limits`).
    pub fn describe(&self, limits: &[PlanLimit]) -> String {
        let mut lines = vec![format!(
            "{} of {} tokens in the context window. Claude Code compacts the \
             conversation (summarises older turns) as it nears the limit.",
            thousands(self.used),
            thousands(self.size)
        )];
        if let Some(cost) = self.cost {
            lines.push(format!(
                "This session so far: ${cost:.2} at API prices (a subscription is \
                 not charged this; it counts toward the plan's limits)."
            ));
        }
        for limit in limits {
            lines.push(format!("{}.", limit.describe()));
        }
        lines.join("\n")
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
        let limit = u.limit.clone().unwrap();
        assert_eq!(limit.name(), "5-hour limit");
        assert_eq!(limit.used_percent.map(|p| p.round()), Some(91.0));
        assert_eq!(limit.resets_at, Some(1_794_250_000));
        assert!(limit.is_pressing());
        assert!(limit
            .describe()
            .starts_with("5-hour limit: 91% used, resets "));
        assert_eq!(u.context_percent(), Some(62));
        // Milliseconds and a used-up limit.
        let gone = PlanLimit::from_json(&json!({
            "status": "rejected", "rateLimitType": "seven_day", "resetsAt": 1_794_250_000_000u64
        }))
        .unwrap();
        assert_eq!(gone.resets_at, Some(1_794_250_000));
        assert!(gone.describe().starts_with("weekly limit: used up"));
        // No status, no limit; no meta at all, no limit.
        assert_eq!(PlanLimit::from_json(&json!({ "utilization": 0.5 })), None);
        assert_eq!(Usage::new(1, 2, None, None).limit, None);
        // A comfortable limit stays out of the status bar.
        let fine = PlanLimit::from_json(&json!({ "status": "allowed", "utilization": 0.2 }));
        assert!(!fine.unwrap().is_pressing());
    }

    #[test]
    fn the_tooltip_reads_well() {
        let u = Usage::new(124_000, 200_000, Some(1.234), None);
        let mut limits = Vec::new();
        note_limit(
            &mut limits,
            PlanLimit::from_json(
                &json!({"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.4}),
            )
            .unwrap(),
        );
        // A newer report of the same limit replaces the older.
        note_limit(
            &mut limits,
            PlanLimit::from_json(
                &json!({"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.5}),
            )
            .unwrap(),
        );
        assert_eq!(limits.len(), 1);
        let text = u.describe(&limits);
        assert!(text.starts_with("124,000 of 200,000 tokens"), "{text}");
        assert!(text.contains("$1.23 at API prices"), "{text}");
        assert!(text.ends_with("5-hour limit: 50% used."), "{text}");
        assert_eq!(Usage::new(5, 0, None, None).context_percent(), None);
        assert_eq!(thousands(1_000_000), "1,000,000");
        assert_eq!(thousands(999), "999");
    }
}
