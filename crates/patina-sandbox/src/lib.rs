//! Per-OS lockdown of renderer and network processes and the escape self-test (phase-3
//! design §14). Wave B.
//!
//! P1 status: the API only. [`prepare_spawn`] does nothing, [`lockdown`] reports
//! [`SandboxLevel::None`], and [`selftest`] runs no probe. WP-SB fills them in.

use std::fmt;
use std::io;

use patina_platform::process::Command;

/// The kind of child process being locked down.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Role {
    /// A renderer: no files, no network, no new processes.
    Renderer,
    /// The network service: network and the profile's cache directory only.
    Network,
}

/// How much of the design's lockdown a process got (shown on `patina://sandbox`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SandboxLevel {
    /// Everything ARCHITECTURE §5 lists for the role and OS.
    Full,
    /// Part of it; the string names what is missing (for example `"win32k"` or
    /// `"user namespace"`).
    Reduced(&'static str),
    /// No lockdown.
    None,
}

/// Why a lockdown failed. A renderer that gets this must not take web content.
#[derive(Debug)]
pub struct SandboxError {
    /// What was being applied.
    pub step: &'static str,
    /// The OS error.
    pub source: io::Error,
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sandbox step {} failed: {}", self.step, self.source)
    }
}

impl std::error::Error for SandboxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Set what must be set when the child is created (on Windows: AppContainer, job object,
/// integrity level, mitigation policies). Called by the browser before every spawn.
pub fn prepare_spawn(cmd: &mut Command, role: Role) -> io::Result<()> {
    let _ = (cmd, role);
    Ok(())
}

/// Lock the calling process down for `role`. Called by the child after the handshake and
/// before the first byte of web content.
pub fn lockdown(role: Role) -> Result<SandboxLevel, SandboxError> {
    let _ = role;
    Ok(SandboxLevel::None)
}

/// One escape attempt of the self-test and whether the sandbox stopped it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Probe {
    /// What was tried (for example `"open file"`).
    pub name: &'static str,
    /// Whether the attempt failed, as it must.
    pub blocked: bool,
}

/// The result of `resincore --type=renderer --sandbox-selftest`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SelftestReport {
    /// The level [`lockdown`] reported.
    pub level: SandboxLevel,
    /// Every escape attempt.
    pub probes: Vec<Probe>,
}

/// Lock down for `role`, then try to escape (files, sockets, processes, registry or
/// keychain) and report each attempt.
pub fn selftest(role: Role) -> SelftestReport {
    let level = lockdown(role).unwrap_or(SandboxLevel::None);
    SelftestReport {
        level,
        probes: Vec::new(),
    }
}
