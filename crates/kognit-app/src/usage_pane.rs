//! The Usage pane: how many tokens Claude Code has used on this computer,
//! read from its own transcripts, with this session's context and plan
//! limits at the top.
//!
//! Claude Code writes each conversation to
//! `~/.claude/projects/<folder>/<session>.jsonl`, one JSON object per line.
//! Each reply from the model is a line with `"type":"assistant"` whose
//! `message.usage` counts its tokens: `input_tokens`, `output_tokens`, and
//! the prompt cache's `cache_creation_input_tokens` (written to it) and
//! `cache_read_input_tokens` (the conversation so far, read back from it).
//! A reply written in several parts repeats its `message.id` on each line,
//! so each id is counted once, with the counts of its last line.
//!
//! The files run to gigabytes (pictures are kept in them), so they are read
//! on a thread of their own, and each only from where the last read ended.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use serde_json::Value;

use crate::theme::Palette;
use crate::usage::{PlanLimit, Usage};

/// How often the transcripts are read again while the pane is shown.
const RESCAN: Duration = Duration::from_secs(120);

/// Token counts added up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub replies: u64,
    pub input: u64,
    pub output: u64,
    pub cache_write: u64,
    pub cache_read: u64,
}

impl Totals {
    fn add(&mut self, o: &Totals) {
        self.replies += o.replies;
        self.input += o.input;
        self.output += o.output;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
    }

    /// Take `o` back out (a reply counted before, now recounted).
    /// `saturating_sub` stops at 0 rather than wrapping round.
    fn sub(&mut self, o: &Totals) {
        self.replies = self.replies.saturating_sub(o.replies);
        self.input = self.input.saturating_sub(o.input);
        self.output = self.output.saturating_sub(o.output);
        self.cache_write = self.cache_write.saturating_sub(o.cache_write);
        self.cache_read = self.cache_read.saturating_sub(o.cache_read);
    }
}

/// Everything read so far, added up by the hour.
#[derive(Default)]
pub struct Scanner {
    /// How far each file has been read, in bytes.
    offsets: HashMap<PathBuf, u64>,
    /// Each reply counted, by message id: its hour and its counts, so a
    /// later line of the same reply replaces them rather than adds.
    seen: HashMap<String, (u64, Totals)>,
    /// Hour (Unix seconds / 3600) to the totals of the replies in it.
    hours: BTreeMap<u64, Totals>,
}

impl Scanner {
    /// Read what is new in every transcript under `root`
    /// (`~/.claude/projects`: one folder per project, `.jsonl` files in it).
    pub fn scan(&mut self, root: &Path) {
        let Ok(projects) = std::fs::read_dir(root) else {
            return;
        };
        // `flatten` skips the entries that could not be read.
        for project in projects.flatten() {
            let Ok(files) = std::fs::read_dir(project.path()) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().is_some_and(|e| e == "jsonl") {
                    self.read_file(&path);
                }
            }
        }
    }

    /// Read `path` from where the last read ended.
    fn read_file(&mut self, path: &Path) {
        let Ok(len) = std::fs::metadata(path).map(|m| m.len()) else {
            return;
        };
        let mut start = self.offsets.get(path).copied().unwrap_or(0);
        if len < start {
            start = 0; // rewritten shorter: read it again (ids stop double counts)
        }
        if len == start {
            return;
        }
        let Ok(mut file) = std::fs::File::open(path) else {
            return;
        };
        if file.seek(SeekFrom::Start(start)).is_err() {
            return;
        }
        let mut reader = BufReader::new(file);
        let mut offset = start;
        let mut line = Vec::new();
        loop {
            line.clear();
            // `read_until` reads up to and including the newline.
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.last() != Some(&b'\n') => break, // still being written
                Ok(n) => {
                    offset += n as u64;
                    self.read_line(&line);
                }
            }
        }
        self.offsets.insert(path.to_path_buf(), offset);
    }

    /// Count one transcript line, if it is a reply with its usage.
    fn read_line(&mut self, line: &[u8]) {
        let Ok(text) = std::str::from_utf8(line) else {
            return;
        };
        // Most lines are not replies (the user's messages, tool results,
        // pictures); looking for two words first saves parsing them.
        if !text.contains("\"assistant\"") || !text.contains("\"usage\"") {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return;
        };
        if v["type"] != "assistant" {
            return;
        }
        let message = &v["message"];
        let usage = &message["usage"];
        if !usage.is_object() {
            return;
        }
        let Some(at) = v["timestamp"].as_str().and_then(unix_seconds) else {
            return;
        };
        let count = |key: &str| usage[key].as_u64().unwrap_or(0);
        let totals = Totals {
            replies: 1,
            input: count("input_tokens"),
            output: count("output_tokens"),
            cache_write: count("cache_creation_input_tokens"),
            cache_read: count("cache_read_input_tokens"),
        };
        let hour = at / 3600;
        if let Some(id) = message["id"].as_str() {
            // `insert` hands back what was there: a part counted already.
            if let Some((old_hour, old)) = self.seen.insert(id.to_owned(), (hour, totals)) {
                self.hours.entry(old_hour).or_default().sub(&old);
            }
        }
        self.hours.entry(hour).or_default().add(&totals);
    }

    /// The totals from `from` up to `to` (Unix seconds), by whole hours.
    pub fn between(&self, from: u64, to: u64) -> Totals {
        let mut sum = Totals::default();
        for t in self
            .hours
            .range(from / 3600..to.div_ceil(3600))
            .map(|(_, t)| t)
        {
            sum.add(t);
        }
        sum
    }

    /// The local days from `days - 1` days ago to today, newest first:
    /// `(label, start, end)` in Unix seconds.
    pub fn days(days: u32) -> Vec<(String, u64, u64)> {
        let today = Local::now().date_naive();
        (0..days)
            .filter_map(|back| {
                let day = today - chrono::Days::new(back as u64);
                let start = local_midnight(day)?;
                let end = local_midnight(day + chrono::Days::new(1))?;
                let label = match back {
                    0 => "Today".to_owned(),
                    1 => "Yesterday".to_owned(),
                    _ => day.format("%a %b %-d").to_string(),
                };
                Some((label, start, end))
            })
            .collect()
    }
}

