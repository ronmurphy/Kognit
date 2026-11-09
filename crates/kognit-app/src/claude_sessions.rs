//! Claude Code's own conversation store, read by Kognit.
//!
//! The `claude` CLI and the VS Code extension (which runs the CLI) keep every
//! conversation as a JSON-lines transcript under
//! `~/.claude/projects/<cwd with every non-alphanumeric character turned
//! into "-">/<session-id>.jsonl`. So a folder you worked in with Claude Code
//! has its sessions right there, and Kognit can list them when that folder
//! is open.
//!
//! Resuming is the agent's job: over ACP, Claude Code's adapter implements
//! `session/list` and `session/load`, which replays the history to us and
//! continues the conversation with full context. This module is the part
//! that works without an agent running: finding the sessions, and reading a
//! transcript for display (and, on the API backend, for a recap).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

/// One stored session, as the History menu shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    /// Claude Code's own name for it (one set with `/rename`, else the one
    /// it generates), or failing those the first thing the user asked.
    pub title: String,
    /// The last thing the user typed in it. Two sessions that began the
    /// same way (a copy, a resumed branch) differ here.
    pub last_prompt: String,
    /// When the file was last written, in Unix seconds.
    pub modified: u64,
}

/// A transcript, reduced to what the chat panel can show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    User(String),
    Assistant { text: String, thinking: String },
    Tool { name: String, summary: String },
}

/// How Claude Code names a project's folder: every character that is not a
/// letter or digit becomes `-`, so `/home/brad/Kognit` is `-home-brad-Kognit`.
pub fn encode_cwd(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// `~/.claude/projects/<encoded cwd>`, whether or not it exists.
pub fn project_dir(cwd: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    Some(home.join(".claude").join("projects").join(encode_cwd(cwd)))
}

/// Lines in a transcript that carry a conversation turn; everything else
/// (queue operations, cost state, attachments...) is bookkeeping.
fn is_turn(line: &Value) -> bool {
    matches!(
        line.get("type").and_then(Value::as_str),
        Some("user" | "assistant")
    ) && line.get("isMeta").and_then(Value::as_bool) != Some(true)
        && line.get("isSidechain").and_then(Value::as_bool) != Some(true)
}

/// The plain text of a user turn, if it has any (tool results come back as
/// user turns too; those have no text).
fn user_text(line: &Value) -> Option<String> {
    let content = line.get("message")?.get("content")?;
    if let Some(s) = content.as_str() {
        return (!s.trim().is_empty()).then(|| s.to_owned());
    }
    let mut out = String::new();
    for block in content.as_array()? {
        if block.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                out.push_str(t);
            }
        }
    }
    (!out.trim().is_empty()).then_some(out)
}

/// Sessions of `cwd`, newest first. Reads only the start and end of each
/// file, so a folder with long transcripts stays quick.
pub fn list(cwd: &Path) -> Vec<Session> {
    match project_dir(cwd) {
        Some(dir) => list_dir(&dir),
        None => Vec::new(),
    }
}

/// The sessions in one Claude Code project folder, newest first.
fn list_dir(dir: &Path) -> Vec<Session> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<Session> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let Some((title, last_prompt)) = summarize(&path) else {
            continue; // no conversation in it (an aborted start, say)
        };
        out.push(Session {
            id: id.to_owned(),
            title,
            last_prompt,
            modified,
        });
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.modified));
    out
}

/// How much of a transcript's end to read for its title. Claude Code
/// writes its `ai-title` and `last-prompt` lines again as the session goes
/// on, so the newest ones sit near the end; a megabyte covers many turns.
const TAIL_BYTES: u64 = 1 << 20;

/// Title lines are short. Skipping long lines without parsing them keeps
/// the tail read cheap: tool results and request logs run to megabytes.
const MAX_TITLE_LINE: usize = 64 * 1024;

