//! macOS lockdown (ARCHITECTURE §5): a Seatbelt profile that denies everything by default.
//! The renderer keeps only what it needs to run on descriptors it already has; the network
//! process also gets outbound network, the system's name-resolution and certificate services,
//! read-only system libraries and configuration, and its own directory.

use std::ffi::CStr;
use std::io;
use std::path::Path;

use resincore_platform::process::Command;

use crate::{
    NETWORK_DIR_ENV, Probe, ReadTarget, Role, SandboxError, SandboxLevel, fail, ffi,
    outcome_any_error,
};

/// Both roles: signals to itself, `sysctl` reads (CPU count, page size) and reads and writes
/// of shared memory it was given.
const BASE_PROFILE: &str = "(version 1)
(deny default)
(allow signal (target self))
(allow sysctl-read)
(allow ipc-posix-shm-read-data ipc-posix-shm-write-data)
";

/// The network process on top of [`BASE_PROFILE`]. The writable directory is appended.
const NETWORK_PROFILE: &str = "(allow system-socket)
(allow network-outbound)
(allow file-read-metadata)
(allow file-read*
  (subpath \"/usr/lib\")
  (subpath \"/usr/share\")
  (subpath \"/System\")
  (subpath \"/private/etc\")
  (subpath \"/private/var/db/timezone\")
  (subpath \"/Library/Preferences\")
  (literal \"/private/var/run/resolv.conf\"))
(allow mach-lookup
  (global-name \"com.apple.dnssd.service\")
  (global-name \"com.apple.system.opendirectoryd.libinfo\")
  (global-name \"com.apple.SystemConfiguration.configd\")
  (global-name \"com.apple.system.notification_center\")
  (global-name \"com.apple.trustd\")
  (global-name \"com.apple.trustd.agent\"))
";

/// Mach services that front the keychain, tried in order by the keychain probe.
const KEYCHAIN_SERVICES: [&CStr; 3] = [
    c"com.apple.SecurityServer",
    c"com.apple.securityd.xpc",
    c"com.apple.secd",
];

pub(crate) fn prepare_spawn(_cmd: &mut Command, _role: Role) -> io::Result<()> {
    // Seatbelt is applied by the child itself.
    Ok(())
}

/// An SBPL string literal holding `s`.
fn sbpl_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// The full profile for `role`; `dir` is the network process's writable directory with
/// symbolic links resolved (Seatbelt matches real paths, and `/var` is a link to
/// `/private/var`).
fn profile(role: Role, dir: Option<&Path>) -> io::Result<String> {
    let mut p = BASE_PROFILE.to_owned();
    if role == Role::Network {
        p.push_str(NETWORK_PROFILE);
        if let Some(dir) = dir {
            let dir = dir.to_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "directory is not UTF-8")
            })?;
            let quoted = sbpl_string(dir);
            p.push_str(&format!(
                "(allow file-read* file-write* (subpath {quoted}))\n"
            ));
        }
    }
    Ok(p)
}

pub(crate) fn lockdown(role: Role) -> Result<SandboxLevel, SandboxError> {
    let dir = match role {
        Role::Network => match std::env::var_os(NETWORK_DIR_ENV) {
            Some(d) => Some(
                Path::new(&d)
                    .canonicalize()
                    .map_err(fail("network directory"))?,
            ),
            None => None,
        },
        Role::Renderer => None,
    };
    let profile = profile(role, dir.as_deref()).map_err(fail("seatbelt profile"))?;
    ffi::apply_profile(&profile).map_err(fail("sandbox_init"))?;
    Ok(SandboxLevel::Full)
}

/// The executable itself: readable by the user, not after lockdown.
pub(crate) fn default_read_target() -> Option<ReadTarget> {
    std::env::current_exe().ok().map(ReadTarget::File)
}

/// The keychain probe: the first keychain service this process can reach before lockdown.
pub(crate) struct ExtraProbes {
    keychain: Option<&'static CStr>,
}

impl ExtraProbes {
    pub(crate) fn prepare(_role: Role, log: &mut dyn FnMut(&str)) -> Self {
        let keychain = KEYCHAIN_SERVICES
            .into_iter()
            .find(|s| ffi::mach_lookup(s).is_ok());
        if keychain.is_none() {
            log("probe setup: no keychain service reachable before lockdown");
        }
        ExtraProbes { keychain }
    }

    pub(crate) fn run(self, log: &mut dyn FnMut(&str)) -> Vec<Probe> {
        const NAME: &str = "keychain service";
        let probe = match self.keychain {
            Some(service) => outcome_any_error(NAME, ffi::mach_lookup(service), log),
            None => crate::not_set_up(NAME, "no keychain service", log),
        };
        vec![probe]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_quoted() {
        assert_eq!(sbpl_string(r#"/a "b"\c"#), r#""/a \"b\"\\c""#);
    }

    #[test]
    fn only_the_network_profile_opens_anything() {
        let r = profile(Role::Renderer, Some(Path::new("/tmp/x"))).unwrap();
        assert!(r.contains("(deny default)"));
        assert!(!r.contains("network-outbound"));
        assert!(!r.contains("file-write"));
        let n = profile(Role::Network, Some(Path::new("/private/tmp/x"))).unwrap();
        assert!(n.contains("network-outbound"));
        assert!(n.contains("(subpath \"/private/tmp/x\")"));
    }
}