/// A day's first second, local time, in Unix seconds.
fn local_midnight(day: chrono::NaiveDate) -> Option<u64> {
    let t = Local
        .from_local_datetime(&day.and_hms_opt(0, 0, 0)?)
        .earliest()?;
    u64::try_from(t.timestamp()).ok()
}

/// `2026-11-06T22:51:19.278Z` as Unix seconds.
fn unix_seconds(text: &str) -> Option<u64> {
    let t = chrono::DateTime::parse_from_rfc3339(text).ok()?;
    u64::try_from(t.timestamp()).ok()
}

/// Where Claude Code keeps its transcripts. `CLAUDE_CONFIG_DIR` moves it.
fn projects_dir() -> Option<PathBuf> {
    let base = match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => dirs::home_dir()?.join(".claude"),
    };
    Some(base.join("projects"))
}

/// 1234567 as "1.2M", 45300 as "45k".
fn short(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{}k", n / 1_000),
        1_000_000..=999_999_999 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.2}B", n as f64 / 1e9),
    }
}

#[derive(Default)]
pub struct UsagePane {
    /// The scanner, shared with the thread that reads the transcripts. It
    /// holds the lock while it reads, and the pane says so meanwhile.
    scanner: Arc<Mutex<Scanner>>,
    scanning: Arc<AtomicBool>,
    last_scan: Option<Instant>,
}

