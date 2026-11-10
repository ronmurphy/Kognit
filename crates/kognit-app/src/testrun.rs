//! Running a project's tests, whatever it is written in.
//!
//! Two things are worked out here. First, the command: the project's own
//! (`[test]` in `kognit.toml`) or, failing that, the usual one for what
//! the folder holds (Cargo, Go, a `package.json` test script, pytest).
//! Second, what the output says: Cargo's is read exactly (`shell.rs`);
//! anything else is read by the marks test runners share, so that the
//! failing tests and the line that sums the run up reach the agent, and
//! the Problems tab, without the whole log.

use std::path::Path;

use crate::shell::{shell_quote, Diagnostic};

/// How to run a project's tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestPlan {
    /// Where the plan comes from, for messages: "kognit.toml", "Cargo"…
    pub source: &'static str,
    /// The command that runs every test.
    pub command: String,
    /// The command that runs some of them, with `{filter}` where the name
    /// to match goes. `None` when no way to narrow the run is known.
    pub filter: Option<String>,
    /// Cargo's own tests: its output has a reader of its own, and its
    /// command is built with the filter and the crate (`shell.rs`).
    pub cargo: bool,
    /// How long a run may take, in seconds: [`DEFAULT_TIMEOUT`] unless
    /// the project's `[test] timeout_secs` says otherwise.
    pub timeout_secs: u64,
    /// The project's `[test] watch`: regular expressions for lines of the
    /// output that are always reported.
    pub watch: Vec<String>,
    /// The project's `[test] show`: regular expressions for lines that
    /// belong in the summary of every run, good or bad.
    pub show: Vec<String>,
}

/// How long a test run gets when nobody says, and the most it can be
/// given (by the project's `[test] timeout_secs`, or by the agent for one
/// run): ten minutes, and an hour.
pub const DEFAULT_TIMEOUT: u64 = 600;
pub const MAX_TIMEOUT: u64 = 3600;

/// What stands in a filter command for the name to match.
const PLACEHOLDER: &str = "{filter}";

/// The plan for the project in `root`, or `None` if Kognit cannot tell how
/// its tests are run.
pub fn plan(root: &Path) -> Option<TestPlan> {
    // A project that names its own command wins: a Godot or Python project
    // has no Cargo.toml, and a Rust one may want `cargo nextest`.
    let own = crate::workspace::load_project_config(root).test;
    // The project's time limit holds for the usual commands too.
    let timeout_secs = own
        .timeout_secs
        .unwrap_or(DEFAULT_TIMEOUT)
        .clamp(1, MAX_TIMEOUT);
    let (watch, show) = (own.watch, own.show);
    if let Some(command) = own.command.filter(|c| !c.trim().is_empty()) {
        return Some(TestPlan {
            source: "kognit.toml",
            command,
            // A filter command without the placeholder would run everything
            // and call it a subset: leave it out.
            filter: own.filter.filter(|f| f.contains(PLACEHOLDER)),
            cargo: false,
            timeout_secs,
            watch: watch.clone(),
            show: show.clone(),
        });
    }
    let has = |name: &str| root.join(name).exists();
    if has("Cargo.toml") {
        return Some(TestPlan {
            source: "Cargo",
            command: crate::shell::cargo_test_command(None, None),
            filter: None, // built by `cargo_test_command` instead
            cargo: true,
            timeout_secs,
            watch: watch.clone(),
            show: show.clone(),
        });
    }
    if has("go.mod") {
        return Some(TestPlan {
            source: "Go",
            command: "go test ./...".to_owned(),
            filter: Some(format!("go test ./... -run {PLACEHOLDER}")),
            cargo: false,
            timeout_secs,
            watch: watch.clone(),
            show: show.clone(),
        });
    }
    if has_test_script(root) {
        // The program that installed the packages runs the script.
        let (runner, filter) = if has("pnpm-lock.yaml") {
            ("pnpm test", format!("pnpm test {PLACEHOLDER}"))
        } else if has("yarn.lock") {
            ("yarn test", format!("yarn test {PLACEHOLDER}"))
        } else {
            // npm hands on only what follows `--`.
            ("npm test", format!("npm test -- {PLACEHOLDER}"))
        };
        return Some(TestPlan {
            source: "package.json",
            command: runner.to_owned(),
            filter: Some(filter),
            cargo: false,
            timeout_secs,
            watch: watch.clone(),
            show: show.clone(),
        });
    }
    if uses_pytest(root) {
        return Some(TestPlan {
            source: "pytest",
            command: "python3 -m pytest -q".to_owned(),
            filter: Some(format!("python3 -m pytest -q -k {PLACEHOLDER}")),
            cargo: false,
            timeout_secs,
            watch: watch.clone(),
            show: show.clone(),
        });
    }
    None
}

