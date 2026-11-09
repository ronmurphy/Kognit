//! Is Kognit's window drawing, and is the screen locked?
//!
//! egui runs the app's logic as part of drawing a frame, and a window only
//! draws when the desktop asks it for a frame. A locked screen asks for none
//! (on Wayland a minimised window does not either), so the whole GUI pauses:
//! no screenshots, no approval cards, no review. Work on threads of its own
//! carries on (the ACP connection, Kognit's MCP server), and it needs to know,
//! so it can say so at once instead of waiting for a click that cannot come.
//!
//! - [`window_drawing`] asks for a frame and waits briefly to see whether
//!   one is drawn (egui counts them). This is the test that matters: it is
//!   also right for a copy of Kognit inside a headless gamescope, which
//!   draws while the screen is locked.
//! - [`screen_locked`] says why a window does not draw. It asks systemd's
//!   login manager, which the desktop tells when it locks the session (KDE's
//!   and GNOME's lock screens set its `LockedHint`). No crate does this; the
//!   `loginctl` program that comes with systemd answers in one line.

use std::time::Duration;

/// How long [`window_drawing`] waits for a frame. A drawing window answers a
/// repaint request within a frame or two, a few milliseconds.
pub const PROBE: Duration = Duration::from_secs(1);

/// Whether the window draws a frame within `wait` when asked for one.
/// `Context` can be read from any thread; egui counts the frames it draws.
pub async fn window_drawing(ctx: &egui::Context, wait: Duration) -> bool {
    let before = ctx.cumulative_frame_nr();
    ctx.request_repaint();
    let deadline = tokio::time::Instant::now() + wait;
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if ctx.cumulative_frame_nr() != before {
            return true;
        }
    }
    false
}

/// Whether the desktop says the screen is locked; `None` when it cannot be
/// told (not Linux, no systemd, or a desktop that does not report it).
pub async fn screen_locked() -> Option<bool> {
    // The session Kognit runs in; "auto" asks loginctl to work it out.
    let session = std::env::var("XDG_SESSION_ID").unwrap_or_else(|_| "auto".into());
    let out = tokio::process::Command::new("loginctl")
        .args(["show-session", &session, "--property=LockedHint", "--value"])
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_locked_hint(&String::from_utf8_lossy(&out.stdout))
}

/// `loginctl`'s answer: `yes` or `no`.
fn parse_locked_hint(text: &str) -> Option<bool> {
    match text.trim() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// Why the window is not drawing, as the middle of a sentence for a model:
/// "No picture: {reason}." Worded so the model stops retrying.
pub async fn not_drawing_reason() -> String {
    match screen_locked().await {
        Some(true) => "the screen is locked, so Kognit's window is not drawing \
                       (the user is away from the computer)"
            .into(),
        _ => "Kognit's window is not drawing; it is probably minimised or hidden".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_window_that_draws_is_told_from_one_that_does_not() {
        let ctx = egui::Context::default();
        // Nobody draws: the probe gives up.
        assert!(!window_drawing(&ctx, Duration::from_millis(100)).await);
        // A frame is drawn while it waits, as the app's would be.
        let drawer = ctx.clone();
        let frame = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let mut out = drawer.run_ui(egui::RawInput::default(), |_| {});
            // A real window uploads these textures; here they are dropped,
            // which egui wants said out loud.
            out.textures_delta.clear();
        });
        assert!(window_drawing(&ctx, Duration::from_secs(2)).await);
        frame.await.unwrap();
    }

    #[test]
    fn loginctl_answers_are_read() {
        assert_eq!(parse_locked_hint("yes\n"), Some(true));
        assert_eq!(parse_locked_hint("no\n"), Some(false));
        assert_eq!(parse_locked_hint(""), None);
    }
}
