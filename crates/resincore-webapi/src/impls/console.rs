//! The `console` namespace (Console Standard): messages go to [`HostHooks::console`].
//!
//! [`HostHooks::console`]: crate::HostHooks::console

use resincore_script::vm::{Exception, Runtime, Value};

use super::with_state;
use crate::hooks::ConsoleLevel;

/// Longest message passed to the host (longer ones are cut, marked with `…`).
const MAX_MESSAGE: usize = 64 * 1024;

/// Format the arguments like `Logger` without format specifiers: strings as they are,
/// other values described without running user code, separated by spaces.
fn format(rt: &mut Runtime, data: &[Value]) -> String {
    let mut out = String::new();
    for (i, &v) in data.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        match rt.string_contents(v) {
            Some(s) => out.push_str(&s),
            None => out.push_str(&rt.display(v)),
        }
        if out.len() > MAX_MESSAGE {
            let mut cut = MAX_MESSAGE;
            while !out.is_char_boundary(cut) {
                cut -= 1;
            }
            out.truncate(cut);
            out.push('…');
            break;
        }
    }
    out
}

fn emit(rt: &mut Runtime, level: ConsoleLevel, data: &[Value]) -> Result<(), Exception> {
    let msg = format(rt, data);
    with_state(rt, |s| s.hooks.console(level, &msg))
}

pub(crate) fn assert(rt: &mut Runtime, condition: bool, data: Vec<Value>) -> Result<(), Exception> {
    if condition {
        return Ok(());
    }
    let rest = format(rt, &data);
    let msg = if rest.is_empty() {
        "Assertion failed".to_string()
    } else {
        format!("Assertion failed: {rest}")
    };
    with_state(rt, |s| s.hooks.console(ConsoleLevel::Error, &msg))
}

pub(crate) fn debug(rt: &mut Runtime, data: Vec<Value>) -> Result<(), Exception> {
    emit(rt, ConsoleLevel::Debug, &data)
}

pub(crate) fn error(rt: &mut Runtime, data: Vec<Value>) -> Result<(), Exception> {
    emit(rt, ConsoleLevel::Error, &data)
}

pub(crate) fn info(rt: &mut Runtime, data: Vec<Value>) -> Result<(), Exception> {
    emit(rt, ConsoleLevel::Info, &data)
}

pub(crate) fn log(rt: &mut Runtime, data: Vec<Value>) -> Result<(), Exception> {
    emit(rt, ConsoleLevel::Log, &data)
}

pub(crate) fn warn(rt: &mut Runtime, data: Vec<Value>) -> Result<(), Exception> {
    emit(rt, ConsoleLevel::Warn, &data)
}
