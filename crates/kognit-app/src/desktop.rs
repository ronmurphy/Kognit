//! Handing things to the desktop: open a file in its usual program, show
//! it in the file manager, put a picture on the clipboard.
//!
//! Linux desktops share standards for these, so one way works on KDE,
//! GNOME and the rest: `xdg-open` opens a file with the program the user
//! chose for its type, and the file manager's D-Bus interface
//! (`org.freedesktop.FileManager1`) opens a folder with the file selected.

use std::path::Path;
use std::process::{Command, Stdio};

/// Start `cmd` without waiting for it. A thread waits instead, so the
/// finished process is reaped rather than left as a zombie.
fn spawn(mut cmd: Command) -> Result<(), String> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start {program}: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Open `path` with the program the desktop uses for its type.
pub fn open_with_default(path: &Path) -> Result<(), String> {
    let mut cmd = Command::new("xdg-open");
    cmd.arg(path);
    spawn(cmd)
}

/// Open a web address in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    let mut cmd = Command::new("xdg-open");
    cmd.arg(url);
    spawn(cmd)
}

/// Show `path` in the file manager, selected. Falls back to opening its
/// folder when no file manager answers on D-Bus.
pub fn show_in_file_manager(path: &Path) -> Result<(), String> {
    if let Ok(uri) = url::Url::from_file_path(path) {
        // `ShowItems(uris, startup_id)`: dbus-send writes the arguments as
        // `type:value`, an array as `array:string:<items>`.
        let status = Command::new("dbus-send")
            .args([
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.FileManager1",
                "--type=method_call",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
            ])
            .arg(format!("array:string:{uri}"))
            .arg("string:")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if status.is_ok_and(|s| s.success()) {
            return Ok(());
        }
    }
    match path.parent() {
        Some(folder) => open_with_default(folder),
        None => Err("no folder to show".to_owned()),
    }
}

/// The system clipboard, kept for as long as Kognit runs. On Linux a
/// program serves what it copied itself, so a clipboard dropped right
/// after copying could take the picture with it before it is pasted.
#[derive(Default)]
pub struct Clipboard {
    inner: Option<arboard::Clipboard>,
}

impl Clipboard {
    /// Decode the picture at `path` and put it on the clipboard, ready to
    /// paste into a chat or a mail as a picture (not as a file).
    pub fn copy_image(&mut self, path: &Path) -> Result<(), String> {
        let picture = image::open(path)
            .map_err(|e| format!("could not read the picture: {e}"))?
            .to_rgba8();
        let (width, height) = picture.dimensions();
        let data = arboard::ImageData {
            width: width as usize,
            height: height as usize,
            // `Cow::Owned`: the clipboard takes the pixels as they are.
            bytes: std::borrow::Cow::Owned(picture.into_raw()),
        };
        if self.inner.is_none() {
            self.inner = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
        }
        // `as_mut` borrows the clipboard inside the `Option`.
        let clipboard = self.inner.as_mut().ok_or("no clipboard")?;
        clipboard.set_image(data).map_err(|e| e.to_string())
    }
}