/// Whether `package.json` has a test script that is a real one (`npm
/// init` writes one that only says there are no tests).
fn has_test_script(root: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(root.join("package.json")) else {
        return false;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    json["scripts"]["test"]
        .as_str()
        .is_some_and(|script| !script.trim().is_empty() && !script.contains("no test specified"))
}

/// Whether the project's Python tests are pytest's: it has pytest's
/// settings, or a `tests` folder of `test_*.py` files.
fn uses_pytest(root: &Path) -> bool {
    let says = |name: &str, what: &str| {
        std::fs::read_to_string(root.join(name)).is_ok_and(|text| text.contains(what))
    };
    if root.join("pytest.ini").exists()
        || root.join("conftest.py").exists()
        || says("pyproject.toml", "[tool.pytest")
        || says("tox.ini", "[pytest]")
        || says("setup.cfg", "[tool:pytest]")
    {
        return true;
    }
    let Ok(tests) = std::fs::read_dir(root.join("tests")) else {
        return false;
    };
    tests.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with("test_") && name.ends_with(".py")
    })
}

/// The command for this run: every test, or those matching `filter`.
/// `package` narrows a Cargo workspace to one crate. The error is a
/// sentence for the agent.
pub fn command_for(
    plan: &TestPlan,
    filter: Option<&str>,
    package: Option<&str>,
) -> Result<String, String> {
    if plan.cargo {
        return Ok(crate::shell::cargo_test_command(filter, package));
    }
    if package.is_some() {
        return Err(format!(
            "`package` is for Cargo workspaces; this project's tests are run with `{}` \
             (from {}).",
            plan.command, plan.source
        ));
    }
    match (filter, &plan.filter) {
        (None, _) => Ok(plan.command.clone()),
        // Quoted, so that a name with spaces or a `;` in it stays one word
        // for the shell.
        (Some(filter), Some(template)) => Ok(template.replace(PLACEHOLDER, &shell_quote(filter))),
        (Some(_), None) => Err(format!(
            "No way to run only some of this project's tests is known: `{}` (from {}) \
             takes no filter. Give kognit.toml a `filter` under `[test]`, a command with \
             {PLACEHOLDER} where the name goes (e.g. `filter = \"pytest -q -k {PLACEHOLDER}\"`), \
             run all the tests, or use run_command.",
            plan.command, plan.source
        )),
    }
}

/// One failing test, as far as it could be read from the output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub name: String,
    /// The file, line and column the failure points at, when the output
    /// said (column 0 when it gave none).
    pub place: Option<(String, usize, usize)>,
    /// What went wrong, as the runner put it; may be empty.
    pub message: String,
}

/// What could be read from a test run that is not Cargo's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The lines that sum the run up ("2 failed, 5 passed in 0.12s").
    pub summary: Vec<String>,
    pub failures: Vec<Failed>,
    /// The lines the project asked to be shown whatever else is: see
    /// [`Outcome::watching`].
    pub notes: Vec<String>,
}

impl Outcome {
    /// The same, with the lines of `output` that match any of the
    /// project's `watch` expressions kept as notes. A project's runner may
    /// say that something is wrong in words no other runner uses (a part
    /// of the suite that died, a check of its own); the project names
    /// those lines, and they are then never lost in a long log. An
    /// expression that cannot be read is passed over, with a line in
    /// Kognit's log.
    pub fn watching(mut self, watch: &[String], output: &str) -> Outcome {
        self.notes = lines_matching(watch, output, "watch");
        self
    }

    /// The same, with the lines of `output` that match any of the
    /// project's `show` expressions added to the summary. These are the
    /// lines someone reads on a good run as much as on a bad one ("player
    /// files untouched: yes"): part of how the run went, not a problem.
    pub fn showing(mut self, show: &[String], output: &str) -> Outcome {
        for line in lines_matching(show, output, "show") {
            // The summary may have it already, as a line that counts.
            if !self.summary.contains(&line) {
                self.summary.push(line);
            }
        }
        self
    }

    /// The same, with the files named from the project folder where a
    /// runner gave their full path (`/home/…/project/src/x.test.js`).
    pub fn under(mut self, root: &Path) -> Outcome {
        for failed in &mut self.failures {
            if let Some((file, _, _)) = &mut failed.place {
                if let Ok(inside) = Path::new(file.as_str()).strip_prefix(root) {
                    *file = inside.to_string_lossy().into_owned();
                }
            }
        }
        self
    }
}

/// The lines of `output` (as a terminal would show it) that match any of
/// `patterns`, a project's regular expressions from the `[test]` key
/// `key`. One that cannot be read is passed over, with a line in Kognit's
/// log.
fn lines_matching(patterns: &[String], output: &str, key: &str) -> Vec<String> {
    let wanted: Vec<regex::Regex> = patterns
        .iter()
        .filter_map(|pattern| match regex::Regex::new(pattern) {
            Ok(wanted) => Some(wanted),
            Err(e) => {
                tracing::warn!("kognit.toml [test] {key} `{pattern}`: {e}");
                None
            }
        })
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    as_shown(output)
        .lines()
        .filter(|line| wanted.iter().any(|w| w.is_match(line)))
        .map(|line| line.trim().to_owned())
        .collect()
}

/// Build a regular expression that is known to be valid.
fn re(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("valid regex")
}

/// `text` as a terminal would leave it on the screen: without the escape
/// codes for colour, and with only the last writing of a line that was
/// written over in place (a progress line: `3 done\r4 done\r5 done`).
fn as_shown(text: &str) -> String {
    let plain = re(r"\x1b\[[0-9;]*[A-Za-z]").replace_all(text, "");
    let shown: Vec<&str> = plain
        .lines()
        // After the last carriage return; one at the very end rewrites
        // nothing.
        .map(|line| line.trim_end_matches('\r'))
        .map(|line| line.rsplit('\r').next().unwrap_or(line))
        .collect();
    shown.join("\n")
}

