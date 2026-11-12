//! Formatting a document: tidying its layout the way a formatter would.
//!
//! Three sources, tried in this order for a file's ending:
//!
//! 1. The project's own command, from `[format]` in `kognit.toml`
//!    (`rs = "rustfmt --edition 2021"`). A command is a filter: it gets
//!    the text on its standard input and prints the formatted text.
//! 2. A formatter built into Kognit, for JavaScript, TypeScript, JSON and
//!    Markdown (dprint's, compiled in as libraries: nothing to install).
//! 3. The usual formatter for the language, if it is installed: rustfmt,
//!    ruff or black, gofmt, gdformat, taplo, clang-format.
//!
//! The built-in one keeps the choices the file has already made (tabs or
//! spaces and how many, single or double quotes, semicolons or none) and
//! tidies the rest, so formatting an existing file changes what is untidy
//! and not its whole style.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::shell::shell_quote;
use crate::workspace::FormatConfig;

/// What came of formatting a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The formatted text, which differs from what was given.
    Changed(String),
    /// It was formatted already.
    Unchanged,
    /// Nothing formats this kind of file (or the project turned it off).
    NoFormatter,
    /// The formatter could not do it: why, in a line. Usually the text
    /// does not parse yet, which is normal in the middle of an edit.
    Failed(String),
}

/// How long a formatter command may take. Saving waits for it.
const TIME_LIMIT: Duration = Duration::from_secs(5);

/// Format `text`, the content of the file at `path`. `root` is the
/// project folder, whose `kognit.toml` may name formatters.
pub fn format(root: Option<&Path>, path: &Path, text: &str) -> Outcome {
    let ending = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let config = root
        .map(|r| crate::workspace::load_project_config(r).format)
        .unwrap_or_default();
    let result = match config.command_for(&ending) {
        // An empty command switches formatting off for the ending.
        Some("") => return Outcome::NoFormatter,
        // The project's command runs in the project folder, so that it
        // can be written as the project writes its paths.
        Some(command) => {
            let folder = root.or(path.parent()).unwrap_or(Path::new("."));
            run_filter(command, folder, path, text)
        }
        None => match built_in(&ending, path, text, &config) {
            Some(result) => result,
            None => match usual_command(&ending, path, root) {
                // Beside the file, where the formatter looks for the
                // project's settings for it (`rustfmt.toml`).
                Some(command) => {
                    let folder = path.parent().unwrap_or(Path::new("."));
                    run_filter(&command, folder, path, text)
                }
                None => return Outcome::NoFormatter,
            },
        },
    };
    match result {
        Ok(formatted) if formatted == text => Outcome::Unchanged,
        Ok(formatted) => Outcome::Changed(formatted),
        Err(why) => Outcome::Failed(why),
    }
}

impl FormatConfig {
    /// The project's command for files with this ending, if it names one.
    /// A key may list several endings, with or without their dots:
    /// `"js,ts"`, `".rs"`.
    fn command_for(&self, ending: &str) -> Option<&str> {
        self.commands
            .iter()
            .find(|(endings, _)| {
                endings
                    .split(',')
                    .map(|e| e.trim().trim_start_matches('.'))
                    .any(|e| e.eq_ignore_ascii_case(ending))
            })
            .map(|(_, command)| command.trim())
    }
}

/// The choices a file has already made, which the built-in formatter
/// keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Style {
    use_tabs: bool,
    /// Columns per level: 2 or 4.
    indent_width: u8,
    single_quotes: bool,
    /// False for code written with no semicolons at all.
    semicolons: bool,
    line_width: u32,
}

/// The widest a line may be when the project does not say: the common
/// convention, and Prettier's.
const LINE_WIDTH: u32 = 80;

