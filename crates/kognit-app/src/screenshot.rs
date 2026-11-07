//! Pictures of the Kognit window, for the model and for the user.
//!
//! egui can photograph its own window: `Context::request_screenshot` asks
//! eframe to copy the next frame's pixels and hand them to a callback. No
//! desktop screenshot tool is involved, so it works the same on Wayland,
//! X11 and everywhere else, and it only ever sees Kognit, never other
//! windows. Two users of this:
//!
//! - the `screenshot` tool (API backend): the model takes a picture and
//!   gets it back as an image block in the tool result;
//! - the camera button in the chat: the user attaches a picture to their
//!   next message, on either backend.
//!
//! Pictures from elsewhere (a Spectacle shot of the program being built,
//! pasted with Ctrl+V, dropped on the window, or picked from a file) go
//! through the same path: decoded, scaled, saved as PNG, attached.
//!
//! Pictures are also saved as PNG files under `.kognit/screenshots/` (the
//! newest few are kept) so the transcript can show them and an ACP agent
//! can read them with its own file tools.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::oneshot;

pub const SCREENSHOTS_DIR: &str = ".kognit/screenshots";
/// How many files to keep; older ones are deleted when a new one is saved.
pub const KEEP: usize = 20;
/// Longest edge, in pixels, of a picture sent to the model. Claude scales
/// anything larger down to about this size anyway, so sending more only
/// costs bytes. A HiDPI window is often 2x this.
pub const MAX_EDGE: u32 = 1568;

/// Ask for a picture of the next frame. The receiver resolves when eframe
/// has copied the pixels, usually one frame later. Safe to call from any
/// thread: the request is queued and a repaint is scheduled.
pub fn capture(ctx: &egui::Context) -> oneshot::Receiver<Arc<egui::ColorImage>> {
    let (tx, rx) = oneshot::channel();
    ctx.request_screenshot(move |image| {
        // The receiver may be gone (the tool timed out); nothing to do then.
        let _ = tx.send(image);
    });
    rx
}

/// Encode a frame as PNG, scaled down so its longest edge is at most
/// `max_edge`. Returns the bytes and the final `(width, height)`.
pub fn encode_png(img: &egui::ColorImage, max_edge: u32) -> Result<(Vec<u8>, (u32, u32)), String> {
    let [w, h] = img.size;
    // egui stores pixels as RGBA with premultiplied alpha; the window is
    // opaque, so forcing alpha to 255 just makes the PNG plain RGB-looking.
    let mut raw = img.as_raw().to_vec();
    for px in raw.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    import_rgba(w as u32, h as u32, raw, max_edge)
}

/// Raw RGBA pixels (what the clipboard hands us) to a scaled PNG.
pub fn import_rgba(
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    max_edge: u32,
) -> Result<(Vec<u8>, (u32, u32)), String> {
    if w == 0 || h == 0 {
        return Err("the image has no pixels".into());
    }
    let rgba = image::RgbaImage::from_raw(w, h, rgba)
        .ok_or_else(|| "pixel buffer does not match the image size".to_owned())?;
    encode_rgba(rgba, max_edge)
}

/// An image file's bytes (PNG, JPEG, GIF, WebP, BMP) to a scaled PNG.
pub fn import_file_bytes(bytes: &[u8], max_edge: u32) -> Result<(Vec<u8>, (u32, u32)), String> {
    let decoded =
        image::load_from_memory(bytes).map_err(|e| format!("not an image I can read: {e}"))?;
    encode_rgba(decoded.to_rgba8(), max_edge)
}

/// Files the attach paths accept, by extension.
pub fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"))
}

