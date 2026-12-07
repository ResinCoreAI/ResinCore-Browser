//! The renderer sandbox and the real binary (phase-3 design §14.2, §20.6). On Windows,
//! `resincore` is linked with its UI libraries delay-loaded (`build.rs`) so that it can start
//! with win32k system calls disabled from its first instruction, which is what a renderer
//! needs for win32k lockdown (`patina_sandbox::WIN32K_LOCKDOWN`). These tests start it that
//! way, alone and on top of the full renderer confinement.

#[cfg(windows)]
mod windows {
    use std::time::Duration;

    use patina_platform::process::SpawnSandbox;
    use patina_platform::{ChildProcess, Command, ExitStatus, Stdio};
    use patina_sandbox::{Role, prepare_spawn};

    /// Runs `resincore --version` under `sandbox` and returns how it ended.
    fn version_under(sandbox: SpawnSandbox) -> ExitStatus {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_resincore"));
        cmd.arg("--version").stdio(Stdio::Null).sandbox(sandbox);
        let mut child = ChildProcess::spawn(cmd).expect("spawn resincore");
        match child.wait_timeout(Duration::from_secs(60)).expect("wait") {
            Some(s) => s,
            None => {
                let _ = child.kill();
                panic!("resincore --version did not exit within 60 s");
            }
        }
    }

    fn assert_started(status: ExitStatus) {
        // 0xC0000142 (STATUS_DLL_INIT_FAILED) means a UI library was loaded at start-up.
        let shown = match status {
            ExitStatus::Code(c) => format!("exit code {:#x}", c as u32),
            other => format!("{other:?}"),
        };
        assert_eq!(status, ExitStatus::Code(0), "resincore ended with {shown}");
    }

    #[test]
    fn resincore_starts_with_win32k_lockdown() {
        assert_started(version_under(SpawnSandbox {
            win32k_lockdown: true,
            ..SpawnSandbox::default()
        }));
    }

    #[test]
    fn resincore_starts_as_a_locked_down_renderer() {
        let mut probe = Command::new(env!("CARGO_BIN_EXE_resincore"));
        prepare_spawn(&mut probe, Role::Renderer).expect("prepare_spawn");
        let mut sandbox = probe.sandbox_settings().clone();
        sandbox.win32k_lockdown = true;
        assert_started(version_under(sandbox));
    }
}