/// Read a test run's output by the marks the common runners leave:
/// pytest's `FAILED file::test - why`, Jest's `● test`, Vitest's and many
/// home-made runners' `FAIL name` (also behind a label, `shard 3: FAIL
/// name`), Go's `--- FAIL: Test`, TAP's `not ok`.
/// A reader of text, like the code map: a runner it has never seen may
/// still be understood, and one it has may print something it misses,
/// which is why the report falls back on the end of the log.
pub fn read_output(output: &str) -> Outcome {
    let text = as_shown(output);
    let lines: Vec<&str> = text.lines().collect();
    let mut failures: Vec<Failed> = Vec::new();
    // Jest tells each failure twice, as `✕ name` in the list and as a
    // `● name` block with the reason. Where there are blocks, they are
    // the ones kept.
    let jest_blocks = lines.iter().any(|l| l.trim_start().starts_with("● "));

    let pytest = re(r"^(?:FAILED|ERROR) (\S+::\S+)(?: - (.*))?$");
    let jest = re(r"^\s*● (.+)$");
    // A runner that gathers several logs says whose line it is first:
    // `shard 3: FAIL  name   why`, `bosses: FAIL  name`.
    let marked = re(r"^\s*(?:(\w[\w .#-]{0,23}):\s+)?(?:FAIL|FAILED|✕|✗|✖|×)\s+(.+)$");
    // `(0.59ms)`, `(3 ms)`: how long a test took, after its name.
    let took = re(r"\s*\(\d+(?:\.\d+)?\s*m?s\)$");
    // A line about some other test, or the run as a whole: where one
    // failure's lines end.
    let other = re(r"^\s*(?:\w[\w .#-]{0,23}:\s+)?(?:FAIL|FAILED|PASS|ok|✕|✗|✖|×|✔|✓|ℹ)\s");
    let go = re(r"^\s*--- FAIL: (\S+)");
    let tap = re(r"^not ok\b\s*\d*\s*-?\s*(.*)$");
    for (i, line) in lines.iter().enumerate() {
        // The lines after this one, up to the next failure's mark: where
        // its reason and its place are looked for.
        let rest = || lines[i + 1..].iter().copied();
        if let Some(found) = pytest.captures(line) {
            let name = found[1].to_owned();
            failures.push(Failed {
                place: pytest_place(&lines, &name),
                message: found.get(2).map_or("", |m| m.as_str()).to_owned(),
                name,
            });
        } else if let Some(found) = jest.captures(line) {
            let block: Vec<&str> = rest().take_while(|l| !jest.is_match(l)).take(60).collect();
            failures.push(Failed {
                name: found[1].trim().to_owned(),
                place: block.iter().find_map(|l| stack_place(l)),
                message: first_words(&block),
            });
        } else if let Some(found) = go.captures(line) {
            // The next line is `    file_test.go:8: got 3, want 4`.
            let said = rest().next().and_then(go_line);
            failures.push(Failed {
                name: found[1].to_owned(),
                message: said.as_ref().map_or("", |(_, why)| why).to_owned(),
                place: said.map(|(place, _)| place),
            });
        } else if let Some(found) = tap.captures(line) {
            failures.push(Failed {
                name: found[1].trim().to_owned(),
                place: None,
                message: String::new(),
            });
        } else if let Some(found) = marked.captures(line) {
            if jest_blocks {
                continue;
            }
            // `FAIL  name   why`: two spaces or more part the name from
            // the reason. `FAIL src/sum.test.js` alone names a file whose
            // tests are listed one by one elsewhere.
            let said = took.replace(found[2].trim(), "");
            let (name, why) = match said.split_once("  ") {
                Some((name, why)) => (name.trim(), why.trim()),
                None => (said.as_ref(), ""),
            };
            let is_file_only = !name.contains(' ') && name.contains(['/', '\\']);
            // `✖ failing tests:` heads a list; it is not a test.
            if name.is_empty() || name.ends_with(':') || is_file_only || is_summary(&said) {
                continue;
            }
            let block: Vec<&str> = rest().take_while(|l| !other.is_match(l)).take(30).collect();
            failures.push(Failed {
                // With whose line it was, when the runner said.
                name: match found.get(1) {
                    Some(label) => format!("{name} ({})", label.as_str().trim()),
                    None => name.to_owned(),
                },
                place: block.iter().find_map(|l| stack_place(l)),
                message: if why.is_empty() {
                    first_words(&block)
                } else {
                    why.to_owned()
                },
            });
        }
    }
    // A runner may tell a failure twice, once in its list of tests and
    // once with the reason: keep one, the telling that says where.
    let mut told: Vec<Failed> = Vec::new();
    for failed in failures {
        match told.iter_mut().find(|t| t.name == failed.name) {
            Some(first) if first.place.is_none() && failed.place.is_some() => *first = failed,
            Some(_) => {}
            None => told.push(failed),
        }
    }
    let failures = told;

    // The last few lines that count something up.
    let mut summary: Vec<String> = lines
        .iter()
        .filter(|l| is_summary(l))
        // pytest frames its line with `=====`; Node's runner starts its
        // lines with a mark.
        .map(|l| {
            l.trim()
                .trim_matches('=')
                .trim_start_matches('ℹ')
                .trim()
                .to_owned()
        })
        .collect();
    let keep = summary.len().saturating_sub(4);
    summary.drain(..keep);
    Outcome {
        summary,
        failures,
        notes: Vec::new(),
    }
}