/// Read `text`'s style, with the project's `[format]` settings winning
/// where it gives them.
fn style_of(text: &str, config: &FormatConfig) -> Style {
    let lines: Vec<&str> = text.lines().collect();
    let tabbed = lines.iter().filter(|l| l.starts_with('\t')).count();
    let spaced = lines.iter().filter(|l| l.starts_with("  ")).count();
    // The least indentation in use shows the size of one level.
    let least = lines
        .iter()
        .map(|l| l.len() - l.trim_start_matches(' ').len())
        .filter(|&columns| columns >= 2)
        .min();
    // Comment lines aside, which quote is written more.
    let code = || {
        lines
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.starts_with("//") && !l.starts_with('*') && !l.starts_with("/*"))
    };
    let count = |quote: char| code().map(|l| l.matches(quote).count()).sum::<usize>();
    // Code with no line at all ending in `;` is written without them.
    let with_semicolon = code().filter(|l| l.ends_with(';')).count();
    let statements = code()
        .filter(|l| l.ends_with(')') || l.ends_with('\'') || l.ends_with('"'))
        .count();
    Style {
        use_tabs: tabbed > spaced,
        indent_width: config.indent_width.unwrap_or(match least {
            Some(2) | Some(3) | None => 2,
            Some(_) => 4,
        }),
        single_quotes: match config.quotes.as_deref() {
            Some("single") => true,
            Some("double") => false,
            _ => count('\'') > count('"'),
        },
        semicolons: with_semicolon > 0 || statements < 3,
        line_width: config.line_width.unwrap_or(LINE_WIDTH),
    }
}

/// Format with one of the formatters compiled into Kognit, if `ending` is
/// one of theirs.
fn built_in(
    ending: &str,
    path: &Path,
    text: &str,
    config: &FormatConfig,
) -> Option<Result<String, String>> {
    let style = style_of(text, config);
    // Each returns `None` for "nothing to change"; that is `text` itself.
    let same = || text.to_owned();
    let result = match ending {
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => {
            use dprint_plugin_typescript::configuration as ts;
            let config = ts::ConfigurationBuilder::new()
                .line_width(style.line_width)
                .use_tabs(style.use_tabs)
                .indent_width(style.indent_width)
                .quote_style(if style.single_quotes {
                    ts::QuoteStyle::PreferSingle
                } else {
                    ts::QuoteStyle::PreferDouble
                })
                .semicolons(if style.semicolons {
                    ts::Semicolons::Prefer
                } else {
                    ts::Semicolons::Asi
                })
                .build();
            dprint_plugin_typescript::format_text(dprint_plugin_typescript::FormatTextOptions {
                path,
                extension: None,
                text: text.into(),
                config: &config,
                external_formatter: None,
                arena_pool: None,
            })
            .map(|formatted| formatted.unwrap_or_else(same))
            .map_err(|e| first_line(&e.to_string()))
        }
        "json" | "jsonc" => {
            use dprint_plugin_json::configuration as json;
            let config = json::ConfigurationBuilder::new()
                .line_width(style.line_width)
                .use_tabs(style.use_tabs)
                .indent_width(style.indent_width)
                .build();
            dprint_plugin_json::format_text(path, text, &config)
                .map(|formatted| formatted.unwrap_or_else(same))
                .map_err(|e| first_line(&e.to_string()))
        }
        "md" | "markdown" => {
            use dprint_plugin_markdown::configuration as md;
            // Lines stay broken where the writer broke them (the default).
            let config = md::ConfigurationBuilder::new()
                .line_width(style.line_width)
                .build();
            // Code blocks inside the document are left as they are.
            dprint_plugin_markdown::format_text(text, &config, |_, _, _| Ok(None))
                .map(|formatted| formatted.unwrap_or_else(same))
                .map_err(|e| first_line(&e.to_string()))
        }
        _ => return None,
    };
    Some(result)
}

/// The first line of `text` that says something.
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("it failed without saying why")
        .to_owned()
}

/// The usual formatter's command for this ending, if that formatter is
/// installed.
fn usual_command(ending: &str, path: &Path, root: Option<&Path>) -> Option<String> {
    let command = match ending {
        "rs" if installed("rustfmt") => {
            format!("rustfmt --edition {}", rust_edition(path, root))
        }
        // `{file}` lets the formatter find the project's settings for it.
        "py" | "pyi" if installed("ruff") => "ruff format --stdin-filename {file} -".to_owned(),
        "py" | "pyi" if installed("black") => "black -q -".to_owned(),
        "go" if installed("gofmt") => "gofmt".to_owned(),
        "gd" if installed("gdformat") => "gdformat -".to_owned(),
        "toml" if installed("taplo") => "taplo fmt -".to_owned(),
        "c" | "h" | "cc" | "cpp" | "hpp" if installed("clang-format") => {
            "clang-format --assume-filename={file}".to_owned()
        }
        _ => return None,
    };
    Some(command)
}

/// Whether a program of this name is in one of the `PATH` folders.
pub fn installed(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|folder| folder.join(program).is_file())
}

