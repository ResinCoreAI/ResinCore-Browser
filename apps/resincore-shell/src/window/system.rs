//! What the browser asks of the system (`ShellEffect::System`, phase-3 design §15): checking
//! for an update and staging it, and showing a folder in the file manager. Restarting into a
//! staged update is the window's: it closes, and `open` starts the browser again once every
//! child process has been stopped and the profile closed.
//!
//! [`SystemHost`] is what the driver calls; tests give it a fake. [`RealSystem`] does it for
//! real:
//!
//! - The update check runs on a thread of its own (the browser asks at most once per 24 h,
//!   after the first frame): `resincore_update` looks for a newer signed release, downloads and
//!   verifies it and puts it in place of this executable (it runs from the next start). Each
//!   state goes back to the browser as an [`UpdateStatus`], which drives the update bar. Debug
//!   builds (tests, CI) never check: they answer [`UpdateStatus::Failed`], which shows nothing,
//!   so a test run cannot replace the binary under test with a release.
//! - A folder is shown with the system's own opener, `explorer` on Windows, `open` on macOS
//!   and `xdg-open` elsewhere, started as a plain process with the folder as its only
//!   argument (no shell, no `unsafe`; on Windows this is what `ShellExecuteW` with the folder
//!   does).

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;

use resincore_browser::UpdateStatus;
use resincore_update::{Channel, Updater};

/// Where the states of an update check go: the driver's queue, then a wake-up of its loop.
pub(crate) struct UpdateReport {
    pub(crate) tx: Sender<UpdateStatus>,
    pub(crate) wake: Option<Box<dyn Fn() + Send>>,
}

impl UpdateReport {
    /// Hand `status` to the browser.
    pub(crate) fn send(&self, status: UpdateStatus) {
        if self.tx.send(status).is_ok()
            && let Some(wake) = &self.wake
        {
            wake();
        }
    }
}

/// The system requests the window carries out (see the module docs).
pub(crate) trait SystemHost {
    /// Look for an update and report what happens to it, from any thread.
    fn check_for_update(&mut self, report: UpdateReport);

    /// Show `dir` in the file manager.
    fn open_folder(&mut self, dir: &Path) -> io::Result<()>;
}

/// The system requests carried out for real (see the module docs).
pub(crate) struct RealSystem {
    /// This executable, as found at start (an update renames the running file).
    exe: Option<PathBuf>,
}

impl RealSystem {
    /// Updates replace `exe` (`None`: no update is installed).
    pub(crate) fn new(exe: Option<PathBuf>) -> RealSystem {
        RealSystem { exe }
    }
}

impl SystemHost for RealSystem {
    fn check_for_update(&mut self, report: UpdateReport) {
        if cfg!(debug_assertions) {
            report.send(UpdateStatus::Failed);
            return;
        }
        let Some(exe) = self.exe.clone() else {
            report.send(UpdateStatus::Failed);
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("resincore-update".into())
            .spawn(move || report.send(check_and_stage(&exe, &report)));
        if let Err(e) = spawned {
            eprintln!("resincore: cannot check for updates: {e}");
        }
    }

    fn open_folder(&mut self, dir: &Path) -> io::Result<()> {
        if !dir.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is not a folder", dir.display()),
            ));
        }
        let mut child = Command::new(FOLDER_OPENER)
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        // Reaped on a thread: the opener may outlive this call (and `explorer` exits with 1
        // even when it opened the folder).
        let _ = std::thread::Builder::new()
            .name("resincore-open-folder".into())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }
}

/// The program that shows a folder.
const FOLDER_OPENER: &str = if cfg!(windows) {
    "explorer"
} else if cfg!(target_os = "macos") {
    "open"
} else {
    "xdg-open"
};

/// Check for an update; stage one that is found (reporting `Available` first). Returns the
/// final state.
fn check_and_stage(exe: &Path, report: &UpdateReport) -> UpdateStatus {
    let updater = Updater::new(Channel::Stable);
    let update = match updater.check() {
        Ok(None) => return UpdateStatus::UpToDate,
        Ok(Some(u)) => u,
        Err(e) => {
            eprintln!("resincore: update check: {e}");
            return UpdateStatus::Failed;
        }
    };
    let version = update.version.to_string();
    report.send(UpdateStatus::Available(version.clone()));
    match updater.install(&update, exe) {
        Ok(()) => UpdateStatus::Staged(version),
        Err(e) => {
            eprintln!("resincore: cannot install update {version}: {e}");
            UpdateStatus::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// A debug build answers at once, without the network, and with nothing to show.
    #[test]
    fn debug_builds_do_not_update() {
        if !cfg!(debug_assertions) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let mut sys = RealSystem::new(Some(PathBuf::from("resincore")));
        sys.check_for_update(UpdateReport { tx, wake: None });
        assert_eq!(rx.try_recv(), Ok(UpdateStatus::Failed));
    }

    /// Only an existing folder is handed to the opener.
    #[test]
    fn open_folder_needs_a_folder() {
        let mut sys = RealSystem::new(None);
        let missing =
            std::env::temp_dir().join(format!("resincore-no-such-folder-{}", std::process::id()));
        let e = sys.open_folder(&missing).expect_err("not a folder");
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    /// A report reaches the queue and wakes the loop.
    #[test]
    fn report_wakes() {
        let (tx, rx) = mpsc::channel();
        let (woke_tx, woke) = mpsc::channel();
        let report = UpdateReport {
            tx,
            wake: Some(Box::new(move || {
                let _ = woke_tx.send(());
            })),
        };
        report.send(UpdateStatus::Staged("9.9.9".into()));
        assert_eq!(rx.try_recv(), Ok(UpdateStatus::Staged("9.9.9".into())));
        assert_eq!(woke.try_recv(), Ok(()));
    }
}