/// Whether a line sums a run up: it counts tests by how they ended.
fn is_summary(line: &str) -> bool {
    let counts = re(
        r"(?i)\b\d+\s+(passed|passing|failed|failing|failures?|skipped|pending|errors?|ignored|tests?)\b",
    );
    // Node's own runner puts the word first: `ℹ pass 1`, `ℹ fail 1`.
    let node = re(r"^ℹ (tests|pass|fail|skipped) \d+$");
    counts.is_match(line) || node.is_match(line.trim())
}

/// The first line or two of a failure's block that say something, as its
/// reason.
fn first_words(block: &[&str]) -> String {
    let said: Vec<&str> = block
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with("at ") && !l.starts_with('❯'))
        .take(2)
        .collect();
    said.join(" ")
}

/// The place a JavaScript stack line points at: `at fn (src/x.test.js:5:21)`
/// or Vitest's `❯ src/x.test.ts:5:18`. Lines inside `node_modules` are the
/// runner's own and are passed over.
fn stack_place(line: &str) -> Option<(String, usize, usize)> {
    let line = line.trim();
    let is_frame = line.starts_with("at ") || line.starts_with('❯');
    // The runner's own lines, and Node's (`node:internal/…`), are not
    // where the test failed.
    if !is_frame || line.contains("node_modules") || line.contains("(node:") {
        return None;
    }
    let found = re(r"([^\s()]+):(\d+):(\d+)\)?$").captures(line)?;
    let file = found[1].trim_start_matches("file://").to_owned();
    Some((file, found[2].parse().ok()?, found[3].parse().ok()?))
}

/// Go's line under a failing test: `    math_test.go:8: got 3, want 4`, as
/// its place and its message.
fn go_line(line: &str) -> Option<((String, usize, usize), String)> {
    let found = re(r"^\s+(\S+\.go):(\d+): (.*)$").captures(line)?;
    let place = (found[1].to_owned(), found[2].parse().ok()?, 0);
    Some((place, found[3].to_owned()))
}

/// Where pytest says the test `name` (`tests/test_x.py::TestA::test_b`)
/// failed. Its report has a section per failure, headed `____ TestA.test_b
/// ____`, whose last `file:line: Error` line is the test's own. Without
/// one, the test's file with no line.
fn pytest_place(lines: &[&str], name: &str) -> Option<(String, usize, usize)> {
    let (file, test) = name.split_once("::")?;
    let heading = test.replace("::", ".");
    let is_heading = |l: &str| l.starts_with("___") && l.trim_matches(['_', ' ']) == heading;
    let start = lines.iter().position(|l| is_heading(l));
    let located = re(r"^(\S+\.py):(\d+): ");
    let line = start.and_then(|start| {
        lines[start + 1..]
            .iter()
            // The section ends at the next heading.
            .take_while(|l| !l.starts_with("___") && !l.starts_with("==="))
            .filter_map(|l| located.captures(l))
            .filter(|found| &found[1] == file)
            .filter_map(|found| found[2].parse::<usize>().ok())
            .last()
    });
    Some((file.to_owned(), line.unwrap_or(1), 0))
}

/// The failing tests as rows for the Problems tab, each at the place its
/// failure points at. One with no place has an empty file name: the row
/// says what failed, and has no link.
pub fn problems(outcome: &Outcome) -> Vec<Diagnostic> {
    // The lines the project watches for come first: they are about the
    // run as a whole.
    let noted = outcome.notes.iter().map(|note| Diagnostic {
        file: String::new(),
        line: 0,
        col: 0,
        level: "error".to_owned(),
        message: note.clone(),
    });
    let failed = outcome.failures.iter().map(|failed| {
        let (file, line, col) = failed.place.clone().unwrap_or_default();
        let why = failed.message.lines().next().unwrap_or("").trim();
        Diagnostic {
            file,
            line,
            col,
            level: "error".to_owned(),
            message: if why.is_empty() {
                format!("test {}: failed", failed.name)
            } else {
                format!("test {}: {why}", failed.name)
            },
        }
    });
    noted.chain(failed).collect()
}

/// Cargo's failing tests as rows for the Problems tab, each at the line
/// that panicked.
pub fn cargo_problems(report: &crate::shell::TestReport) -> Vec<Diagnostic> {
    report
        .failures
        .iter()
        .map(|f| {
            // `src/lib.rs:12:9`, read from the right: a path may hold a `:`.
            let (file, line, col) = f
                .location
                .as_deref()
                .and_then(|l| {
                    let mut it = l.rsplitn(3, ':');
                    let col = it.next()?.parse().ok()?;
                    let line = it.next()?.parse().ok()?;
                    Some((it.next()?.to_owned(), line, col))
                })
                .unwrap_or_default();
            Diagnostic {
                file,
                line,
                col,
                level: "error".into(),
                message: format!(
                    "test {}: {}",
                    f.name,
                    f.message.lines().next().unwrap_or("failed")
                ),
            }
        })
        .collect()
}