/// A session's title and the last thing the user typed, or `None` when the
/// file holds no conversation.
fn summarize(path: &Path) -> Option<(String, String)> {
    let head = read_head(path);
    let tail = read_tail(path);
    // A name the user gave beats Claude Code's own, which beats an old-style
    // summary line, which beats the first prompt.
    let title = tail
        .custom_title
        .or(tail.ai_title)
        .or(tail.summary)
        .or(head.summary)
        .or(head.first_prompt.clone())?;
    let last = tail
        .last_turn
        .or(tail.last_prompt)
        .or(head.first_prompt)
        .unwrap_or_default();
    Some((shorten(&title), shorten(&last)))
}

/// What the start of a transcript says.
#[derive(Default)]
struct Head {
    summary: Option<String>,
    first_prompt: Option<String>,
}

/// Read from the top until the first thing the user typed. Older Claude
/// Code versions put `summary` lines up here, before the conversation.
fn read_head(path: &Path) -> Head {
    let mut head = Head::default();
    let Ok(file) = std::fs::File::open(path) else {
        return head;
    };
    for line in BufReader::new(file)
        .lines()
        .take(4000)
        .map_while(Result::ok)
    {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) == Some("summary") {
            if let Some(s) = v.get("summary").and_then(Value::as_str) {
                head.summary.get_or_insert_with(|| s.to_owned());
            }
        }
        // A compaction summary is a user turn Claude Code wrote, not the user.
        let compacted = v.get("isCompactSummary").and_then(Value::as_bool) == Some(true);
        if is_turn(&v) && v["type"] == "user" && !compacted {
            if let Some(t) = user_text(&v).as_deref().and_then(typed_text) {
                head.first_prompt = Some(t);
                break;
            }
        }
    }
    head
}

/// What the end of a transcript says: the newest of each kind of line.
#[derive(Default)]
struct Tail {
    custom_title: Option<String>,
    ai_title: Option<String>,
    summary: Option<String>,
    /// Claude Code's `last-prompt` line. It is cut to about 200 characters
    /// with line breaks flattened, so a prompt that began with Kognit's note
    /// keeps only the note; `last_turn` is better when the tail has one.
    last_prompt: Option<String>,
    /// The text of the newest user turn the user actually typed.
    last_turn: Option<String>,
}

fn read_tail(path: &Path) -> Tail {
    use std::io::{Read, Seek, SeekFrom};
    let mut tail = Tail::default();
    let Ok(mut file) = std::fs::File::open(path) else {
        return tail;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(TAIL_BYTES);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return tail;
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return tail;
    }
    // `from_utf8_lossy` copes with a seek that landed inside a multi-byte
    // character; that first, partial line is skipped below anyway.
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    if start > 0 {
        lines.next(); // began mid-line
    }
    for line in lines {
        if line.len() > MAX_TITLE_LINE {
            continue;
        }
        // Cheap test before parsing: only five kinds of line matter here.
        let kind = ["custom-title", "ai-title", "summary", "last-prompt", "user"]
            .into_iter()
            .find(|k| line.contains(&format!("\"type\":\"{k}\"")));
        let Some(kind) = kind else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let field = |name: &str| {
            v.get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .filter(|s| !s.trim().is_empty())
        };
        // Later lines overwrite earlier ones: the newest wins.
        match kind {
            "custom-title" => tail.custom_title = field("customTitle").or(tail.custom_title),
            "ai-title" => tail.ai_title = field("aiTitle").or(tail.ai_title),
            "summary" => tail.summary = field("summary").or(tail.summary),
            "user" => {
                // A line can mention `"type":"user"` without being a user
                // turn (a message quoting it), so check properly.
                let compacted = v.get("isCompactSummary").and_then(Value::as_bool) == Some(true);
                if is_turn(&v) && v["type"] == "user" && !compacted {
                    if let Some(t) = user_text(&v).as_deref().and_then(typed_text) {
                        tail.last_turn = Some(t);
                    }
                }
            }
            _ => {
                if let Some(t) = field("lastPrompt").as_deref().and_then(typed_text) {
                    tail.last_prompt = Some(t);
                }
            }
        }
    }
    tail
}