impl UsagePane {
    /// Read the transcripts again on a thread, waking the window when done.
    fn start_scan(&mut self, ctx: egui::Context) {
        let Some(root) = projects_dir() else {
            return;
        };
        self.last_scan = Some(Instant::now());
        self.scanning.store(true, Ordering::Relaxed);
        let scanner = self.scanner.clone();
        let scanning = self.scanning.clone();
        std::thread::spawn(move || {
            if let Ok(mut s) = scanner.lock() {
                s.scan(&root);
            }
            scanning.store(false, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    /// `agent` is the running agent's name, `session` its latest report
    /// and the plan limits seen (`ChatPanel::usage`).
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        agent: Option<&str>,
        session: (Option<&Usage>, &[PlanLimit]),
    ) {
        let due = self.last_scan.is_none_or(|t| t.elapsed() > RESCAN);
        if due && !self.scanning.load(Ordering::Relaxed) {
            self.start_scan(ui.ctx().clone());
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            // This session, from the agent's own reports, as bars.
            let meters = crate::usage::meters(session.0, session.1);
            let width = ui.available_width().min(420.0);
            // `scope` keeps the card's `set_width` from fixing the grid's.
            ui.scope(|ui| {
                crate::usage_card::card(
                    ui,
                    p,
                    agent,
                    &meters,
                    session.0.and_then(|u| u.cost),
                    width,
                );
            });
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Claude Code on this computer").strong());
            // `try_lock` does not wait: while the thread reads, say so.
            let Ok(scanner) = self.scanner.try_lock() else {
                ui.weak("Reading Claude Code's transcripts…");
                return;
            };
            let now = crate::timefmt::unix_now();
            let mut rows = vec![
                (
                    "Last 5 hours".to_owned(),
                    scanner.between(now - 5 * 3600, now + 1),
                ),
                ("Last 7 days".to_owned(), {
                    let week = Scanner::days(7);
                    let from = week.last().map(|d| d.1).unwrap_or(now);
                    scanner.between(from, now + 1)
                }),
            ];
            for (label, start, end) in Scanner::days(7) {
                rows.push((label, scanner.between(start, end)));
            }
            egui::Grid::new("usage_grid")
                .num_columns(6)
                .spacing([16.0, 4.0])
                .striped(true)
                .show(ui, |ui| {
                    for head in [
                        "",
                        "Replies",
                        "Input",
                        "Output",
                        "Cache write",
                        "Cache read",
                    ] {
                        ui.label(egui::RichText::new(head).color(p.muted).small());
                    }
                    ui.end_row();
                    for (i, (label, t)) in rows.iter().enumerate() {
                        // The two summaries stand out from the daily rows.
                        let name = egui::RichText::new(label);
                        ui.label(if i < 2 { name.strong() } else { name });
                        for n in [t.replies, t.input, t.output, t.cache_write, t.cache_read] {
                            ui.label(short(n));
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(6.0);
            ui.weak(
                "Counted from Claude Code's transcripts in ~/.claude/projects, every \
                 folder, read again every two minutes while this pane shows. Cache \
                 reads are the conversation so far, re-read from the prompt cache each \
                 turn; at API prices they cost a tenth of fresh input.",
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_are_counted_once_and_only_whats_new_is_read() {
        let dir = std::env::temp_dir().join(format!("kognit-usage-{}", std::process::id()));
        let project = dir.join("-home-me-proj");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join("s1.jsonl");
        let reply = |id: &str, at: &str, output: u64| {
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"{at}\",\"message\":{{\"id\":\"{id}\",\
                 \"usage\":{{\"input_tokens\":10,\"output_tokens\":{output},\
                 \"cache_creation_input_tokens\":100,\"cache_read_input_tokens\":1000}}}}}}\n"
            )
        };
        // Two parts of one reply (the second has the final count), a user
        // line, and a second reply an hour later.
        let first = format!(
            "{}{}{{\"type\":\"user\",\"message\":{{\"content\":\"hi\"}}}}\n{}",
            reply("m1", "2026-11-09T10:05:00Z", 5),
            reply("m1", "2026-11-09T10:05:02Z", 40),
            reply("m2", "2026-11-09T11:00:00Z", 7),
        );
        std::fs::write(&file, &first).unwrap();
        let mut s = Scanner::default();
        s.scan(&dir);
        let all = s.between(0, u64::MAX / 2);
        assert_eq!(all.replies, 2);
        assert_eq!(all.output, 47, "m1 counted with its last part's count");
        assert_eq!(all.cache_read, 2000);
        // An appended reply, and half a line still being written.
        let more = format!(
            "{}{{\"type\":\"assi",
            reply("m3", "2026-11-09T12:00:00Z", 3)
        );
        std::fs::write(&file, format!("{first}{more}")).unwrap();
        s.scan(&dir);
        assert_eq!(s.between(0, u64::MAX / 2).replies, 3);
        // The 10:00 hour alone.
        let ten = unix_seconds("2026-11-09T10:00:00Z").unwrap();
        assert_eq!(s.between(ten, ten + 3600).output, 40);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!(short(999), "999");
        assert_eq!(short(45_300), "45k");
        assert_eq!(short(1_234_567), "1.2M");
        assert_eq!(short(2_100_000_000), "2.10B");
        assert_eq!(Scanner::days(7).len(), 7);
        assert_eq!(Scanner::days(1)[0].0, "Today");
    }
}