/// The Rust edition of the crate a file belongs to: the first `edition =
/// "…"` in a `Cargo.toml` going up from the file to the project folder
/// (a crate that takes its edition from the workspace has none of its
/// own, and the workspace's is found further up). rustfmt reading from
/// its input cannot look it up itself, and without it would not know
/// `async`.
fn rust_edition(path: &Path, root: Option<&Path>) -> String {
    let stated = regex::Regex::new(r#"(?m)^\s*edition\s*=\s*"(\d{4})""#).expect("valid regex");
    let mut folder = path.parent();
    while let Some(dir) = folder {
        if let Ok(manifest) = std::fs::read_to_string(dir.join("Cargo.toml")) {
            if let Some(found) = stated.captures(&manifest) {
                return found[1].to_owned();
            }
        }
        if Some(dir) == root {
            break;
        }
        folder = dir.parent();
    }
    "2021".to_owned()
}

/// Run a formatter command as a filter: `text` in, the formatted text
/// out. `{file}` in the command stands for the file's path. The error is
/// one line for the status bar.
fn run_filter(command: &str, folder: &Path, path: &Path, text: &str) -> Result<String, String> {
    let command = command.replace("{file}", &shell_quote(&path.to_string_lossy()));
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(&command)
        .current_dir(folder)
        // As for every command Kognit runs: no secrets in its environment.
        .env_clear()
        .envs(std::env::vars().filter(|(name, _)| !crate::shell::is_secret_name(name)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start `{command}`: {e}"))?;
    // Writing and reading happen on threads of their own: a formatter
    // that prints while it still reads would otherwise wait for Kognit to
    // read while Kognit waits for it to finish reading.
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let input = text.to_owned();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
        // Dropping `stdin` here closes it: the formatter sees the end.
    });
    let read_all = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    };
    let stdout = read_all(Box::new(child.stdout.take().expect("stdout was piped")));
    let stderr = read_all(Box::new(child.stderr.take().expect("stderr was piped")));
    // Wait, but not for ever: saving waits with us.
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > TIME_LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "`{command}` took more than {} seconds",
                    TIME_LIMIT.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let _ = writer.join();
    let printed = stdout.join().unwrap_or_default();
    let complained = String::from_utf8_lossy(&stderr.join().unwrap_or_default()).into_owned();
    if !status.success() {
        let why = first_line(&complained);
        return Err(match status.code() {
            Some(code) => format!("{why} (exit code {code})"),
            None => why,
        });
    }
    let formatted =
        String::from_utf8(printed).map_err(|_| "it printed something that is not text")?;
    // A command that formats the file where it lies and prints nothing
    // is not a filter. Taking its silence for the result would empty the
    // document.
    if formatted.trim().is_empty() && !text.trim().is_empty() {
        return Err(format!(
            "`{command}` printed nothing: a formatter command must print the formatted text"
        ));
    }
    Ok(formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(toml: &str) -> FormatConfig {
        #[derive(serde::Deserialize)]
        struct File {
            format: FormatConfig,
        }
        toml::from_str::<File>(toml).unwrap().format
    }

    #[test]
    fn the_projects_command_is_found_by_the_files_ending() {
        let config = config(
            "[format]\nrs = \"rustfmt\"\n\"js, .ts\" = \"prettier --stdin-filepath {file}\"\n\
             md = \"\"\nline_width = 100\n",
        );
        assert_eq!(config.command_for("rs"), Some("rustfmt"));
        assert_eq!(
            config.command_for("ts"),
            Some("prettier --stdin-filepath {file}")
        );
        assert_eq!(config.command_for("md"), Some(""));
        assert_eq!(config.command_for("py"), None);
        // A setting is not an ending.
        assert_eq!(config.line_width, Some(100));
        assert_eq!(config.command_for("line_width"), None);
    }

    #[test]
    fn a_command_is_a_filter_and_its_failures_are_said() {
        let here = std::env::temp_dir();
        let file = Path::new("/work/a b.txt");
        // Text in, text out.
        assert_eq!(
            run_filter("tr a-z A-Z", &here, file, "hello\n").unwrap(),
            "HELLO\n"
        );
        // `{file}` is the path, quoted for the shell.
        assert_eq!(
            run_filter("cat >/dev/null; echo {file}", &here, file, "x").unwrap(),
            "/work/a b.txt\n"
        );
        // A failure says the first line the command complained with.
        let failed = run_filter("echo 'line 3: no' >&2; exit 2", &here, file, "x").unwrap_err();
        assert_eq!(failed, "line 3: no (exit code 2)");
        // Printing nothing is not "the formatted text is empty".
        let silent = run_filter("cat >/dev/null", &here, file, "x").unwrap_err();
        assert!(silent.contains("printed nothing"), "{silent}");
        // More text than a pipe holds at once goes through whole.
        let long = "a line of text\n".repeat(20_000);
        assert_eq!(run_filter("cat", &here, file, &long).unwrap(), long);
    }

    #[test]
    fn the_built_in_formatter_keeps_the_files_own_style() {
        let none = FormatConfig::default();
        // Two spaces, single quotes, no semicolons: all kept.
        let loose =
            "const a = {x:1,\n  y:'two'}\nfunction f( b ){\n  return b+1\n}\nf(a)\nf(a)\nf(a)\n";
        let Outcome::Changed(tidy) = format(None, Path::new("a.js"), loose) else {
            panic!("not formatted");
        };
        assert_eq!(
            tidy,
            "const a = { x: 1, y: 'two' }\nfunction f(b) {\n  return b + 1\n}\nf(a)\nf(a)\nf(a)\n"
        );
        // Formatted text is left alone.
        assert_eq!(format(None, Path::new("a.js"), &tidy), Outcome::Unchanged);
        // Four spaces, double quotes, semicolons: kept as well.
        let other = "function g(){\n    return \"x\";\n}\n";
        let style = style_of(other, &none);
        assert_eq!(
            (style.indent_width, style.single_quotes, style.semicolons),
            (4, false, true)
        );
        let Outcome::Changed(tidy) = format(None, Path::new("a.ts"), other) else {
            panic!("not formatted");
        };
        assert_eq!(tidy, "function g() {\n    return \"x\";\n}\n");
        // Tabs stay tabs.
        assert!(style_of("if (a) {\n\tb();\n}\n", &none).use_tabs);
        // The project's settings win over what the file shows.
        let set = config("[format]\nindent_width = 4\nquotes = \"double\"\nline_width = 100\n");
        let style = style_of(loose, &set);
        assert_eq!(
            (style.indent_width, style.single_quotes, style.line_width),
            (4, false, 100)
        );
    }

    #[test]
    fn json_and_markdown_are_formatted_and_broken_text_is_reported() {
        let json = "{\"a\":1,\n    \"b\":[1,2]}\n";
        assert_eq!(
            format(None, Path::new("a.json"), json),
            Outcome::Changed("{ \"a\": 1, \"b\": [1, 2] }\n".to_owned())
        );
        let md = "Title\n=====\n\n* one\n* two\n";
        let Outcome::Changed(tidy) = format(None, Path::new("a.md"), md) else {
            panic!("not formatted");
        };
        assert!(tidy.starts_with("# Title\n"), "{tidy}");
        // Text that does not parse is a failure with a reason, not a crash
        // and not a change.
        let broken = format(None, Path::new("a.js"), "function (\n");
        assert!(
            matches!(broken, Outcome::Failed(ref why) if !why.is_empty()),
            "{broken:?}"
        );
        // A kind of file nothing formats.
        assert_eq!(
            format(None, Path::new("a.xyz"), "text"),
            Outcome::NoFormatter
        );
    }

    #[test]
    fn a_project_can_name_a_command_or_switch_formatting_off() {
        let dir = std::env::temp_dir().join(format!("kognit-format-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crates/a")).unwrap();
        std::fs::write(
            dir.join("kognit.toml"),
            "[format]\ntxt = \"tr a-z A-Z\"\njson = \"\"\n",
        )
        .unwrap();
        assert_eq!(
            format(Some(&dir), &dir.join("a.txt"), "shout\n"),
            Outcome::Changed("SHOUT\n".to_owned())
        );
        // Switched off, though Kognit has a formatter for it built in.
        assert_eq!(
            format(Some(&dir), &dir.join("a.json"), "{\"a\":1}"),
            Outcome::NoFormatter
        );
        // A crate's edition, from its own manifest or the workspace's.
        std::fs::write(
            dir.join("Cargo.toml"),
            "[workspace.package]\nedition = \"2024\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/a/Cargo.toml"),
            "[package]\nedition.workspace = true\n",
        )
        .unwrap();
        let file = dir.join("crates/a/src/lib.rs");
        assert_eq!(rust_edition(&file, Some(&dir)), "2024");
        std::fs::write(
            dir.join("crates/a/Cargo.toml"),
            "[package]\nedition = \"2018\"\n",
        )
        .unwrap();
        assert_eq!(rust_edition(&file, Some(&dir)), "2018");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