/// What a finished test run means for the Problems tab, whichever runner
/// printed `output`: the rows, and a few words on how it went ("229
/// passed, 0 failed"; empty if the output did not say).
pub fn for_problems(
    root: &Path,
    output: &str,
    watch: &[String],
    show: &[String],
) -> (Vec<Diagnostic>, String) {
    let cargo = crate::shell::parse_cargo_test(output);
    if !cargo.is_empty() {
        let went = format!(
            "{} passed, {} failed, {} ignored",
            cargo.passed, cargo.failed, cargo.ignored
        );
        return (cargo_problems(&cargo), went);
    }
    let outcome = read_output(output)
        .watching(watch, output)
        .showing(show, output)
        .under(root);
    let mut rows = problems(&outcome);
    // Whatever else reads as an error: the tests did not build, say.
    rows.extend(crate::shell::parse_diagnostics(output));
    (rows, outcome.summary.join(", "))
}

/// How many failing tests a report lists, and how much of the log's end it
/// shows when no failing test could be read.
const MAX_FAILURES: usize = 30;
const MAX_NOTES: usize = 60;
const TAIL_LINES: usize = 40;
/// How much of the end a failed run shows beside its failing tests.
const CLOSING_LINES: usize = 12;

/// The report for the agent: the command, how it ended, the lines that
/// sum it up, the lines the project watches for, and each failing test
/// with its place and reason (`filter` is the plan's command for running
/// only some, shown as the way to run one again). When the
/// run failed and no failing test could be read, the end of the log, so
/// that what happened is seen either way.
pub fn report(
    command: &str,
    status: &str,
    succeeded: bool,
    outcome: &Outcome,
    output: &str,
    filter: Option<&str>,
) -> String {
    let mut out = vec![format!("$ {command}"), format!("[{status}]")];
    out.extend(outcome.summary.iter().cloned());
    if !outcome.notes.is_empty() {
        out.push(String::new());
        out.push("Lines this project asks to be shown (kognit.toml [test] watch):".to_owned());
        out.extend(outcome.notes.iter().take(MAX_NOTES).cloned());
        if outcome.notes.len() > MAX_NOTES {
            out.push(format!("... and {} more", outcome.notes.len() - MAX_NOTES));
        }
    }
    if !outcome.failures.is_empty() {
        out.push(String::new());
        out.push("Failing tests:".to_owned());
        for failed in outcome.failures.iter().take(MAX_FAILURES) {
            let at = match &failed.place {
                Some((file, line, _)) => format!(" at {file}:{line}"),
                None => String::new(),
            };
            out.push(format!("- {}{at}", failed.name));
            if !failed.message.is_empty() {
                out.push(format!("    {}", failed.message));
            }
        }
        if outcome.failures.len() > MAX_FAILURES {
            out.push(format!(
                "... and {} more failing tests",
                outcome.failures.len() - MAX_FAILURES
            ));
        }
        if let Some(filter) = filter {
            // What a filter is (a test's name, a function's, a pattern)
            // is the runner's business: show where it goes.
            out.push(String::new());
            out.push(format!(
                "Rerun some with run_tests and a `filter`; it goes into `{filter}`."
            ));
        }
    }
    let clean = as_shown(output);
    let lines: Vec<&str> = clean.lines().collect();
    let tail = |count: usize| lines[lines.len().saturating_sub(count)..].join("\n");
    if !outcome.failures.is_empty() {
        // A runner's closing lines may say more than the failing tests
        // do (a suite's own checks, which part of it broke): a failed
        // run always shows them.
        if !succeeded {
            out.push(String::new());
            out.push("Last lines of the output:".to_owned());
            out.push(tail(CLOSING_LINES));
        }
        return out.join("\n");
    }
    if !succeeded {
        out.push(String::new());
        out.push(
            "The run failed, and no failing test could be read from its output (a build \
             error, a crash, or a runner Kognit does not know). Last lines of the output:"
                .to_owned(),
        );
        out.push(tail(TAIL_LINES));
    } else if outcome.summary.is_empty() {
        // It passed and counted nothing Kognit could read: the last lines
        // usually say how it went.
        out.push("Last lines of the output:".to_owned());
        out.push(tail(8));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kognit-testrun-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_projects_own_command_comes_first_then_what_the_folder_holds() {
        let dir = temp_dir("plan");
        assert_eq!(plan(&dir), None);
        // pytest, by its folder of tests.
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("tests/test_a.py"), "def test_a(): pass\n").unwrap();
        let found = plan(&dir).unwrap();
        assert_eq!(
            (found.source, found.command.as_str()),
            ("pytest", "python3 -m pytest -q")
        );
        // A real test script in package.json comes before it; the one
        // `npm init` writes does not count.
        let init = r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#;
        std::fs::write(dir.join("package.json"), init).unwrap();
        assert_eq!(plan(&dir).unwrap().source, "pytest");
        std::fs::write(
            dir.join("package.json"),
            r#"{"scripts": {"test": "vitest run"}}"#,
        )
        .unwrap();
        let found = plan(&dir).unwrap();
        assert_eq!(
            (found.command.as_str(), found.filter.as_deref()),
            ("npm test", Some("npm test -- {filter}"))
        );
        std::fs::write(dir.join("pnpm-lock.yaml"), "").unwrap();
        assert_eq!(plan(&dir).unwrap().command, "pnpm test");
        // Cargo before those, and kognit.toml before everything.
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        assert!(plan(&dir).unwrap().cargo);
        std::fs::write(
            dir.join("kognit.toml"),
            "[test]\ncommand = \"godot --headless -s tests/run_tests.gd\"\n",
        )
        .unwrap();
        let own = plan(&dir).unwrap();
        assert_eq!(own.source, "kognit.toml");
        assert_eq!(own.command, "godot --headless -s tests/run_tests.gd");
        assert_eq!(own.filter, None);
        assert!(!own.cargo);
        // The personal file adds the way to run one, key by key.
        std::fs::create_dir_all(dir.join(".kognit")).unwrap();
        std::fs::write(
            dir.join(".kognit/kognit.toml"),
            "[test]\nfilter = \"godot --headless -s tools/run_one_test.gd -- {filter}\"\n",
        )
        .unwrap();
        let own = plan(&dir).unwrap();
        assert_eq!(own.command, "godot --headless -s tests/run_tests.gd");
        assert!(own.filter.is_some());
        // Ten minutes unless the project says its suite needs longer (an
        // hour at most).
        assert_eq!(own.timeout_secs, DEFAULT_TIMEOUT);
        std::fs::write(
            dir.join(".kognit/kognit.toml"),
            "[test]\ntimeout_secs = 1200\n",
        )
        .unwrap();
        assert_eq!(plan(&dir).unwrap().timeout_secs, 1200);
        std::fs::write(
            dir.join(".kognit/kognit.toml"),
            "[test]\ntimeout_secs = 999999\n",
        )
        .unwrap();
        assert_eq!(plan(&dir).unwrap().timeout_secs, MAX_TIMEOUT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_filter_goes_where_the_plan_says_quoted() {
        let own = TestPlan {
            source: "kognit.toml",
            command: "pytest -q".to_owned(),
            filter: Some("pytest -q -k {filter}".to_owned()),
            cargo: false,
            timeout_secs: DEFAULT_TIMEOUT,
            watch: Vec::new(),
            show: Vec::new(),
        };
        assert_eq!(command_for(&own, None, None).unwrap(), "pytest -q");
        assert_eq!(
            command_for(&own, Some("adds; rm -rf /"), None).unwrap(),
            "pytest -q -k 'adds; rm -rf /'"
        );
        assert!(command_for(&own, None, Some("core"))
            .unwrap_err()
            .contains("for Cargo workspaces"));
        let plain = TestPlan {
            filter: None,
            ..own.clone()
        };
        let refused = command_for(&plain, Some("adds"), None).unwrap_err();
        assert!(refused.contains("takes no filter"), "{refused}");
        let cargo = TestPlan {
            cargo: true,
            ..plain
        };
        assert_eq!(
            command_for(&cargo, Some("tests::a"), Some("core")).unwrap(),
            "cargo test -p core --no-fail-fast -- 'tests::a'"
        );
    }

    #[test]
    fn pytest_output_gives_the_failing_tests_and_their_lines() {
        let output = "\
F.E                                                                      [100%]
=================================== FAILURES ===================================
___________________________________ test_add ___________________________________

    def test_add():
>       assert add(1, 2) == 4
E       assert 3 == 4

tests/test_math.py:5: AssertionError
______________________________ TestIo.test_read ________________________________

self = <tests.test_io.TestIo object at 0x1>

    def test_read(self):
>       open('nope')
E       FileNotFoundError: [Errno 2] No such file or directory: 'nope'

tests/test_io.py:9: FileNotFoundError
=========================== short test summary info ============================
FAILED tests/test_math.py::test_add - assert 3 == 4
FAILED tests/test_io.py::TestIo::test_read - FileNotFoundError: [Errno 2] No such file
========================= 2 failed, 1 passed in 0.03s ==========================
";
        let outcome = read_output(output);
        assert_eq!(outcome.summary, ["2 failed, 1 passed in 0.03s"]);
        assert_eq!(
            outcome.failures,
            [
                Failed {
                    name: "tests/test_math.py::test_add".to_owned(),
                    place: Some(("tests/test_math.py".to_owned(), 5, 0)),
                    message: "assert 3 == 4".to_owned(),
                },
                Failed {
                    name: "tests/test_io.py::TestIo::test_read".to_owned(),
                    place: Some(("tests/test_io.py".to_owned(), 9, 0)),
                    message: "FileNotFoundError: [Errno 2] No such file".to_owned(),
                },
            ]
        );
        let rows = problems(&outcome);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].file.as_str(), rows[0].line),
            ("tests/test_math.py", 5)
        );
        assert_eq!(
            rows[0].message,
            "test tests/test_math.py::test_add: assert 3 == 4"
        );
    }

    #[test]
    fn jest_and_vitest_output_gives_the_failing_tests() {
        let jest = "\
FAIL src/sum.test.js
  ✓ subtracts (1 ms)
  ✕ adds 1 + 2 to equal 3 (3 ms)

  ● adds 1 + 2 to equal 3

    expect(received).toBe(expected) // Object.is equality

    Expected: 4
    Received: 3

      at Object.toBe (node_modules/expect/build/index.js:1:1)
      at Object.<anonymous> (src/sum.test.js:5:21)

Tests:       1 failed, 1 passed, 2 total
";
        let outcome = read_output(jest);
        // Told once, by its block (not also by its `✕` line or its file).
        assert_eq!(outcome.failures.len(), 1, "{outcome:?}");
        let failed = &outcome.failures[0];
        assert_eq!(failed.name, "adds 1 + 2 to equal 3");
        assert_eq!(failed.place, Some(("src/sum.test.js".to_owned(), 5, 21)));
        assert!(failed
            .message
            .starts_with("expect(received).toBe(expected)"));
        assert_eq!(
            outcome.summary,
            ["Tests:       1 failed, 1 passed, 2 total"]
        );

        // Vitest, with colour codes as a terminal would get them.
        let vitest = "\
 \x1b[31mFAIL\x1b[39m  src/sum.test.ts > math > adds
AssertionError: expected 3 to be 4 // Object.is equality
 ❯ src/sum.test.ts:5:18

 Test Files  1 failed (1)
      Tests  1 failed | 1 passed (2)
";
        let outcome = read_output(vitest);
        assert_eq!(outcome.failures.len(), 1, "{outcome:?}");
        let failed = &outcome.failures[0];
        assert_eq!(failed.name, "src/sum.test.ts > math > adds");
        assert_eq!(failed.place, Some(("src/sum.test.ts".to_owned(), 5, 18)));
        assert!(failed
            .message
            .starts_with("AssertionError: expected 3 to be 4"));
        assert_eq!(outcome.summary.len(), 2);
    }

    #[test]
    fn nodes_own_runner_tells_a_failure_twice_and_is_told_once() {
        let output = "\
✔ adds (0.448841ms)
✖ adds wrongly (0.59267ms)
ℹ tests 2
ℹ suites 0
ℹ pass 1
ℹ fail 1
ℹ cancelled 0
ℹ skipped 0
ℹ todo 0
ℹ duration_ms 54.442623

✖ failing tests:

test at sum.test.js:8:1
✖ adds wrongly (0.59267ms)
  AssertionError [ERR_ASSERTION]: Expected values to be strictly equal:

  3 !== 4

      at TestContext.<anonymous> (file:///work/sum.test.js:9:10)
      at Test.runInAsyncScope (node:async_hooks:226:14)
";
        let outcome = read_output(output);
        assert_eq!(outcome.failures.len(), 1, "{outcome:?}");
        let failed = &outcome.failures[0];
        assert_eq!(failed.name, "adds wrongly");
        assert_eq!(failed.place, Some(("/work/sum.test.js".to_owned(), 9, 10)));
        assert!(failed.message.starts_with("AssertionError [ERR_ASSERTION]"));
        // Named from the project folder, for the report and the link.
        let outcome = outcome.under(Path::new("/work"));
        assert_eq!(
            outcome.failures[0].place,
            Some(("sum.test.js".to_owned(), 9, 10))
        );
        assert_eq!(
            outcome.summary,
            ["tests 2", "pass 1", "fail 1", "skipped 0"]
        );
    }

    #[test]
    fn go_tap_and_a_home_made_runner_are_read_too() {
        let go = "\
--- FAIL: TestAdd (0.00s)
    math_test.go:8: got 3, want 4
FAIL
FAIL\texample.com/m\t0.002s
ok  \texample.com/other\t0.001s
";
        let outcome = read_output(go);
        assert_eq!(
            outcome.failures,
            [Failed {
                name: "TestAdd".to_owned(),
                place: Some(("math_test.go".to_owned(), 8, 0)),
                message: "got 3, want 4".to_owned(),
            }]
        );
        let tap = "ok 1 - loads\nnot ok 2 - saves the file\n# tests 2\n";
        let outcome = read_output(tap);
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].name, "saves the file");
        // A project's own runner: a mark, the name, the reason.
        let own = "\
  ok    the door opens
  FAIL  a knocked blade stays near   expected 2, got 5

  41 passed, 1 failed
