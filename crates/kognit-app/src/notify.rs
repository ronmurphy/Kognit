//! A desktop notification when the agent needs you, or has finished, and
//! Kognit is not the window you are looking at.
//!
//! The awkward part is knowing that. Kognit learns of a finished turn or a
//! waiting approval card while it draws a frame, and a window that is
//! hidden (another desktop, minimised, a locked screen) is not asked to
//! draw: exactly when a notification matters, the usual place to notice
//! would not run. So the events are reported from where they happen, on
//! the agent's own threads ([`turn_ended`], [`waiting`]), and a short
//! while later a check asks two things the window keeps up to date
//! whenever it does draw ([`frame`]): has a frame been drawn since, and
//! did it have the keyboard? No frame means the window is not being
//! shown; a frame without focus means another window is in front. Either
//! way, you are told.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long after an event the window is given to draw and say whether
/// it is in front. Also what keeps a notification away from someone who
/// switched back to Kognit just as the turn ended.
const SETTLE: Duration = Duration::from_millis(1200);

/// Two notifications are never closer together than this.
const APART: Duration = Duration::from_secs(3);

/// Frames drawn so far. A check compares the count before and after its
/// wait.
static FRAMES: AtomicU64 = AtomicU64::new(0);
/// As of the last frame: Kognit's window had the keyboard.
static FOCUSED: AtomicBool = AtomicBool::new(true);
/// As of the last frame: an approval card or a question is on screen.
static CARD: AtomicBool = AtomicBool::new(false);
/// The setting (Settings ▸ Notifications).
static ENABLED: AtomicBool = AtomicBool::new(true);
/// The egui context, to ask for a frame and to bring the window forward.
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
/// The agent's name as the chat shows it ("Claude", "Copilot") and the
/// open folder's name, for the notification's text.
static NAMES: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));
/// When the last notification was sent.
static LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    TurnEnded,
    Waiting,
}

/// Called by the app on every frame it draws: this is all the checks know
/// about the window.
pub fn frame(ctx: &egui::Context, enabled: bool, card: bool, agent: &str, folder: Option<&str>) {
    // `get_or_init` stores the context the first time and is a cheap
    // look after that.
    CONTEXT.get_or_init(|| ctx.clone());
    FOCUSED.store(ctx.input(|i| i.focused), Ordering::Relaxed);
    CARD.store(card, Ordering::Relaxed);
    ENABLED.store(enabled, Ordering::Relaxed);
    FRAMES.fetch_add(1, Ordering::Relaxed);
    // Written only when one of them has changed: this runs every frame.
    let folder = folder.unwrap_or("");
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if names.0 != agent || names.1 != folder {
        *names = (agent.to_owned(), folder.to_owned());
    }
}

/// The agent's turn has ended. Called from the agent's own thread.
pub fn turn_ended() {
    check_later(Event::TurnEnded);
}

/// The agent has asked for an approval or put a question, and waits.
/// Called from the agent's own thread. (Whether a card really appears is
/// the window's decision: "auto-approve" answers without one.)
pub fn waiting() {
    check_later(Event::Waiting);
}

/// Wait a moment on a thread of its own, then notify if Kognit is not in
/// front.
fn check_later(event: Event) {
    // Before the window has drawn its first frame there is no window to be
    // away from. (This is also what keeps Kognit's own tests, and its
    // commands that open no window, from popping up notifications.)
    let Some(ctx) = CONTEXT.get() else {
        return;
    };
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let before = FRAMES.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        // Ask for a frame: if the window can draw, it will, and its
        // answers below are then fresh.
        ctx.request_repaint();
        std::thread::sleep(SETTLE);
        let drew = FRAMES.load(Ordering::Relaxed) != before;
        let state = Window {
            drew,
            focused: FOCUSED.load(Ordering::Relaxed),
            card: CARD.load(Ordering::Relaxed),
        };
        if should_notify(event, state) && ENABLED.load(Ordering::Relaxed) {
            send(event);
        }
    });
}

/// What is known of the window a moment after an event.
#[derive(Debug, Clone, Copy)]
struct Window {
    /// It has drawn a frame since the event.
    drew: bool,
    /// On that frame (or the last one before): it had the keyboard.
    focused: bool,
    /// On that frame: a card was waiting for an answer.
    card: bool,
}

