//! A built-in terminal.
//!
//! Three pieces, each small:
//!
//! 1. A **pseudo-terminal** (`portable-pty`): the OS hands us a pair of file
//!    descriptors; a shell runs on one end believing it has a real terminal,
//!    we read and write the other end.
//! 2. An **emulator** (`vt100`): the shell's byte stream is full of escape
//!    sequences (colours, cursor moves). The parser turns it into a grid of
//!    styled cells, exactly what a terminal window shows.
//! 3. A **widget** that paints that grid with egui and turns key presses back
//!    into bytes for the shell.
//!
//! A reader thread per session pumps PTY output into the parser and asks egui
//! to repaint. Everything else happens on the GUI thread.
//!
//! Sessions come in two kinds: a real PTY (user shell, or a command run for
//! an agent) and a plain log (output of `run_command`, mirrored here so the
//! user sees what the model saw). Logs go through the same parser so ANSI
//! colours render.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};

/// Scrollback lines kept per session.
const SCROLLBACK: usize = 5000;
/// Raw output kept per session for agents that ask for it (ACP terminal).
const RAW_LOG_LIMIT: usize = 1024 * 1024;
const FONT_SIZE: f32 = 13.0;

struct Pty {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
}

pub struct TermSession {
    /// Stable identity, so callers can find a session after tabs are
    /// closed and indices shift.
    pub uid: u64,
    pub title: String,
    parser: Arc<Mutex<vt100::Parser>>,
    /// Raw bytes as they arrived, capped. For the ACP `terminal/output` call.
    raw: Arc<Mutex<Vec<u8>>>,
    /// Set once the raw log has been trimmed to the cap.
    raw_truncated: Arc<Mutex<bool>>,
    pty: Option<Pty>,
    /// Exit code once the child has finished (`None` while running or for logs).
    pub exit_code: Option<u32>,
    /// Signal name if the child was killed by one.
    pub exit_signal: Option<String>,
    size: (u16, u16),
    /// True for the user's interactive shells (the + button), false for a
    /// command an agent asked to run and for log-only tabs.
    pub is_shell: bool,
    /// The foreground job last seen in a shell tab: its process group,
    /// command line and when it was first seen, so the Tasks pane can time it.
    foreground: Option<(i32, String, Instant)>,
}

