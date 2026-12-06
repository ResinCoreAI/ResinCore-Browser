//! Persistent updater state (last check time, user preferences).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// File name inside the state directory.
pub const STATE_FILE: &str = "update-state.json";

/// What the updater remembers between runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateState {
    /// Unix seconds of the last completed check.
    pub last_check_unix: u64,
    /// Newest version seen on the last check, if newer than the running one.
    pub available_version: Option<String>,
    /// A version the user chose to skip.
    pub skipped_version: Option<String>,
    /// Disable the automatic background check (manual checks still work).
    pub auto_check_disabled: bool,
}

impl UpdateState {
    /// Load from `dir`, falling back to defaults on any error (a corrupt
    /// state file must never break startup).
    pub fn load(dir: &Path) -> UpdateState {
        fs::read(dir.join(STATE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Write to `dir` (via a temp file + rename, so it is never half-written).
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("{STATE_FILE}.tmp"));
        fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?,
        )?;
        fs::rename(tmp, dir.join(STATE_FILE))
    }

    /// Whether an automatic check is due, given the minimum interval.
    pub fn check_due(&self, now_unix: u64, interval_secs: u64) -> bool {
        !self.auto_check_disabled
            && (now_unix < self.last_check_unix || now_unix - self.last_check_unix >= interval_secs)
    }
}

/// Current Unix time in seconds.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The per-user state directory for ResinCore Browser.
///
/// Windows: `%LOCALAPPDATA%\ResinCore`; macOS: `~/Library/Application Support/ResinCore`;
/// other Unix: `$XDG_STATE_HOME/resincore` or `~/.local/state/resincore`.
pub fn default_state_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("LOCALAPPDATA").map(|p| p.join("ResinCore"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|p| p.join("Library/Application Support/ResinCore"))
    } else {
        env("XDG_STATE_HOME")
            .map(|p| p.join("resincore"))
            .or_else(|| env("HOME").map(|p| p.join(".local/state/resincore")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_corruption_tolerance() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(UpdateState::load(dir.path()), UpdateState::default());
        let s = UpdateState {
            last_check_unix: 42,
            available_version: Some("1.0.0".into()),
            ..Default::default()
        };
        s.save(dir.path()).unwrap();
        assert_eq!(UpdateState::load(dir.path()), s);
        fs::write(dir.path().join(STATE_FILE), b"{not json").unwrap();
        assert_eq!(UpdateState::load(dir.path()), UpdateState::default());
    }

    #[test]
    fn due_logic() {
        let s = UpdateState {
            last_check_unix: 1000,
            ..Default::default()
        };
        assert!(!s.check_due(1500, 3600));
        assert!(s.check_due(4600, 3600));
        assert!(s.check_due(10, 3600), "clock moved backwards");
        let off = UpdateState {
            auto_check_disabled: true,
            ..Default::default()
        };
        assert!(!off.check_due(u64::MAX, 1));
    }
}
