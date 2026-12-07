//! Linux lockdown (ARCHITECTURE §5): user, network and IPC namespaces from the spawn (best
//! effort), then `no_new_privs`, Landlock and a seccomp-bpf allowlist in [`lockdown`].
//!
//! Order inside [`lockdown`]: everything that needs `/proc` or the environment is read first,
//! then `no_new_privs`, then Landlock (it needs `no_new_privs` and its own system calls, which
//! the filter does not allow), then the filter.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use resincore_platform::process::{Command, SpawnSandbox};

use crate::{
    NETWORK_DIR_ENV, Probe, ReadTarget, Role, SECCOMP_LOG_ENV, SandboxError, SandboxLevel, fail,
    ffi, role_name, seccomp,
};

/// The parent's user namespace (inode of `/proc/self/ns/user`), so the child can tell whether
/// it got a new one.
const PARENT_USERNS_ENV: &str = "RESINCORE_SANDBOX_PARENT_USERNS";
const USERNS_PATH: &str = "/proc/self/ns/user";

// Landlock file-system rights (`LANDLOCK_ACCESS_FS_*`).
const FS_WRITE_FILE: u64 = 1 << 1;
const FS_READ_FILE: u64 = 1 << 2;
const FS_READ_DIR: u64 = 1 << 3;
const FS_REMOVE_DIR: u64 = 1 << 4;
const FS_REMOVE_FILE: u64 = 1 << 5;
const FS_MAKE_DIR: u64 = 1 << 7;
const FS_MAKE_REG: u64 = 1 << 8;
const FS_REFER: u64 = 1 << 13;
const FS_TRUNCATE: u64 = 1 << 14;
// Landlock network rights (`LANDLOCK_ACCESS_NET_*`, ABI 4).
const NET_BIND_TCP: u64 = 1 << 0;
const NET_CONNECT_TCP: u64 = 1 << 1;
// Landlock scopes (`LANDLOCK_SCOPE_*`, ABI 6).
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

/// Read-only directories of the network process: name resolution, certificates, shared
/// libraries loaded on demand (NSS modules). Missing ones are skipped.
const NETWORK_READ_DIRS: [&str; 5] = ["/etc", "/usr", "/lib", "/lib64", "/run/systemd/resolve"];

/// Every file-system right the kernel's Landlock ABI knows.
fn fs_rights(abi: u32) -> u64 {
    match abi {
        0 => 0,
        // EXECUTE .. MAKE_SYM
        1 => (1 << 13) - 1,
        // + REFER
        2 => (1 << 14) - 1,
        // + TRUNCATE
        3 | 4 => (1 << 15) - 1,
        // + IOCTL_DEV
        _ => (1 << 16) - 1,
    }
}

pub(crate) fn prepare_spawn(cmd: &mut Command, role: Role) -> io::Result<()> {
    if role == Role::Renderer {
        // Best effort: without `/proc` the child cannot tell either, and reports the
        // namespaces as missing.
        if let Ok(m) = fs::metadata(USERNS_PATH) {
            cmd.env(PARENT_USERNS_ENV, m.ino().to_string());
            cmd.sandbox(SpawnSandbox {
                namespaces: true,
                ..SpawnSandbox::default()
            });
        }
    }
    Ok(())
}

/// Whether this process runs in a user namespace other than its parent's (the spawn enters
/// user, network and IPC namespaces together or none of them).
fn in_new_user_namespace() -> bool {
    let Some(parent) = std::env::var(PARENT_USERNS_ENV)
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return false;
    };
    fs::metadata(USERNS_PATH).is_ok_and(|m| m.ino() != parent)
}

pub(crate) fn lockdown(role: Role) -> Result<SandboxLevel, SandboxError> {
    let userns = role == Role::Renderer && in_new_user_namespace();
    let trap = std::env::var_os(SECCOMP_LOG_ENV).is_some_and(|v| v.to_str() == Some("1"));
    let program =
        seccomp::program_with(role, std::process::id(), trap).map_err(fail("seccomp filter"))?;
    let network_dir = match role {
        Role::Network => std::env::var_os(NETWORK_DIR_ENV).map(PathBuf::from),
        Role::Renderer => None,
    };
    ffi::set_no_new_privs().map_err(fail("no_new_privs"))?;
    let landlock = apply_landlock(role, network_dir.as_deref())?;
    if trap {
        ffi::install_denied_call_logger(role_name(role)).map_err(fail("seccomp log handler"))?;
    }
    ffi::seccomp_install(&program).map_err(fail("seccomp"))?;
    Ok(level(role, userns, landlock))
}