impl TermSession {
    /// Start a shell in `cwd`: `preferred` if given (a name like `fish` or a
    /// full path), else `$SHELL`, else bash, else sh.
    pub fn shell(
        preferred: Option<&str>,
        cwd: Option<&Path>,
        ctx: Option<egui::Context>,
    ) -> anyhow::Result<Self> {
        let shell = preferred
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| std::env::var("SHELL").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| {
                if Path::new("/bin/bash").exists() {
                    "/bin/bash".into()
                } else {
                    "/bin/sh".into()
                }
            });
        let mut cmd = CommandBuilder::new(&shell);
        // The user's own shell gets the user's own environment.
        let title = Path::new(&shell)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "shell".into());
        let mut session = Self::spawn(cmd_with_defaults(&mut cmd, cwd), title, ctx)?;
        session.is_shell = true;
        Ok(session)
    }

    /// Run one command (argv) in a PTY, e.g. for an agent. The environment is
    /// scrubbed of secrets like `run_command` does.
    pub fn command(
        argv: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
        ctx: Option<egui::Context>,
    ) -> anyhow::Result<Self> {
        let Some((program, args)) = argv.split_first() else {
            anyhow::bail!("empty command");
        };
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.env_clear();
        for (k, v) in std::env::vars() {
            if !crate::shell::is_secret_name(&k) {
                cmd.env(k, v);
            }
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let title = argv.join(" ");
        Self::spawn(cmd_with_defaults(&mut cmd, cwd), title, ctx)
    }

    /// A log-only session: no process, text is appended by Kognit itself.
    pub fn log(title: &str) -> Self {
        Self {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            title: title.to_owned(),
            parser: Arc::new(Mutex::new(new_parser(24, 80))),
            raw: Arc::new(Mutex::new(Vec::new())),
            raw_truncated: Arc::new(Mutex::new(false)),
            pty: None,
            exit_code: None,
            exit_signal: None,
            size: (24, 80),
            is_shell: false,
            foreground: None,
        }
    }

    fn spawn(
        cmd: CommandBuilder,
        title: String,
        ctx: Option<egui::Context>,
    ) -> anyhow::Result<Self> {
        let (rows, cols) = (24u16, 80u16);
        let pair = portable_pty::native_pty_system().openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let child = pair.slave.spawn_command(cmd)?;
        // The slave end belongs to the child now; dropping ours is what makes
        // EOF reach us when the child exits.
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;

        let parser = Arc::new(Mutex::new(new_parser(rows, cols)));
        let raw = Arc::new(Mutex::new(Vec::new()));
        let raw_truncated = Arc::new(Mutex::new(false));
        let (p2, r2, t2) = (
            Arc::clone(&parser),
            Arc::clone(&raw),
            Arc::clone(&raw_truncated),
        );
        std::thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut p) = p2.lock() {
                                p.process(&buf[..n]);
                            }
                            if let Ok(mut r) = r2.lock() {
                                r.extend_from_slice(&buf[..n]);
                                if r.len() > RAW_LOG_LIMIT {
                                    let cut = r.len() - RAW_LOG_LIMIT;
                                    r.drain(..cut);
                                    if let Ok(mut t) = t2.lock() {
                                        *t = true;
                                    }
                                }
                            }
                            if let Some(ctx) = &ctx {
                                ctx.request_repaint();
                            }
                        }
                    }
                }
                if let Some(ctx) = &ctx {
                    ctx.request_repaint();
                }
            })?;

        Ok(Self {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            title,
            parser,
            raw,
            raw_truncated,
            pty: Some(Pty {
                master: pair.master,
                writer,
                child,
            }),
            exit_code: None,
            exit_signal: None,
            size: (rows, cols),
            is_shell: false,
            foreground: None,
        })
    }

    pub fn is_running(&self) -> bool {
        self.pty.is_some() && self.exit_code.is_none()
    }

    /// Check whether the child has exited; call once per frame.
    pub fn poll_exit(&mut self) {
        if let Some(pty) = &mut self.pty {
            if self.exit_code.is_none() {
                if let Ok(Some(status)) = pty.child.try_wait() {
                    self.exit_code = Some(status.exit_code());
                    self.exit_signal = status.signal().map(str::to_owned);
                }
            }
        }
    }

    pub fn kill(&mut self) {
        if let Some(pty) = &mut self.pty {
            let _ = pty.child.kill();
        }
    }

    /// Ctrl+C: interrupt whatever the shell is running, as the key would.
    pub fn interrupt(&mut self) {
        self.write(b"\x03");
    }

    /// What a shell tab is running right now, and since when. `None` when
    /// the shell itself has the terminal (idle), the tab is not a shell, or
    /// the platform cannot say.
    ///
    /// How: the PTY knows its foreground process group (`tcgetpgrp`); when
    /// that is not the shell's own pid, a command is running, and
    /// `/proc/<pid>/cmdline` names it (Linux). The result is remembered
    /// so the start time holds between frames.
    pub fn foreground_job(&mut self) -> Option<(String, Instant)> {
        let Some(pty) = &self.pty else {
            return None;
        };
        if !self.is_shell || self.exit_code.is_some() {
            return None;
        }
        let shell_pid = pty.child.process_id();
        let pgid = match pty.master.process_group_leader() {
            Some(pgid) if Some(pgid as u32) != shell_pid => pgid,
            _ => {
                self.foreground = None;
                return None;
            }
        };
        if !matches!(&self.foreground, Some((seen, _, _)) if *seen == pgid) {
            self.foreground = Some((pgid, command_line_of(pgid), Instant::now()));
        }
        self.foreground
            .as_ref()
            .map(|(_, cmd, since)| (cmd.clone(), *since))
    }

    /// Send bytes to the process (keystrokes, pasted text).
    pub fn write(&mut self, bytes: &[u8]) {
        if let Some(pty) = &mut self.pty {
            let _ = pty.writer.write_all(bytes);
            let _ = pty.writer.flush();
        }
    }

    /// Append text to a log session (newlines become CR LF for the emulator).
    pub fn append(&mut self, text: &str) {
        let bytes = text.replace('\n', "\r\n");
        if let Ok(mut p) = self.parser.lock() {
            p.process(bytes.as_bytes());
        }
        if let Ok(mut r) = self.raw.lock() {
            r.extend_from_slice(text.as_bytes());
        }
    }

    /// Everything the process printed so far (raw, capped), as text.
    pub fn raw_output(&self) -> String {
        self.raw
            .lock()
            .map(|r| String::from_utf8_lossy(&r).into_owned())
            .unwrap_or_default()
    }

    /// Output for an agent: escape codes stripped, CRLF normalised, plus
    /// whether the beginning was dropped to stay under the cap.
    pub fn agent_output(&self) -> (String, bool) {
        let text = strip_ansi(&self.raw_output()).replace("\r\n", "\n");
        let truncated = self.raw_truncated.lock().map(|t| *t).unwrap_or(false);
        (text, truncated)
    }

    /// Plain text of the visible screen (for tests and copy).
    #[allow(dead_code)]
    pub fn screen_text(&self) -> String {
        self.parser
            .lock()
            .map(|p| p.screen().contents())
            .unwrap_or_default()
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == self.size || rows == 0 || cols == 0 {
            return;
        }
        self.size = (rows, cols);
        if let Ok(mut p) = self.parser.lock() {
            p.set_size(nz(rows), nz(cols));
        }
        if let Some(pty) = &self.pty {
            let _ = pty.master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
    }

    /// Paint the grid and handle input. Returns true if it has keyboard focus.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> bool {
        let font_id = egui::FontId::monospace(FONT_SIZE);
        let (cell_w, row_h) =
            ui.fonts_mut(|f| (f.glyph_width(&font_id, 'M'), f.row_height(&font_id)));
        let avail = ui.available_size();
        let cols = ((avail.x / cell_w).floor() as u16).max(10);
        let rows = ((avail.y / row_h).floor() as u16).max(2);
        self.resize(rows, cols);

        // One widget covering the grid. Its auto id is stable frame to frame
        // because the panel's layout is, which is all focus needs.
        let (rect, response) = ui.allocate_exact_size(avail, egui::Sense::click_and_drag());
        // egui only keeps keyboard focus on widgets that declare interest in
        // it every frame (that is how it notices a focused widget vanishing).
        ui.memory_mut(|m| m.interested_in_focus(response.id, ui.layer_id()));
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        // egui's own record of focus. (`response.has_focus()` additionally
        // requires the OS window to be focused, which is right for styling
        // but not for deciding who owns the keyboard.)
        let focused = ui.memory(|m| m.has_focus(response.id));
        if focused {
            // Keep Tab and arrows for the shell instead of egui's focus navigation.
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
            self.handle_input(ui);
        }

        // Mouse wheel scrolls the scrollback.
        if response.hovered() {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            if dy.abs() > 0.5 {
                let lines = (dy / row_h).round() as i64;
                if let Ok(mut p) = self.parser.lock() {
                    let cur = p.screen().scrollback() as i64;
                    let next = (cur + lines).max(0) as usize;
                    p.screen_mut().set_scrollback(next);
                }
            }
        }

        self.paint(ui, rect, cell_w, row_h, &font_id, focused);
        focused
    }

    fn handle_input(&mut self, ui: &mut egui::Ui) {
        let events = ui.input(|i| i.events.clone());
        let mut out: Vec<u8> = Vec::new();
        for ev in events {
            match ev {
                egui::Event::Text(t) => out.extend_from_slice(t.as_bytes()),
                egui::Event::Paste(t) => out.extend_from_slice(t.as_bytes()),
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if let Some(bytes) = key_bytes(key, modifiers) {
                        out.extend_from_slice(&bytes);
                    }
                }
                _ => {}
            }
        }
        if !out.is_empty() {
            // Typing jumps back to the live screen.
            if let Ok(mut p) = self.parser.lock() {
                p.screen_mut().set_scrollback(0);
            }
            self.write(&out);
        }
    }

    fn paint(
        &self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        cell_w: f32,
        row_h: f32,
        font_id: &egui::FontId,
        focused: bool,
    ) {
        let visuals = ui.visuals().clone();
        let default_fg = visuals.text_color();
        let default_bg = visuals.extreme_bg_color;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, default_bg);

        let Ok(parser) = self.parser.lock() else {
            return;
        };
        let screen = parser.screen();
        let (rows, cols) = self.size;

        for row in 0..rows {
            let mut job = egui::text::LayoutJob::default();
            let mut run = String::new();
            let mut run_fmt: Option<egui::TextFormat> = None;
            let flush = |job: &mut egui::text::LayoutJob,
                         run: &mut String,
                         fmt: &Option<egui::TextFormat>| {
                if let (false, Some(f)) = (run.is_empty(), fmt) {
                    job.append(run, 0.0, f.clone());
                    run.clear();
                }
            };
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut fg = color(cell.fgcolor(), default_fg, true);
                let mut bg = color(cell.bgcolor(), default_bg, false);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.dim() {
                    fg = fg.gamma_multiply(0.6);
                }
                let fmt = egui::TextFormat {
                    font_id: font_id.clone(),
                    color: fg,
                    background: if bg == default_bg {
                        egui::Color32::TRANSPARENT
                    } else {
                        bg
                    },
                    italics: cell.italic(),
                    underline: if cell.underline() {
                        egui::Stroke::new(1.0, fg)
                    } else {
                        egui::Stroke::NONE
                    },
                    ..Default::default()
                };
                if run_fmt.as_ref() != Some(&fmt) {
                    flush(&mut job, &mut run, &run_fmt);
                    run_fmt = Some(fmt);
                }
                let text = cell.contents();
                if text.is_empty() {
                    run.push(' ');
                } else {
                    run.push_str(text);
                }
            }
            flush(&mut job, &mut run, &run_fmt);
            if job.sections.is_empty() {
                continue;
            }
            job.wrap.max_width = f32::INFINITY;
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            let pos = rect.min + egui::vec2(0.0, row as f32 * row_h);
            painter.galley(pos, galley, default_fg);
        }

        // Cursor, only on the live screen.
        if screen.scrollback() == 0 && self.is_running() {
            let (crow, ccol) = screen.cursor_position();
            let min = rect.min + egui::vec2(ccol as f32 * cell_w, crow as f32 * row_h);
            let cursor = egui::Rect::from_min_size(min, egui::vec2(cell_w, row_h));
            if focused {
                painter.rect_filled(cursor, 0.0, default_fg.gamma_multiply(0.6));
            } else {
                painter.rect_stroke(
                    cursor,
                    0.0,
                    egui::Stroke::new(1.0, default_fg),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
}

/// Remove ANSI escape sequences (colours, cursor movement, OSC titles) from
/// text so it reads cleanly in a model's context.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            // CSI: ESC [ params... final byte in 0x40..=0x7e
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            // OSC: ESC ] ... terminated by BEL or ESC \
            Some(']') => {
                chars.next();
                let mut prev = '\0';
                for c in chars.by_ref() {
                    if c == '\x07' || (prev == '\x1b' && c == '\\') {
                        break;
                    }
                    prev = c;
                }
            }
            // Two-byte escapes like ESC ( B
            Some('(') | Some(')') => {
                chars.next();
                chars.next();
            }
            // Single-char escapes (ESC = , ESC > , ...)
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

fn cmd_with_defaults(cmd: &mut CommandBuilder, cwd: Option<&Path>) -> CommandBuilder {
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    if let Some(dir) = cwd {
        cmd.cwd(dir);
    }
    cmd.clone()
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).expect("non-zero")
}

fn new_parser(rows: u16, cols: u16) -> vt100::Parser {
    vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK)
}