/// How Kognit's note to an agent begins (see `chat::acp_preamble`). It goes
/// before the first prompt of every agent session Kognit starts, so without
/// this every such session would be titled "[Note from Kognit…".
const KOGNIT_NOTE: &str = "[Note from Kognit";

/// Whether session `id` (in folder `cwd`) has Kognit's guide in its
/// system prompt, because Kognit started it that way (`acp::Setup::guide`).
/// Claude Code keeps a session's first system prompt when the session is
/// loaded again, ignoring a new one, so a session that began without the
/// guide never gets it there. `false` when the transcript is missing or
/// does not say.
pub fn guide_in_system_prompt(cwd: &Path, id: &str) -> bool {
    project_dir(cwd).is_some_and(|dir| guide_in_snapshot(&dir.join(format!("{id}.jsonl"))))
}

/// Claude Code records the system prompt near the top of a transcript, as
/// an attachment line `{"attachment": {"type": "prompt_snapshot",
/// "systemPrompt": ["...", ...]}}`. The first one is the one that stays.
fn guide_in_snapshot(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    for line in BufReader::new(file)
        .lines()
        .take(4000)
        .map_while(Result::ok)
    {
        // A cheap text check first; only the snapshot line is parsed.
        if !line.contains("\"prompt_snapshot\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["attachment"]["type"] != "prompt_snapshot" {
            continue;
        }
        return v["attachment"]["systemPrompt"]
            .as_array()
            .is_some_and(|parts| {
                parts
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|p| p.contains(KOGNIT_NOTE))
            });
    }
    false
}

/// `text` with Kognit's note taken off the front, if it starts with one
/// (a replayed first prompt does). Empty if there is nothing after it.
pub fn without_kognit_note(text: &str) -> &str {
    let trimmed = text.trim_start();
    if !trimmed.starts_with(KOGNIT_NOTE) {
        return text;
    }
    // The note ends with a `---` line after its "This session" section
    // (older notes have no such section; then the first `---` line).
    let from = trimmed.find("## This session").unwrap_or(0);
    match trimmed[from..].find("\n---\n") {
        Some(end) => &trimmed[from + end + "\n---\n".len()..],
        None => "",
    }
}

/// What the user actually typed in a prompt: Kognit's note taken off, and
/// `None` for user turns the user did not write (slash-command echoes,
/// background-task notices, the summary that starts a compacted session).
pub fn typed_text(text: &str) -> Option<String> {
    let text = without_kognit_note(text).trim();
    const NOT_TYPED: [&str; 7] = [
        "<command-",
        "<local-command-",
        "<task-notification>",
        "<system-reminder>",
        "Caveat: ",
        "This session is being continued from a previous conversation",
        "[Request interrupted by user",
    ];
    if text.is_empty() || NOT_TYPED.iter().any(|p| text.starts_with(p)) {
        return None;
    }
    Some(text.to_owned())
}

fn shorten(s: &str) -> String {
    let line = s
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let short: String = line.chars().take(70).collect();
    if short.chars().count() < line.chars().count() {
        format!("{short}…")
    } else {
        short
    }
}

