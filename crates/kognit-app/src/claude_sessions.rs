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
    pub title: String,
    /// `YYYY-MM-DD HH:MM` (UTC) of the last write.
    pub updated: String,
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

/// Sessions of `cwd`, newest first. Reads only as much of each file as it
/// takes to find a title, so a folder with long transcripts stays quick.
pub fn list(cwd: &Path) -> Vec<Session> {
    let Some(dir) = project_dir(cwd) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<(std::time::SystemTime, Session)> = Vec::new();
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
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let Some(title) = title_of(&path) else {
            continue; // no conversation in it (an aborted start, say)
        };
        let secs = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        out.push((
            modified,
            Session {
                id: id.to_owned(),
                title,
                updated: crate::workspace::format_utc(secs),
            },
        ));
    }
    out.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    out.into_iter().map(|(_, s)| s).collect()
}

/// A title for the list: Claude Code's own summary line if the file has
/// one, else the first thing the user said. Stops reading at the first
/// usable line.
fn title_of(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut first_user: Option<String> = None;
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
                return Some(shorten(s));
            }
        }
        if first_user.is_none() && is_turn(&v) && v["type"] == "user" {
            if let Some(t) = user_text(&v) {
                first_user = Some(shorten(&t));
                // Summaries sit near the top when present; a few more lines
                // is cheap, a whole file is not.
            }
        }
        if first_user.is_some() {
            break;
        }
    }
    first_user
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
            title_of(&dir.join("abc.jsonl")).as_deref(),
            Some("Fix the bug please")
        );
        assert_eq!(
            title_of(&dir.join("def.jsonl")).as_deref(),
            Some("Rename the widget")
        );
        assert_eq!(
            title_of(&dir.join("empty.jsonl")),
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
}