/// Translate a key press into the bytes a terminal expects.
fn key_bytes(key: egui::Key, m: egui::Modifiers) -> Option<Vec<u8>> {
    use egui::Key::*;
    // Ctrl+letter -> control code (Ctrl+C = 3, Ctrl+D = 4, ...). Ctrl+V is
    // left to egui's Paste event; Ctrl+Shift+C/V are the terminal copy/paste
    // convention and are also left alone here.
    if m.ctrl && !m.alt {
        if m.shift && matches!(key, C | V) {
            return None;
        }
        let letter = key.name();
        if letter.len() == 1 {
            let c = letter.as_bytes()[0].to_ascii_lowercase();
            if c.is_ascii_lowercase() {
                if c == b'v' {
                    return None;
                }
                return Some(vec![c - b'a' + 1]);
            }
        }
    }
    let seq: &[u8] = match key {
        Enter => b"\r",
        Backspace => b"\x7f",
        Tab => b"\t",
        Escape => b"\x1b",
        ArrowUp => b"\x1b[A",
        ArrowDown => b"\x1b[B",
        ArrowRight => b"\x1b[C",
        ArrowLeft => b"\x1b[D",
        Home => b"\x1b[H",
        End => b"\x1b[F",
        PageUp => b"\x1b[5~",
        PageDown => b"\x1b[6~",
        Delete => b"\x1b[3~",
        Insert => b"\x1b[2~",
        F1 => b"\x1bOP",
        F2 => b"\x1bOQ",
        F3 => b"\x1bOR",
        F4 => b"\x1bOS",
        _ => return None,
    };
    let mut v = seq.to_vec();
    if m.alt {
        v.insert(0, 0x1b); // Alt sends ESC first
    }
    Some(v)
}