/// The shared tail: scale so the longest edge is at most `max_edge`, then
/// encode as PNG. Returns the bytes and the final `(width, height)`.
fn encode_rgba(mut rgba: image::RgbaImage, max_edge: u32) -> Result<(Vec<u8>, (u32, u32)), String> {
    let (w, h) = rgba.dimensions();
    let longest = w.max(h);
    if longest > max_edge {
        let scale = max_edge as f32 / longest as f32;
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        rgba = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
    }
    let size = rgba.dimensions();
    let mut out = std::io::Cursor::new(Vec::new());
    rgba.write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| format!("could not encode PNG: {e}"))?;
    Ok((out.into_inner(), size))
}

/// Where screenshots go: the workspace's `.kognit/screenshots/`, or a
/// folder in the system temp dir when no folder is open.
pub fn dir_for(root: Option<&Path>) -> PathBuf {
    match root {
        Some(r) => r.join(SCREENSHOTS_DIR),
        None => std::env::temp_dir().join("kognit-screenshots"),
    }
}

/// Write `png` to `dir` as a timestamped file and drop the oldest files
/// beyond [`KEEP`]. Returns the new file's path.
pub fn save(dir: &Path, png: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // "2026-11-07 12:34" -> "2026-11-07-12-34", plus a counter so shots in
    // the same minute get different names. The counter continues from the
    // highest one already there rather than filling gaps: a gap is where
    // the prune deleted an old file, and reusing its name would make the
    // new file look like the oldest.
    let stamp: String = crate::workspace::now_utc()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let prefix = format!("shot-{stamp}-");
    let next = pngs_in(dir)
        .iter()
        .filter_map(|p| {
            p.file_stem()?
                .to_str()?
                .strip_prefix(&prefix)?
                .parse::<u32>()
                .ok()
        })
        .max()
        .map_or(1, |n| n + 1);
    let path = dir.join(format!("{prefix}{next:02}.png"));
    std::fs::write(&path, png).map_err(|e| format!("{}: {e}", path.display()))?;
    prune(dir, KEEP);
    Ok(path)
}

/// The PNG files in `dir`, sorted by name (which is by time, thanks to the
/// timestamp and counter).
fn pngs_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "png"))
        .collect();
    files.sort();
    files
}

/// Keep only the newest `keep` PNG files in `dir`.
fn prune(dir: &Path, keep: usize) {
    let files = pngs_in(dir);
    let extra = files.len().saturating_sub(keep);
    for old in files.into_iter().take(extra) {
        let _ = std::fs::remove_file(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_is_scaled_to_the_longest_edge() {
        let img = egui::ColorImage::filled([2000, 1000], egui::Color32::RED);
        let (png, (w, h)) = encode_png(&img, 500).unwrap();
        assert_eq!((w, h), (500, 250));
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // Small enough stays as it is.
        let img = egui::ColorImage::filled([30, 20], egui::Color32::RED);
        let (_, size) = encode_png(&img, 500).unwrap();
        assert_eq!(size, (30, 20));
    }

    #[test]
    fn image_files_are_decoded_scaled_and_recognised() {
        // Encode a wide PNG, then import it as a "file from elsewhere".
        let img = egui::ColorImage::filled([1200, 300], egui::Color32::GREEN);
        let (png, _) = encode_png(&img, 2000).unwrap();
        let (_, size) = import_file_bytes(&png, 600).unwrap();
        assert_eq!(size, (600, 150));
        assert!(import_file_bytes(b"not an image", 600).is_err());
        assert!(is_image_file(Path::new("/tmp/Spectacle.PNG")));
        assert!(is_image_file(Path::new("shot.webp")));
        assert!(!is_image_file(Path::new("notes.md")));
    }

    #[test]
    fn save_keeps_only_the_newest_files() {
        let dir = std::env::temp_dir().join(format!("kognit-shots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let img = egui::ColorImage::filled([4, 4], egui::Color32::BLUE);
        let (png, _) = encode_png(&img, 100).unwrap();
        let mut last = PathBuf::new();
        for _ in 0..(KEEP + 3) {
            last = save(&dir, &png).unwrap();
        }
        let count = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(count, KEEP);
        assert!(last.exists(), "the newest file survives the prune");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
