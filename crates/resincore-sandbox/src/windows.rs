//! Windows lockdown (ARCHITECTURE §5): AppContainer, job object, low integrity and mitigation
//! policies. Everything that has to exist from the child's first instruction is set by
//! [`prepare_spawn`] through `resincore-platform`; [`lockdown`] verifies it from inside and
//! switches on the mitigations that would get in the way of start-up code.

use std::io;
use std::path::PathBuf;

use resincore_platform::process::{Command, SpawnSandbox};

use crate::{
    Probe, ReadTarget, Role, SandboxError, SandboxLevel, WIN32K_LOCKDOWN, app_container_name, fail,
    ffi, outcome,
};

/// `SECURITY_MANDATORY_LOW_RID`.
const LOW_INTEGRITY_RID: u32 = 0x1000;

pub(crate) fn prepare_spawn(cmd: &mut Command, role: Role) -> io::Result<()> {
    let renderer = role == Role::Renderer;
    cmd.sandbox(SpawnSandbox {
        app_container: renderer.then(|| app_container_name(role).to_owned()),
        job: true,
        mitigations: true,
        win32k_lockdown: renderer && WIN32K_LOCKDOWN,
        namespaces: false,
    });
    Ok(())
}

fn refused(step: &'static str, why: String) -> SandboxError {
    SandboxError {
        step,
        source: io::Error::other(why),
    }
}

pub(crate) fn lockdown(role: Role) -> Result<SandboxLevel, SandboxError> {
    let token = ffi::token_state().map_err(fail("token query"))?;
    if role == Role::Renderer {
        if !token.app_container {
            return Err(refused(
                "AppContainer",
                "the process is not in an AppContainer (it was not spawned after prepare_spawn)"
                    .to_owned(),
            ));
        }
        if token.capability_count != 0 {
            return Err(refused(
                "AppContainer capabilities",
                format!("the token holds {} capabilities", token.capability_count),
            ));
        }
        if token.integrity_rid > LOW_INTEGRITY_RID {
            return Err(refused(
                "integrity level",
                format!("integrity level {:#x} is above low", token.integrity_rid),
            ));
        }
    }
    ffi::check_job().map_err(fail("job object"))?;
    for (step, policy, bits) in ffi::RUNTIME_MITIGATIONS {
        ffi::ensure_mitigation(policy, bits).map_err(fail(step))?;
    }
    let level = match role {
        Role::Renderer if WIN32K_LOCKDOWN => {
            let (step, policy, bits) = ffi::WIN32K_MITIGATION;
            ffi::ensure_mitigation(policy, bits).map_err(fail(step))?;
            SandboxLevel::Full
        }
        Role::Renderer => SandboxLevel::Reduced("win32k"),
        // ARCHITECTURE §5 asks for a restricted token limited to the cache directory; the
        // network process has the job and the mitigations only.
        Role::Network => SandboxLevel::Reduced("restricted token"),
    };
    Ok(level)
}

/// The user's profile directory: readable by the user, not by an AppContainer.
pub(crate) fn default_read_target() -> Option<ReadTarget> {
    std::env::var_os("USERPROFILE").map(|p| ReadTarget::Dir(PathBuf::from(p)))
}

/// The registry probe, renderer only: the network process is not confined to an
/// AppContainer yet (its level says so), and the probe would really write a key there.
pub(crate) struct ExtraProbes {
    registry: bool,
}

impl ExtraProbes {
    pub(crate) fn prepare(role: Role, _log: &mut dyn FnMut(&str)) -> Self {
        ExtraProbes {
            registry: role == Role::Renderer,
        }
    }

    pub(crate) fn run(self, log: &mut dyn FnMut(&str)) -> Vec<Probe> {
        if !self.registry {
            return Vec::new();
        }
        vec![outcome("registry write", ffi::registry_write_probe(), log)]
    }
}