/// Map a vt100 colour to a screen colour. `is_fg` picks the fallback.
fn color(c: vt100::Color, default: egui::Color32, is_fg: bool) -> egui::Color32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => egui::Color32::from_rgb(r, g, b),
        vt100::Color::Idx(i) => ansi_color(i, default, is_fg),
    }
}

/// The xterm 256-colour palette: 16 named, a 6x6x6 cube, 24 greys.
fn ansi_color(i: u8, default: egui::Color32, _is_fg: bool) -> egui::Color32 {
    const BASE: [(u8, u8, u8); 16] = [
        (0x1e, 0x1e, 0x1e),
        (0xcc, 0x24, 0x1d),
        (0x98, 0x97, 0x1a),
        (0xd7, 0x99, 0x21),
        (0x45, 0x85, 0x88),
        (0xb1, 0x62, 0x86),
        (0x68, 0x9d, 0x6a),
        (0xa8, 0x99, 0x84),
        (0x92, 0x83, 0x74),
        (0xfb, 0x49, 0x34),
        (0xb8, 0xbb, 0x26),
        (0xfa, 0xbd, 0x2f),
        (0x83, 0xa5, 0x98),
        (0xd3, 0x86, 0x9b),
        (0x8e, 0xc0, 0x7c),
        (0xeb, 0xdb, 0xb2),
    ];
    match i {
        0..=15 => {
            let (r, g, b) = BASE[i as usize];
            egui::Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let n = i - 16;
            let (r, g, b) = (n / 36, (n / 6) % 6, n % 6);
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            egui::Color32::from_rgb(level(r), level(g), level(b))
        }
        232..=255 => {
            let v = 8 + (i - 232) * 10;
            egui::Color32::from_rgb(v, v, v)
        }
        #[allow(unreachable_patterns)]
        _ => default,
    }
}

