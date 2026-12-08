//! Fuzz target `js_json` (phase-4 design §15): `JSON.parse` on hostile text, and a stringify
//! round trip of whatever parses: `JSON.stringify(JSON.parse(s))` parses back to the same text.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_script::vm::{Runtime, RuntimeLimits};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let mut rt = Runtime::new(RuntimeLimits {
        max_steps: Some(1_000_000),
        max_heap_bytes: 32 * 1024 * 1024,
        ..RuntimeLimits::default()
    });
    // The input travels as a JSON string literal, so any text reaches JSON.parse unchanged.
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                quoted.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    let script = format!(
        "var s = {quoted}; var r; try {{ var a = JSON.stringify(JSON.parse(s)); \
         var b = JSON.stringify(JSON.parse(a)); r = a === b ? 'same' : 'differs'; }} \
         catch (e) {{ r = e instanceof SyntaxError || e instanceof RangeError ? 'error' : 'bad ' + e; }} r"
    );
    if let Ok(v) = rt.eval_script(&script) {
        let shown = rt.display(v);
        assert!(shown == "same" || shown == "error", "{shown}");
    }
});
