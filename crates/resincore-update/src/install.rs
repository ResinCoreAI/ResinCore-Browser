//! Replacing the running executable with a verified new binary.
//!
//! Strategy (no `unsafe`, no helper process):
//! 1. Write the new binary to `<stem>.new[.exe]` in the same directory (same
//!    volume, so renames are atomic), make it executable, and let the caller
//!    smoke-test it (e.g. run it with `--version`) before anything is touched.
//! 2. Rename the running `<exe>` to `<exe>.old`. Windows allows renaming a
//!    running image; it does not allow deleting or overwriting it.
//! 3. Rename `<exe>.new` to `<exe>`. If this fails, rename `.old` back.
//! 4. `<exe>.old` is removed by [`cleanup_previous`] on the next start.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn with_suffix(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    exe.with_file_name(name)
}

/// Staging path for the incoming binary: `resincore.exe` -> `resincore.new.exe`,
/// `resincore` -> `resincore.new` (keeps the extension so Windows will run it).
pub fn staging_path(exe: &Path) -> PathBuf {
    let stem = exe.file_stem().unwrap_or_default().to_os_string();
    let mut name = stem;
    name.push(".new");
    if let Some(ext) = exe.extension() {
        name.push(".");
        name.push(ext);
    }
    exe.with_file_name(name)
}

/// Path of the backup left by the previous update.
pub fn old_path(exe: &Path) -> PathBuf {
    with_suffix(exe, ".old")
}

/// Atomically install `bytes` as the executable at `exe`. `smoke_test` is
/// called with the staged file before the swap; an error aborts the update
/// and leaves the current executable untouched.
pub fn replace_executable(
    exe: &Path,
    bytes: &[u8],
    smoke_test: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let new = staging_path(exe);
    let old = old_path(exe);
    let _ = fs::remove_file(&new);
    {
        let mut f = fs::File::create(&new)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    if let Err(e) = copy_permissions(exe, &new).and_then(|()| smoke_test(&new)) {
        let _ = fs::remove_file(&new);
        return Err(e);
    }
    // A leftover .old from an earlier update may still exist; it must go
    // before we can rename onto that name on Windows.
    let _ = fs::remove_file(&old);
    if let Err(e) = fs::rename(exe, &old) {
        let _ = fs::remove_file(&new);
        return Err(e);
    }
    if let Err(e) = fs::rename(&new, exe) {
        // Roll back so the user keeps a working browser.
        let _ = fs::rename(&old, exe);
        let _ = fs::remove_file(&new);
        return Err(e);
    }
    Ok(())
}

#[cfg(unix)]
fn copy_permissions(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(from)
        .map(|m| m.permissions().mode())
        .unwrap_or(0o755);
    fs::set_permissions(to, fs::Permissions::from_mode(mode | 0o111))
}

#[cfg(not(unix))]
fn copy_permissions(_from: &Path, _to: &Path) -> io::Result<()> {
    Ok(())
}

/// Delete the `.old` backup left by a previous update, if any. Call early at
/// startup (it is a single cheap syscall when there is nothing to do).
pub fn cleanup_previous(exe: &Path) {
    let _ = fs::remove_file(old_path(exe));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_and_keeps_backup_then_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("resincore.exe");
        fs::write(&exe, b"v1").unwrap();
        replace_executable(&exe, b"v2", |_| Ok(())).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"v2");
        assert_eq!(fs::read(old_path(&exe)).unwrap(), b"v1");
        // A second update over an existing .old works.
        replace_executable(&exe, b"v3", |_| Ok(())).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"v3");
        assert_eq!(fs::read(old_path(&exe)).unwrap(), b"v2");
        cleanup_previous(&exe);
        assert!(!old_path(&exe).exists());
        assert!(!staging_path(&exe).exists());
    }

    #[test]
    fn failed_smoke_test_keeps_current_binary() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("resincore.exe");
        fs::write(&exe, b"v1").unwrap();
        let r = replace_executable(&exe, b"broken", |p| {
            assert_eq!(p, dir.path().join("resincore.new.exe"));
            Err(io::Error::other("does not start"))
        });
        assert!(r.is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"v1");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn missing_exe_fails_without_leaving_files() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("absent");
        assert!(replace_executable(&exe, b"x", |_| Ok(())).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