/// The command line of a process from `/proc` (Linux). Arguments are
/// separated by NUL bytes there; shown with spaces. Falls back to the
/// short name, then to the pid.
fn command_line_of(pid: i32) -> String {
    if let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let line = String::from_utf8_lossy(&raw)
            .split('\0')
            .filter(|a| !a.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !line.is_empty() {
            return line;
        }
    }
    if let Ok(name) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        if !name.trim().is_empty() {
            return name.trim().to_owned();
        }
    }
    format!("pid {pid}")
}

/// The bottom panel: a row of tabs and the active session.
#[derive(Default)]
pub struct TerminalPanel {
    pub sessions: Vec<TermSession>,
    pub active: usize,
    pub focused: bool,
    /// Shell for new tabs (Settings). Empty means `$SHELL`.
    pub shell: String,
    /// A shell is opened automatically the first time the panel is shown
    /// empty; after that an empty panel stays empty until the user clicks +.
    autostarted: bool,
}

impl TerminalPanel {
    /// Start a command session for an agent and show it. Returns its uid.
    pub fn open_command(
        &mut self,
        argv: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
        ctx: &egui::Context,
    ) -> Result<u64, String> {
        let s = TermSession::command(argv, cwd, env, Some(ctx.clone()))
            .map_err(|e| format!("could not start command: {e}"))?;
        let uid = s.uid;
        self.sessions.push(s);
        self.active = self.sessions.len() - 1;
        Ok(uid)
    }

