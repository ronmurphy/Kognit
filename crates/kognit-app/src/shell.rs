//! Running commands for the AI, and turning compiler output into structured
//! diagnostics.
//!
//! Commands run through `sh -c` in the workspace folder with a timeout, and
//! with secrets stripped from the environment so a prompt-injected
//! `echo $ANTHROPIC_API_KEY` goes nowhere. Approval is handled by the caller
//! (`doc_tools.rs`); this module only knows how to run things.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

/// Environment variables whose names contain any of these are not passed to
/// child processes. Case-insensitive.
const SECRET_MARKERS: &[&str] = &["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "ANTHROPIC"];

/// Keep the first and last part of very long output.
const HEAD_BYTES: usize = 12 * 1024;
const TAIL_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    /// `None` if killed by a signal or by the timeout.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// stdout and stderr interleaved, possibly truncated in the middle.
    pub output: String,
}

pub async fn run_shell(
    root: &Path,
    command: &str,
    timeout: Duration,
) -> Result<CommandResult, String> {
    // `2>&1` inside the shell keeps stdout/stderr in their real order.
    let wrapped = format!("( {command} ) 2>&1");
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(&wrapped)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Start from a clean environment and copy back only safe variables.
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !is_secret_name(k)))
        // If the future is dropped (timeout), kill the child too.
        .kill_on_drop(true);

    let child = cmd
        .spawn()
        .map_err(|e| format!("could not start `sh`: {e}"))?;
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            Ok(CommandResult {
                exit_code: out.status.code(),
                timed_out: false,
                output: truncate_middle(&text),
            })
        }
        Ok(Err(e)) => Err(format!("command failed to run: {e}")),
        Err(_) => Ok(CommandResult {
            exit_code: None,
            timed_out: true,
            output: format!("(killed after {}s)", timeout.as_secs()),
        }),
    }
}

/// Quote a string for `sh` so a path with spaces or quotes stays one word.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn is_secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_MARKERS.iter().any(|m| upper.contains(m))
}

/// Keep the start and end of long text so both the first error and the final
/// summary survive.
pub fn truncate_middle(text: &str) -> String {
    if text.len() <= HEAD_BYTES + TAIL_BYTES {
        return text.to_owned();
    }
    // Cut on char boundaries so we never split a UTF-8 sequence.
    let head_end = floor_char_boundary(text, HEAD_BYTES);
    let tail_start = floor_char_boundary(text, text.len() - TAIL_BYTES);
    format!(
        "{}\n... [{} bytes omitted] ...\n{}",
        &text[..head_end],
        tail_start - head_end,
        &text[tail_start..]
    )
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

// ---- Diagnostics -----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: String,
    pub line: usize,
    pub col: usize,
    /// "error" or "warning".
    pub level: String,
    pub message: String,
}

/// Which checker fits this workspace, and the command to run it.
pub fn detect_checker(root: &Path) -> Option<(&'static str, String)> {
    if root.join("Cargo.toml").exists() {
        // `--message-format=short` prints one `file:line:col: level: msg` per
        // diagnostic, which is trivial to parse and cheap in tokens.
        return Some((
            "cargo",
            "cargo check --all-targets --message-format=short".to_owned(),
        ));
    }
    if root.join("tsconfig.json").exists() {
        return Some(("tsc", "npx tsc --noEmit --pretty false".to_owned()));
    }
    None
}

/// Parse `cargo check --message-format=short` and `tsc --pretty false` lines.
pub fn parse_diagnostics(output: &str) -> Vec<Diagnostic> {
    // cargo:  src/main.rs:12:5: error[E0308]: mismatched types
    // tsc:    src/app.ts(12,5): error TS2322: Type 'x' is not assignable
    let cargo = regex::Regex::new(r"^(.+?):(\d+):(\d+): (error|warning)(?:\[[^\]]*\])?: (.*)$")
        .expect("valid regex");
    let tsc = regex::Regex::new(r"^(.+?)\((\d+),(\d+)\): (error|warning) (TS\d+): (.*)$")
        .expect("valid regex");

    let mut out = Vec::new();
    for line in output.lines() {
        if let Some(c) = cargo.captures(line) {
            out.push(Diagnostic {
                file: c[1].to_owned(),
                line: c[2].parse().unwrap_or(0),
                col: c[3].parse().unwrap_or(0),
                level: c[4].to_owned(),
                message: c[5].to_owned(),
            });
        } else if let Some(c) = tsc.captures(line) {
            out.push(Diagnostic {
                file: c[1].to_owned(),
                line: c[2].parse().unwrap_or(0),
                col: c[3].parse().unwrap_or(0),
                level: c[4].to_owned(),
                message: format!("{} {}", &c[5], &c[6]),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("plain"), "'plain'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote("a b"), "'a b'");
    }

    #[test]
    fn secret_names_are_filtered() {
        assert!(is_secret_name("ANTHROPIC_API_KEY"));
        assert!(is_secret_name("github_token"));
        assert!(is_secret_name("DB_PASSWORD"));
        assert!(!is_secret_name("PATH"));
        assert!(!is_secret_name("HOME"));
    }

    #[test]
    fn long_output_keeps_head_and_tail() {
        let text = "a".repeat(HEAD_BYTES) + &"b".repeat(10_000) + &"c".repeat(TAIL_BYTES);
        let t = truncate_middle(&text);
        assert!(t.starts_with(&"a".repeat(100)));
        assert!(t.ends_with(&"c".repeat(100)));
        assert!(t.contains("bytes omitted"));
        assert_eq!(truncate_middle("short"), "short");
    }

    #[test]
    fn parses_cargo_and_tsc_lines() {
        let out = "\
   Checking kognit v0.1.0
src/main.rs:12:5: error[E0308]: mismatched types
src/lib.rs:3:1: warning: unused import: `foo`
src/app.ts(7,3): error TS2322: Type 'string' is not assignable to type 'number'.
error: could not compile `kognit` due to 1 previous error
";
        let d = parse_diagnostics(out);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0].file, "src/main.rs");
        assert_eq!((d[0].line, d[0].col), (12, 5));
        assert_eq!(d[0].level, "error");
        assert_eq!(d[0].message, "mismatched types");
        assert_eq!(d[1].level, "warning");
        assert_eq!(d[2].file, "src/app.ts");
        assert!(d[2].message.starts_with("TS2322"));
    }

    #[tokio::test]
    async fn runs_a_command_in_the_root_and_strips_secrets() {
        let root = std::env::temp_dir();
        std::env::set_var("KOGNIT_TEST_SECRET_TOKEN", "hunter2");
        let r = run_shell(
            &root,
            "pwd; echo tok=$KOGNIT_TEST_SECRET_TOKEN; exit 3",
            Duration::from_secs(10),
        )
        .await
        .unwrap();
        assert_eq!(r.exit_code, Some(3));
        assert!(!r.timed_out);
        assert!(
            r.output.contains("tok=\n"),
            "secret was not passed: {}",
            r.output
        );
        assert!(r.output.contains(root.to_str().unwrap()));
    }

    #[tokio::test]
    async fn times_out() {
        let r = run_shell(&std::env::temp_dir(), "sleep 5", Duration::from_millis(200))
            .await
            .unwrap();
        assert!(r.timed_out);
        assert_eq!(r.exit_code, None);
    }
}