/// Whether `event` is worth a notification, given the window's state.
fn should_notify(event: Event, window: Window) -> bool {
    if !window.drew {
        // Not being shown at all: whatever happened, nobody saw it. (A
        // hidden window also cannot answer a request by itself, so the
        // agent is waiting whether or not a card would appear.)
        return true;
    }
    match event {
        Event::TurnEnded => !window.focused,
        // A request that was answered without a card needs nobody.
        Event::Waiting => !window.focused && window.card,
    }
}

/// Show the notification. A click on it brings Kognit forward.
fn send(event: Event) {
    {
        // Not a second one on the heels of the first (a turn that ends
        // right after its last card was answered).
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|at| at.elapsed() < APART) {
            return;
        }
        *last = Some(Instant::now());
    }
    let (agent, folder) = NAMES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match show(event, &agent, &folder) {
        // This thread is the check's own, with nothing left to do: it can
        // wait for the click (or for the notification to go away).
        Ok(handle) => handle.wait_for_action(|action| {
            if action == "default" {
                if let Some(ctx) = CONTEXT.get() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
            }
        }),
        // No notification service on this desktop: nothing to be done.
        Err(e) => tracing::debug!("notification not shown: {e}"),
    }
}

/// Hand the notification to the desktop.
fn show(
    event: Event,
    agent: &str,
    folder: &str,
) -> notify_rust::error::Result<notify_rust::NotificationHandle> {
    let (summary, body) = text_for(event, agent, folder);
    notify_rust::Notification::new()
        .appname("Kognit")
        .summary(&summary)
        .body(&body)
        // The installed icon and desktop file, so the desktop shows it as
        // Kognit's and files it under Kognit in its history.
        .icon("kognit")
        .hint(notify_rust::Hint::DesktopEntry("kognit".to_owned()))
        // "default" is what a click on the notification itself invokes.
        .action("default", "Show Kognit")
        .show()
}

/// The notification's two lines.
fn text_for(event: Event, agent: &str, folder: &str) -> (String, String) {
    // Whoever answers the chat: Claude, or another agent by its name.
    let agent = if agent.is_empty() { "The agent" } else { agent };
    let summary = match event {
        Event::TurnEnded => format!("{agent} has finished"),
        Event::Waiting => format!("{agent} is waiting for you"),
    };
    let what = match event {
        Event::TurnEnded => "The turn has ended",
        Event::Waiting => "An approval or a question is waiting",
    };
    let body = if folder.is_empty() {
        format!("{what}.")
    } else {
        format!("{what} in {folder}.")
    };
    (summary, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_is_for_when_kognit_is_not_in_front() {
        let window = |drew, focused, card| Window {
            drew,
            focused,
            card,
        };
        // In front: you saw it happen.
        assert!(!should_notify(Event::TurnEnded, window(true, true, false)));
        assert!(!should_notify(Event::Waiting, window(true, true, true)));
        // Behind another window: told.
        assert!(should_notify(Event::TurnEnded, window(true, false, false)));
        assert!(should_notify(Event::Waiting, window(true, false, true)));
        // A request that auto-approve answered: nobody is needed.
        assert!(!should_notify(Event::Waiting, window(true, false, false)));
        // Not drawn since (hidden, another desktop, a locked screen): told,
        // whatever the last frame thought.
        assert!(should_notify(Event::TurnEnded, window(false, true, false)));
        assert!(should_notify(Event::Waiting, window(false, true, false)));
    }

    /// Puts a real notification on the desktop, so it is not run with the
    /// others. To see one: `cargo test -p kognit-app -- --ignored
    /// a_real_notification`.
    #[test]
    #[ignore]
    fn a_real_notification_reaches_the_desktop() {
        show(
            Event::TurnEnded,
            "Claude",
            "a test of Kognit's notifications",
        )
        .expect("shown");
    }

    #[test]
    fn nothing_is_sent_before_there_is_a_window() {
        // No frame has been drawn in a test: both are no-ops, and return
        // at once without starting a thread.
        turn_ended();
        waiting();
        assert!(LAST.lock().unwrap().is_none());
    }

    #[test]
    fn the_text_names_the_agent_and_the_folder() {
        assert_eq!(
            text_for(Event::TurnEnded, "Claude", "ofr"),
            (
                "Claude has finished".to_owned(),
                "The turn has ended in ofr.".to_owned()
            )
        );
        // Another agent goes by its own name; one with none is "the agent".
        assert_eq!(
            text_for(Event::Waiting, "Copilot", ""),
            (
                "Copilot is waiting for you".to_owned(),
                "An approval or a question is waiting.".to_owned()
            )
        );
        assert_eq!(
            text_for(Event::TurnEnded, "", "x").0,
            "The agent has finished"
        );
    }
}