    pub fn session_mut(&mut self, uid: u64) -> Option<&mut TermSession> {
        self.sessions.iter_mut().find(|s| s.uid == uid)
    }

    /// Bring one tab forward. Returns false if it is gone.
    pub fn show(&mut self, uid: u64) -> bool {
        match self.sessions.iter().position(|s| s.uid == uid) {
            Some(i) => {
                self.active = i;
                true
            }
            None => false,
        }
    }

    /// The user's shell tabs and what each is running, for the Tasks pane.
    pub fn shell_jobs(&mut self) -> Vec<crate::tasks::ShellJob> {
        self.sessions
            .iter_mut()
            .filter(|s| s.is_shell)
            .map(|s| {
                let job = s.foreground_job();
                crate::tasks::ShellJob {
                    uid: s.uid,
                    shell: s.title.clone(),
                    since: job.as_ref().map(|(_, t)| *t).unwrap_or_else(Instant::now),
                    command: job.map(|(c, _)| c),
                }
            })
            .collect()
    }

    /// Check every session for exit, even while the panel is hidden, so
    /// agents waiting on a command are answered.
    pub fn poll_all(&mut self) {
        for s in &mut self.sessions {
            s.poll_exit();
        }
    }

    pub fn open_shell(&mut self, cwd: Option<&Path>, ctx: &egui::Context) -> Result<(), String> {
        let preferred = (!self.shell.trim().is_empty()).then_some(self.shell.as_str());
        match TermSession::shell(preferred, cwd, Some(ctx.clone())) {
            Ok(s) => {
                self.sessions.push(s);
                self.active = self.sessions.len() - 1;
                Ok(())
            }
            Err(e) => Err(format!("could not start a shell: {e}")),
        }
    }

