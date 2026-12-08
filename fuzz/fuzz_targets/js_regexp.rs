//! Fuzz target `js_regexp` (phase-4 design §15): hostile pattern, flags and input through the
//! RegExp engine with its step budget. Compiling and matching must not panic, a pattern that
//! compiles passes the early-error check, and every match lies inside the input.
//!
//! Input: the first byte holds the flags (one bit each for `d g i m s u y`), then the pattern
//! and the subject separated by the first NUL byte, both UTF-8 (lossy) read as UTF-16.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_script::regexp::{Flags, Regex};

/// Matches per input: a global scan advances through the subject at most this many times.
const MAX_EXECS: usize = 8;

fuzz_target!(|data: &[u8]| {
    let Some((&bits, rest)) = data.split_first() else {
        return;
    };
    let flags = Flags {
        has_indices: bits & 1 != 0,
        global: bits & 2 != 0,
        ignore_case: bits & 4 != 0,
        multiline: bits & 8 != 0,
        dot_all: bits & 16 != 0,
        unicode: bits & 32 != 0,
        sticky: bits & 64 != 0,
    };
    let (pattern, subject) = match rest.iter().position(|&b| b == 0) {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, &[][..]),
    };
    let pattern: Vec<u16> = String::from_utf8_lossy(pattern).encode_utf16().collect();
    let subject: Vec<u16> = String::from_utf8_lossy(subject).encode_utf16().collect();
    let Ok(re) = Regex::new(&pattern, flags) else {
        return;
    };
    assert!(Regex::check(&pattern, flags).is_ok(), "compiled but fails the early-error check");
    let mut at = 0;
    for _ in 0..MAX_EXECS {
        let Ok(Some(m)) = re.exec(&subject, at) else {
            return;
        };
        let (s, e) = m.group(0).expect("group 0 always participates");
        assert!(at <= s && s <= e && e <= subject.len(), "match {s}..{e} from {at}");
        if flags.sticky {
            assert_eq!(s, at, "a sticky match starts at lastIndex");
        }
        for g in 1..=re.groups() as usize {
            if let Some((gs, ge)) = m.group(g) {
                assert!(gs <= ge && ge <= subject.len(), "group {g} at {gs}..{ge}");
            }
        }
        at = if e > s { e } else { e + 1 };
        if at > subject.len() {
            return;
        }
    }
});