/// The last `max` turns of a transcript, for showing in the chat (and for
/// the recap the API backend sends, since it cannot resume the agent).
pub fn transcript(cwd: &Path, id: &str, max: usize) -> Result<Vec<Item>, String> {
    let Some(dir) = project_dir(cwd) else {
        return Err("no home directory".into());
    };
    let path = dir.join(format!("{id}.jsonl"));
    let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut items: Vec<Item> = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if !is_turn(&v) {
            continue;
        }
        match v["type"].as_str() {
            Some("user") => {
                if let Some(t) = user_text(&v) {
                    items.push(Item::User(t));
                }
            }
            Some("assistant") => {
                let Some(content) = v.get("message").and_then(|m| m.get("content")) else {
                    continue;
                };
                let mut text = String::new();
                let mut thinking = String::new();
                if let Some(s) = content.as_str() {
                    text.push_str(s);
                }
                for block in content.as_array().into_iter().flatten() {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            text.push_str(block.get("text").and_then(Value::as_str).unwrap_or(""))
                        }
                        Some("thinking") => thinking
                            .push_str(block.get("thinking").and_then(Value::as_str).unwrap_or("")),
                        Some("tool_use") => {
                            // Flush any text first so order is kept.
                            if !text.trim().is_empty() || !thinking.trim().is_empty() {
                                items.push(Item::Assistant {
                                    text: std::mem::take(&mut text),
                                    thinking: std::mem::take(&mut thinking),
                                });
                            }
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool")
                                .to_owned();
                            items.push(Item::Tool {
                                name,
                                summary: tool_summary(block.get("input")),
                            });
                        }
                        _ => {}
                    }
                }
                if !text.trim().is_empty() || !thinking.trim().is_empty() {
                    items.push(Item::Assistant { text, thinking });
                }
            }
            _ => {}
        }
    }
    if items.len() > max {
        items.drain(..items.len() - max);
    }
    Ok(items)
}

