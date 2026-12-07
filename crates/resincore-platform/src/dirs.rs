//! Per-user directories (phase-3 design §12.5): profile, cache and downloads.
//!
//! Paths are derived from environment variables only, through a lookup function, so tests pass
//! a fake environment and never see the real user profile (design §3 rule 3). Nothing here
//! creates a directory.
//!
//! | | Windows | macOS | Linux |
//! |---|---|---|---|
//! | profile | `%LOCALAPPDATA%\ResinCore\Profile` | `~/Library/Application Support/ResinCore/Profile` | `$XDG_DATA_HOME/resincore` or `~/.local/share/resincore` |
//! | cache | `%LOCALAPPDATA%\ResinCore\Cache` | `~/Library/Caches/ResinCore` | `$XDG_CACHE_HOME/resincore` or `~/.cache/resincore` |
//! | downloads | `%USERPROFILE%\Downloads` | `~/Downloads` | `~/Downloads` |
//!
//! The downloads folder ignores a user-relocated known folder (Windows) or `xdg-user-dirs`
//! (Linux); reading those needs OS calls that wave B can add.

use std::ffi::OsString;
use std::path::PathBuf;

/// Which operating system's layout to use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    /// Windows.
    Windows,
    /// macOS.
    MacOs,
    /// Linux and other XDG systems.
    Xdg,
}

impl Layout {
    /// The layout of the OS this was compiled for.
    pub fn current() -> Self {
        if cfg!(windows) {
            Layout::Windows
        } else if cfg!(target_os = "macos") {
            Layout::MacOs
        } else {
            Layout::Xdg
        }
    }
}

/// Which directory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Profile: history, bookmarks, cookies, session (`resincore-store`).
    Profile,
    /// HTTP cache.
    Cache,
    /// Where downloads go.
    Downloads,
}

/// The profile directory of the current user, from the real environment.
pub fn profile_dir() -> Option<PathBuf> {
    dir_from(Layout::current(), Kind::Profile, real_env)
}

/// The cache directory of the current user, from the real environment.
pub fn cache_dir() -> Option<PathBuf> {
    dir_from(Layout::current(), Kind::Cache, real_env)
}

/// The downloads directory of the current user, from the real environment.
pub fn downloads_dir() -> Option<PathBuf> {
    dir_from(Layout::current(), Kind::Downloads, real_env)
}

fn real_env(key: &str) -> Option<OsString> {
    std::env::var_os(key)
}

/// The directory of `kind` for `layout`, reading variables through `env`. Empty and relative
/// values are ignored (the XDG rule, applied everywhere). `None` when no variable gives a base.
pub fn dir_from(
    layout: Layout,
    kind: Kind,
    env: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let var = |k: &str| {
        env(k).map(PathBuf::from).filter(|p| match layout {
            Layout::Windows => is_windows_absolute(p),
            Layout::MacOs | Layout::Xdg => p.as_os_str().to_string_lossy().starts_with('/'),
        })
    };
    match (layout, kind) {
        (Layout::Windows, Kind::Profile) => {
            var("LOCALAPPDATA").map(|p| p.join("ResinCore").join("Profile"))
        }
        (Layout::Windows, Kind::Cache) => {
            var("LOCALAPPDATA").map(|p| p.join("ResinCore").join("Cache"))
        }
        (Layout::Windows, Kind::Downloads) => var("USERPROFILE").map(|p| p.join("Downloads")),
        (Layout::MacOs, Kind::Profile) => {
            var("HOME").map(|p| p.join("Library/Application Support/ResinCore/Profile"))
        }
        (Layout::MacOs, Kind::Cache) => var("HOME").map(|p| p.join("Library/Caches/ResinCore")),
        (Layout::MacOs | Layout::Xdg, Kind::Downloads) => var("HOME").map(|p| p.join("Downloads")),
        (Layout::Xdg, Kind::Profile) => var("XDG_DATA_HOME")
            .map(|p| p.join("resincore"))
            .or_else(|| var("HOME").map(|p| p.join(".local/share/resincore"))),
        (Layout::Xdg, Kind::Cache) => var("XDG_CACHE_HOME")
            .map(|p| p.join("resincore"))
            .or_else(|| var("HOME").map(|p| p.join(".cache/resincore"))),
    }
}

/// `C:\...` or `\\server\...` (so the Windows layout can be tested on any host).
fn is_windows_absolute(p: &std::path::Path) -> bool {
    let s = p.as_os_str().to_string_lossy();
    let b = s.as_bytes();
    let drive = b.len() >= 3
        && b.first().is_some_and(u8::is_ascii_alphabetic)
        && b.get(1) == Some(&b':')
        && matches!(b.get(2), Some(b'\\' | b'/'));
    drive || s.starts_with(r"\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(vars: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| OsString::from(*v))
        }
    }

    #[test]
    fn windows_layout() {
        let env = fake(&[
            ("LOCALAPPDATA", r"C:\Users\t\AppData\Local"),
            ("USERPROFILE", r"C:\Users\t"),
        ]);
        let p = dir_from(Layout::Windows, Kind::Profile, &env).unwrap();
        assert!(p.to_string_lossy().ends_with("Profile"));
        assert!(p.to_string_lossy().contains("ResinCore"));
        let d = dir_from(Layout::Windows, Kind::Downloads, &env).unwrap();
        assert!(d.to_string_lossy().ends_with("Downloads"));
        assert_eq!(dir_from(Layout::Windows, Kind::Cache, fake(&[])), None);
        assert_eq!(
            dir_from(
                Layout::Windows,
                Kind::Cache,
                fake(&[("LOCALAPPDATA", "relative")])
            ),
            None
        );
    }

    #[test]
    fn xdg_layout_prefers_xdg_vars_and_ignores_relative_ones() {
        let env = fake(&[
            ("XDG_DATA_HOME", "/data"),
            ("HOME", "/home/t"),
            ("XDG_CACHE_HOME", "rel"),
        ]);
        assert_eq!(
            dir_from(Layout::Xdg, Kind::Profile, &env),
            Some(PathBuf::from("/data/resincore"))
        );
        assert_eq!(
            dir_from(Layout::Xdg, Kind::Cache, &env),
            Some(PathBuf::from("/home/t/.cache/resincore"))
        );
        assert_eq!(
            dir_from(Layout::Xdg, Kind::Downloads, &env),
            Some(PathBuf::from("/home/t/Downloads"))
        );
        assert_eq!(
            dir_from(Layout::Xdg, Kind::Profile, fake(&[("HOME", "")])),
            None
        );
    }

    #[test]
    fn macos_layout() {
        let env = fake(&[("HOME", "/Users/t")]);
        assert_eq!(
            dir_from(Layout::MacOs, Kind::Cache, &env),
            Some(PathBuf::from("/Users/t/Library/Caches/ResinCore"))
        );
        assert!(dir_from(Layout::MacOs, Kind::Profile, &env).is_some());
    }
}
