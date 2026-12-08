//! Fuzz target `js_compile` (phase-4 design §15): hostile source through the parser and the
//! bytecode compiler, as a script and as strict eval code. Never panics; a source that parses
//! either compiles or reports a bounded error (register or nesting limits).
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_script::vm::{EvalError, Runtime, RuntimeLimits};

fuzz_target!(|data: &[u8]| {
    let Ok(src) = std::str::from_utf8(data) else {
        return;
    };
    // `max_steps: Some(0)` stops at the first loop back-edge or call: little more than
    // compilation runs.
    let mut rt = Runtime::new(RuntimeLimits {
        max_steps: Some(0),
        ..RuntimeLimits::default()
    });
    for text in [src.to_string(), format!("\"use strict\";\n{src}")] {
        match rt.eval_script(&text) {
            Ok(_) | Err(EvalError::Terminated(_) | EvalError::Thrown { .. }) => {}
            Err(EvalError::Syntax(e)) => assert!(e.offset as usize <= text.len(), "{e}"),
        }
    }
});