/// A one-line gist of a tool call's input: the file, command or pattern.
fn tool_summary(input: Option<&Value>) -> String {
    let Some(input) = input else {
        return String::new();
    };
    for key in [
        "file_path",
        "command",
        "pattern",
        "path",
        "query",
        "description",
    ] {
        if let Some(s) = input.get(key).and_then(Value::as_str) {
            let short: String = s.chars().take(60).collect();
            return short;
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cwd_encoding_matches_claude_code() {
        assert_eq!(
            encode_cwd(Path::new("/home/brad/Kognit")),
            "-home-brad-Kognit"
        );
        assert_eq!(encode_cwd(Path::new("/tmp/my.app_v2")), "-tmp-my-app-v2");
    }

    /// Just the title from `summarize`.
    fn title(path: &Path) -> Option<String> {
        summarize(path).map(|(t, _)| t)
    }

    #[test]
    fn transcript_is_reduced_to_turns_and_titles_come_from_summary_or_first_prompt() {
        let dir = std::env::temp_dir().join(format!("kognit-cc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lines = [
            r#"{"type":"queue-operation","timestamp":"t"}"#,
            r#"{"type":"user","message":{"role":"user","content":"Fix the bug please"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Looking."},{"type":"tool_use","name":"Read","input":{"file_path":"src/main.rs"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"<system>meta</system>"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}"#,
        ];
        std::fs::write(dir.join("abc.jsonl"), lines.join("\n")).unwrap();
        std::fs::write(
            dir.join("def.jsonl"),
            "{\"type\":\"summary\",\"summary\":\"Rename the widget\"}\n{\"type\":\"user\",\"message\":{\"content\":\"x\"}}\n",
        )
        .unwrap();
        std::fs::write(dir.join("empty.jsonl"), "{\"type\":\"queue-operation\"}\n").unwrap();

        assert_eq!(
            title(&dir.join("abc.jsonl")).as_deref(),
            Some("Fix the bug please")
        );
        assert_eq!(
            title(&dir.join("def.jsonl")).as_deref(),
            Some("Rename the widget")
        );
        assert_eq!(
            title(&dir.join("empty.jsonl")),
            None,
            "no conversation, not listed"
        );

        // Read the transcript through the same parser the app uses.
        let file = std::fs::File::open(dir.join("abc.jsonl")).unwrap();
        let mut items = Vec::new();
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let v: Value = serde_json::from_str(&line).unwrap();
            if is_turn(&v) && v["type"] == "user" {
                if let Some(t) = user_text(&v) {
                    items.push(Item::User(t));
                }
            }
        }
        assert_eq!(
            items,
            vec![Item::User("Fix the bug please".into())],
            "tool results and meta skipped"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_prompt_snapshot_tells_whether_the_guide_is_in_the_system_prompt() {
        let dir = std::env::temp_dir().join(format!("kognit-cc-snap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let snapshot = |text: &str| {
            serde_json::json!({"attachment": {"type": "prompt_snapshot",
                "systemPrompt": ["You are Claude Code.", text]}})
            .to_string()
        };
        let write = |name: &str, lines: &[String]| {
            let path = dir.join(name);
            std::fs::write(&path, lines.join("\n")).unwrap();
            path
        };
        let user = r#"{"type":"user","message":{"content":"hi"}}"#.to_owned();
        // Started by Kognit with the guide: a later snapshot cannot undo it.
        let with = write(
            "with.jsonl",
            &[
                user.clone(),
                snapshot("[Note from Kognit, the editor you are running in.]"),
                snapshot("other"),
            ],
        );
        assert!(guide_in_snapshot(&with));
        // Started elsewhere: the first snapshot is the one that counts.
        let without = write(
            "without.jsonl",
            &[
                snapshot("other"),
                snapshot("[Note from Kognit, the editor you are running in.]"),
            ],
        );
        assert!(!guide_in_snapshot(&without));
        // No snapshot (an older Claude Code), or no file at all.
        assert!(!guide_in_snapshot(&write("none.jsonl", &[user])));
        assert!(!guide_in_snapshot(&dir.join("missing.jsonl")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn titles_prefer_claude_codes_own_and_skip_what_the_user_did_not_type() {
        let dir = std::env::temp_dir().join(format!("kognit-cc-titles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A session Kognit started: its first prompt carries Kognit's note,
        // then the user's words. Claude Code named it later, and the user
        // renamed it after that; the newest last-prompt line wins.
        let note = "[Note from Kognit, the editor you are running in. Read once; the \
                    user's message follows.]\n\n## What Kognit is\n\nAn editor.\n\n---\n\n\
                    ## This session\n\n- Workspace: `/tmp/x`\n\n---\nFix the parser";
        let started_in_kognit = [
            serde_json::json!({"type":"user","message":{"content":note}}).to_string(),
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"On it."}]}}"#.into(),
            // Claude Code's own record of that prompt: flattened and cut
            // short, so only the note survives. Not used.
            r#"{"type":"last-prompt","lastPrompt":"[Note from Kognit, the editor you are running in.  ## What Kognit is  An…"}"#.into(),
            r#"{"type":"ai-title","aiTitle":"Parser fix"}"#.into(),
            r#"{"type":"user","message":{"content":"now add a test"}}"#.into(),
            r#"{"type":"last-prompt","lastPrompt":"now add a test"}"#.into(),
            r#"{"type":"custom-title","customTitle":"Parser work"}"#.into(),
        ];
        std::fs::write(dir.join("a.jsonl"), started_in_kognit.join("\n")).unwrap();
        // A compacted session with no title lines: the summary turn and a
        // slash-command echo are skipped; the first real prompt is the title.
        let compacted = [
            r#"{"type":"user","isCompactSummary":true,"message":{"content":"This session is being continued from a previous conversation..."}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/model</command-name>"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#,
            r#"{"type":"user","message":{"content":"Where were we?"}}"#,
        ];
        std::fs::write(dir.join("b.jsonl"), compacted.join("\n")).unwrap();

        assert_eq!(
            summarize(&dir.join("a.jsonl")),
            Some(("Parser work".into(), "now add a test".into()))
        );
        assert_eq!(
            summarize(&dir.join("b.jsonl")),
            Some(("Where were we?".into(), "Where were we?".into()))
        );
        assert_eq!(typed_text(note).as_deref(), Some("Fix the parser"));

        // Newest first, by file time.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(dir.join("b.jsonl"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let ids: Vec<String> = list_dir(&dir).into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["a", "b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