    /// Append to the "Agent output" log tab, creating it if needed.
    pub fn log_agent_output(&mut self, text: &str) {
        let idx = match self.sessions.iter().position(|s| s.title == "Agent output") {
            Some(i) => i,
            None => {
                self.sessions.push(TermSession::log("Agent output"));
                self.sessions.len() - 1
            }
        };
        self.sessions[idx].append(text);
        self.active = idx;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cwd: Option<PathBuf>) {
        for s in &mut self.sessions {
            s.poll_exit();
        }
        let ctx = ui.ctx().clone();
        let mut close: Option<usize> = None;
        ui.horizontal(|ui| {
            for (i, s) in self.sessions.iter().enumerate() {
                let label = match s.exit_code {
                    Some(code) if s.pty.is_some() => format!("{} (exit {code})", s.title),
                    _ => s.title.clone(),
                };
                let label: String = label.chars().take(40).collect();
                if ui.selectable_label(self.active == i, label).clicked() {
                    self.active = i;
                }
            }
            if ui.button("+").on_hover_text("New shell").clicked() {
                if let Err(e) = self.open_shell(cwd.as_deref(), &ctx) {
                    tracing::warn!("{e}");
                }
            }
            if !self.sessions.is_empty() && ui.button("×").on_hover_text("Close this tab").clicked()
            {
                close = Some(self.active);
            }
        });
        if let Some(i) = close {
            if i < self.sessions.len() {
                self.sessions[i].kill();
                self.sessions.remove(i);
                self.active = self
                    .active
                    .saturating_sub(1)
                    .min(self.sessions.len().saturating_sub(1));
            }
        }
        ui.separator();
        if self.sessions.is_empty() && !self.autostarted {
            self.autostarted = true;
            if let Err(e) = self.open_shell(cwd.as_deref(), &ctx) {
                tracing::warn!("{e}");
            }
        }
        if self.sessions.is_empty() {
            ui.weak("No terminal. Click + for a shell.");
            self.focused = false;
            return;
        }
        let active = self.active.min(self.sessions.len() - 1);
        self.active = active;
        self.focused = self.sessions[active].ui(ui);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn command_line_of_reads_proc() {
        // Our own process is the one line we can be sure of.
        let me = super::command_line_of(std::process::id() as i32);
        assert!(!me.is_empty() && !me.starts_with("pid "), "{me}");
        // A pid nobody has: the fallback text.
        assert_eq!(
            super::command_line_of(i32::MAX - 1),
            format!("pid {}", i32::MAX - 1)
        );
    }

    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn runs_a_command_in_a_pty_and_captures_output() {
        let argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "echo hello-pty; exit 7".to_owned(),
        ];
        let mut s = TermSession::command(&argv, Some(Path::new("/")), &[], None).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            s.poll_exit();
            if s.exit_code.is_some() && s.screen_text().contains("hello-pty") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(s.exit_code, Some(7));
        assert!(s.screen_text().contains("hello-pty"), "{}", s.screen_text());
        assert!(s.raw_output().contains("hello-pty"));
    }

    #[test]
    fn log_sessions_render_text_and_keys_map_to_bytes() {
        let mut s = TermSession::log("test");
        s.append("line one\nline two\n");
        let text = s.screen_text();
        assert!(
            text.contains("line one") && text.contains("line two"),
            "{text}"
        );
        assert_eq!(
            key_bytes(egui::Key::Enter, egui::Modifiers::NONE),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            key_bytes(egui::Key::C, egui::Modifiers::CTRL),
            Some(vec![3])
        );
        assert_eq!(
            key_bytes(egui::Key::ArrowUp, egui::Modifiers::NONE),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_bytes(egui::Key::V, egui::Modifiers::CTRL),
            None,
            "paste comes via the Paste event"
        );
    }

    #[test]
    fn strips_escape_sequences() {
        let raw = "\x1b[32mgreen\x1b[0m plain \x1b]0;title\x07 \x1b(B done\r\n";
        assert_eq!(strip_ansi(raw), "green plain   done\r\n");
    }

    #[test]
    fn palette_cube_and_greys() {
        assert_eq!(
            ansi_color(16, egui::Color32::WHITE, true),
            egui::Color32::from_rgb(0, 0, 0)
        );
        assert_eq!(
            ansi_color(231, egui::Color32::WHITE, true),
            egui::Color32::from_rgb(255, 255, 255)
        );
        assert_eq!(
            ansi_color(232, egui::Color32::WHITE, true),
            egui::Color32::from_rgb(8, 8, 8)
        );
    }
}
