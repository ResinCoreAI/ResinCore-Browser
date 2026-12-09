//! The local time zone of `Date` and `Intl` in the page's scripts.
//!
//! The browser process takes it from `RESINCORE_TZ` when that is set (a
//! `resincore_script::vm::TimeZone` spec: `UTC`, a fixed offset such as `+07:00`, or
//! `<IANA name>|<POSIX TZ>...`), else from the OS (`resincore_platform::timezone`). Renderer
//! processes never read the OS: the browser passes them its spec in `RESINCORE_TZ`.

use std::sync::OnceLock;

use resincore_script::vm::{TimeZone, set_local_time_zone};

/// The environment variable that overrides the local time zone (and carries it to children).
pub(crate) const TZ_ENV: &str = "RESINCORE_TZ";

/// The spec in force, once [`init`] found one.
static SPEC: OnceLock<String> = OnceLock::new();

/// Sets the engine's local time zone: `RESINCORE_TZ` if it is set and valid, else (unless
/// `child`) the OS's; UTC when neither gives one.
pub(crate) fn init(child: bool) {
    if let Ok(s) = std::env::var(TZ_ENV)
        && !s.trim().is_empty()
    {
        match TimeZone::parse(&s) {
            Some(tz) => return install(tz, s),
            None => eprintln!("resincore: ignoring {TZ_ENV}={s:?}: not a time zone"),
        }
    }
    if child {
        return;
    }
    if let Some(spec) = resincore_platform::timezone::os_time_zone_spec()
        && let Some(tz) = TimeZone::parse(&spec)
    {
        install(tz, spec);
    }
}

fn install(tz: TimeZone, spec: String) {
    set_local_time_zone(tz);
    let _ = SPEC.set(spec);
}

/// The spec [`init`] installed, for the child processes' `RESINCORE_TZ`.
pub(crate) fn spec() -> Option<&'static str> {
    SPEC.get().map(String::as_str)
}