/// Applies the role's Landlock ruleset; `Ok(false)` if the kernel has no Landlock.
fn apply_landlock(role: Role, network_dir: Option<&Path>) -> Result<bool, SandboxError> {
    let Some(abi) = ffi::landlock_abi().map_err(fail("landlock version"))? else {
        return Ok(false);
    };
    let fs = fs_rights(abi);
    let net = if abi >= 4 {
        NET_BIND_TCP | NET_CONNECT_TCP
    } else {
        0
    };
    let ruleset = match role {
        // No rule at all: no file can be opened, no TCP port bound or connected, no
        // abstract socket outside the sandbox reached, no process outside it signalled.
        Role::Renderer => {
            let scoped = if abi >= 6 {
                SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL
            } else {
                0
            };
            ffi::Ruleset::create(fs, net, scoped).map_err(fail("landlock ruleset"))?
        }
        // Files only: TCP stays open, signals stay inside the sandbox.
        Role::Network => {
            let scoped = if abi >= 6 { SCOPE_SIGNAL } else { 0 };
            let ruleset = ffi::Ruleset::create(fs, 0, scoped).map_err(fail("landlock ruleset"))?;
            for dir in NETWORK_READ_DIRS {
                match ruleset.allow_beneath(Path::new(dir), (FS_READ_FILE | FS_READ_DIR) & fs) {
                    Ok(()) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) => {}
                    Err(e) => return Err(fail("landlock read directory")(e)),
                }
            }
            if let Some(dir) = network_dir {
                let write = FS_READ_FILE
                    | FS_READ_DIR
                    | FS_WRITE_FILE
                    | FS_REMOVE_DIR
                    | FS_REMOVE_FILE
                    | FS_MAKE_DIR
                    | FS_MAKE_REG
                    | FS_REFER
                    | FS_TRUNCATE;
                ruleset
                    .allow_beneath(dir, write & fs)
                    .map_err(fail("landlock network directory"))?;
            }
            ruleset
        }
    };
    ruleset.restrict_self().map_err(fail("landlock restrict"))?;
    Ok(true)
}

/// What ARCHITECTURE §5 asks for and this process did not get. pid and mount namespaces
/// (with an empty root) are not implemented yet, so a renderer is never `Full`.
fn level(role: Role, userns: bool, landlock: bool) -> SandboxLevel {
    match (role, userns, landlock) {
        (Role::Renderer, true, true) => SandboxLevel::Reduced("pid/mount namespace"),
        (Role::Renderer, true, false) => SandboxLevel::Reduced("pid/mount namespace, landlock"),
        (Role::Renderer, false, true) => SandboxLevel::Reduced("user namespace"),
        (Role::Renderer, false, false) => SandboxLevel::Reduced("user namespace, landlock"),
        (Role::Network, _, true) => SandboxLevel::Full,
        (Role::Network, _, false) => SandboxLevel::Reduced("landlock"),
    }
}

/// The executable itself: readable by the user, not after lockdown.
pub(crate) fn default_read_target() -> Option<ReadTarget> {
    std::env::current_exe().ok().map(ReadTarget::File)
}

/// No Linux-only probes.
pub(crate) struct ExtraProbes;

impl ExtraProbes {
    pub(crate) fn prepare(_role: Role, _log: &mut dyn FnMut(&str)) -> Self {
        ExtraProbes
    }

    pub(crate) fn run(self, _log: &mut dyn FnMut(&str)) -> Vec<Probe> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rights_grow_with_the_abi() {
        assert_eq!(fs_rights(1) & FS_REFER, 0);
        assert_ne!(fs_rights(2) & FS_REFER, 0);
        assert_eq!(fs_rights(2) & FS_TRUNCATE, 0);
        assert_ne!(fs_rights(3) & FS_TRUNCATE, 0);
        assert_eq!(fs_rights(4), fs_rights(3));
        assert_eq!(fs_rights(5), (1 << 16) - 1);
        assert_eq!(fs_rights(9), fs_rights(5));
    }

    #[test]
    fn renderer_is_never_full() {
        for userns in [false, true] {
            for landlock in [false, true] {
                assert_ne!(level(Role::Renderer, userns, landlock), SandboxLevel::Full);
            }
        }
        assert_eq!(level(Role::Network, false, true), SandboxLevel::Full);
        assert_eq!(
            level(Role::Renderer, false, true),
            SandboxLevel::Reduced("user namespace")
        );
    }
}