";
        let outcome = read_output(own);
        assert_eq!(
            outcome.failures,
            [Failed {
                name: "a knocked blade stays near".to_owned(),
                place: None,
                message: "expected 2, got 5".to_owned(),
            }]
        );
        assert_eq!(outcome.summary, ["41 passed, 1 failed"]);
        // A row in Problems all the same, with no place to click to.
        let rows = problems(&outcome);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].file, "");
        assert_eq!(
            rows[0].message,
            "test a knocked blade stays near: expected 2, got 5"
        );
        // And for the pane's own Run tests button: the rows and how it went.
        let (rows, went) = for_problems(Path::new("/work"), own, &[], &[]);
        assert_eq!((rows.len(), went.as_str()), (1, "41 passed, 1 failed"));
        let cargo = "test a::b ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let (rows, went) = for_problems(Path::new("/work"), cargo, &[], &[]);
        assert_eq!(
            (rows.len(), went.as_str()),
            (0, "1 passed, 0 failed, 0 ignored")
        );
    }

    #[test]
    fn a_runner_that_gathers_shards_is_read_with_the_lines_its_project_watches() {
        // The closing output of a suite run in parts, as OFR's agent
        // described its own: each failure behind the part it came from, a
        // progress line written over in place, then the suite's own
        // findings and its tallies.
        let output = "\
212 tests in 7 shards + the bosses beside them (share)\r\n\
  40 done, 0 FAIL so far\r  212 done, 2 FAIL so far\rshard 3: FAIL    and then the door opens   expected true\n\
bosses: FAIL  the king wakes   got 3, want 4\n\
PROBLEM: shard 5 died\n\
PROBLEM: _test_blade never started\n\
slowest: _test_long 41s\n\
wall 290s on 7 shards (serial sum 880s)\n\
player files untouched: NO\n\
bosses: 11 passed, 1 failed, 0 SCRIPT ERROR (beside the shards)\n\
view: NO TALLY\n\
  198 passed, 1 failed, 0 SCRIPT ERROR  (a full serial run would read 206)\n";
        let watch = [
            "^PROBLEM: ".to_owned(),
            "NO TALLY".to_owned(),
            "untouched: NO".to_owned(),
            "(unclosed".to_owned(), // not an expression: passed over
        ];
        let outcome = read_output(output).watching(&watch, output);
        // The failure written after the progress line is read, with the
        // part of the suite it came from.
        assert_eq!(
            outcome.failures,
            [
                Failed {
                    name: "and then the door opens (shard 3)".to_owned(),
                    place: None,
                    message: "expected true".to_owned(),
                },
                Failed {
                    name: "the king wakes (bosses)".to_owned(),
                    place: None,
                    message: "got 3, want 4".to_owned(),
                },
            ]
        );
        assert_eq!(
            outcome.notes,
            [
                "PROBLEM: shard 5 died",
                "PROBLEM: _test_blade never started",
                "player files untouched: NO",
                "view: NO TALLY",
            ]
        );
        assert_eq!(
            outcome.summary.last().map(String::as_str),
            Some("198 passed, 1 failed, 0 SCRIPT ERROR  (a full serial run would read 206)")
        );
        let filter = Some("python3 tools/run_suite.py --only {filter}");
        let text = report("suite", "exit code 1", false, &outcome, output, filter);
        assert!(
            text.contains(
                "Lines this project asks to be shown (kognit.toml [test] watch):\n\
                 PROBLEM: shard 5 died\nPROBLEM: _test_blade never started"
            ),
            "{text}"
        );
        assert!(
            text.contains("- the king wakes (bosses)\n    got 3, want 4"),
            "{text}"
        );
        assert!(
            text.contains("it goes into `python3 tools/run_suite.py --only {filter}`"),
            "{text}"
        );
        // The progress line's earlier writings are gone from the tail.
        assert!(!text.contains("40 done"), "{text}");
        // In the Problems tab: what the project watches for, then the tests.
        let rows = problems(&outcome);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].message, "PROBLEM: shard 5 died");

        // A green run, as OFR's really printed it: the line the project
        // reads before pushing is in the summary because the project asks
        // for it (`show`), and nothing is a problem.
        let green = "\
495 tests in 6 shards + the bosses beside them; logs in scratch/suite/1\n\
slowest: _test_long 41s\n\
wall 290s on 6 shards (serial sum 880s)\n\
player files untouched: yes\n\
bosses: 433 passed, 0 failed, 0 SCRIPT ERROR (beside the shards)\n\
view: 1810 passed, 0 failed, 0 SCRIPT ERROR (71s, after the shards)\n\
  6324 passed, 0 failed, 0 SCRIPT ERROR  (a full serial run would read 6332)\n";
        let show = ["^player files untouched".to_owned()];
        let outcome = read_output(green)
            .watching(&watch, green)
            .showing(&show, green);
        assert!(outcome.notes.is_empty() && outcome.failures.is_empty());
        let text = report("suite", "exit code 0", true, &outcome, green, filter);
        assert!(text.ends_with("player files untouched: yes"), "{text}");
        assert!(text.contains("\n6324 passed, 0 failed"), "{text}");
        assert!(problems(&outcome).is_empty());
    }

    #[test]
    fn the_report_shows_the_failures_or_the_end_of_the_log() {
        let failed = "  FAIL  blade   expected 2\nPROBLEM: a shard died\n  3 passed, 1 failed\n";
        let outcome = read_output(failed);
        let text = report(
            "make test",
            "exit code 1",
            false,
            &outcome,
            failed,
            Some("make test T={filter}"),
        );
        assert_eq!(
            text,
            "$ make test\n[exit code 1]\n3 passed, 1 failed\n\nFailing tests:\n- blade\n    \
             expected 2\n\nRerun some with run_tests and a `filter`; it goes into `make test \
             T={filter}`.\n\n\
             Last lines of the output:\n  FAIL  blade   expected 2\nPROBLEM: a shard died\n  \
             3 passed, 1 failed"
        );
        // A failed run with nothing readable: the end of the log.
        let crash = "building\nerror: linker failed\n";
        let text = report(
            "make test",
            "exit code 2",
            false,
            &read_output(crash),
            crash,
            None,
        );
        assert!(text.contains("no failing test could be read"), "{text}");
        assert!(text.ends_with("building\nerror: linker failed"), "{text}");
        // A pass that says its numbers needs nothing more.
        let pass = "5 passed in 0.1s\n";
        let text = report(
            "pytest -q",
            "exit code 0",
            true,
            &read_output(pass),
            pass,
            Some("pytest -q -k {filter}"),
        );
        assert_eq!(text, "$ pytest -q\n[exit code 0]\n5 passed in 0.1s");
    }
}
