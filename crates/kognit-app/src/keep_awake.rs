//! Settings ▸ "Keep the computer awake while Kognit runs": stop the
//! computer going to sleep (suspending) while Kognit runs, so an agent at
//! work and Remote Control from the phone keep going. The screen still
//! locks as usual; only sleep is held off.
//!
//! On Linux, sleep belongs to systemd-logind, and any program may ask it to
//! hold sleep off for as long as the program keeps a lock open. The
//! `systemd-inhibit` command takes that lock and runs another command while
//! holding it. Kognit runs `systemd-inhibit ... cat` with `cat` reading
//! from a pipe that Kognit holds: `cat` keeps going until the pipe closes,
//! which happens when Kognit drops it, or when Kognit ends in any way at
//! all (even a crash), since the system closes a process's pipes for it.
//! Then `cat`, `systemd-inhibit` and the lock all go.
//!
//! Closing a laptop's lid may still put it to sleep: the desktop handles
//! the lid (KDE's PowerDevil takes it from logind), by its own settings.

use std::process::{Child, Command, Stdio};

/// Sleep is held off for as long as one of these exists.
pub struct SleepBlock {
    child: Child,
}

impl SleepBlock {
    /// Take the lock. An error says why not (no systemd, say).
    pub fn start() -> Result<Self, String> {
        let child = Command::new("systemd-inhibit")
            .args([
                "--what=sleep",
                "--who=Kognit",
                "--why=Keeping the computer awake while Kognit runs (Kognit's Settings)",
                "--mode=block",
                "cat",
            ])
            // `cat` reads this pipe; Kognit keeps the writing end, in `child`.
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not keep the computer awake (systemd-inhibit): {e}"))?;
        Ok(Self { child })
    }

    /// Whether the lock is still held: `systemd-inhibit` exits at once
    /// when logind refuses it.
    pub fn holding(&mut self) -> bool {
        // `try_wait` answers without waiting: `None` while still running.
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for SleepBlock {
    /// Let go of the lock: closing the pipe ends `cat`, and with it
    /// `systemd-inhibit`, which releases the lock. Waiting reaps the
    /// process so no zombie is left behind.
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lock is listed by logind while held and gone once dropped. Skips
    /// where there is no systemd (a container, a CI runner).
    #[test]
    fn sleep_is_held_off_until_dropped() {
        let Ok(mut block) = SleepBlock::start() else {
            eprintln!("no systemd-inhibit; skipping");
            return;
        };
        // logind lists each lock with the process holding it, which is our
        // `systemd-inhibit` (a Kognit that is running may hold one too).
        let pid = block.child.id().to_string();
        let listed = || {
            Command::new("systemd-inhibit")
                .args(["--list", "--no-pager"])
                .output()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .any(|l| l.starts_with("Kognit ") && l.split_whitespace().any(|w| w == pid))
                })
                .unwrap_or(false)
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        if !block.holding() {
            eprintln!("logind refused the lock here; skipping");
            return;
        }
        assert!(listed(), "logind lists the lock");
        drop(block);
        // logind notices the closed lock a moment later, on its own time.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while listed() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!listed(), "and forgets it once dropped");
    }
}
