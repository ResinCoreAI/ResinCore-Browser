//! Child-process roles (phase-3 design §13.2): `resincore --type=renderer ...` and
//! `resincore --type=net ...`. Dispatched at the top of `main`, before the window, the
//! profile or the updater are touched.
//!
//! P1 status: the dispatch only; every role exits with a usage error. WP-MP writes the
//! renderer and network loops, WP-SB the `--sandbox-selftest` mode.

use std::process::ExitCode;

use crate::dump::EXIT_USAGE;

/// Run the child role named by a `--type=` first argument; `None` when this is the browser.
pub(crate) fn dispatch() -> Option<ExitCode> {
    let first = std::env::args().nth(1)?;
    let role = first.strip_prefix("--type=")?;
    eprintln!("resincore: child role {role:?} is not implemented yet");
    Some(ExitCode::from(EXIT_USAGE))
}
