//! Fuzz target `js_lexer` (phase-2 design §13): the standalone tokenizer on hostile text, as a
//! script and as a module. Never panics; tokens are in source order, inside the source and on
//! character boundaries; the stream ends with exactly one end-of-input token.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_script::ParseLimits;
use resincore_script::lexer::{Tok, tokenize};

fuzz_target!(|data: &[u8]| {
    let Ok(src) = std::str::from_utf8(data) else {
        return;
    };
    let limits = ParseLimits {
        max_source_len: 256 * 1024,
        max_tokens: 100_000,
        ..ParseLimits::default()
    };
    for module in [false, true] {
        match tokenize(src, &limits, module) {
            Ok(tokens) => {
                assert!(tokens.len() <= limits.max_tokens as usize + 1);
                let mut prev_end = 0u32;
                for (i, t) in tokens.iter().enumerate() {
                    assert!(prev_end <= t.start && t.start <= t.end, "{t:?}");
                    assert!(t.end as usize <= src.len());
                    assert!(src.is_char_boundary(t.start as usize));
                    assert!(src.is_char_boundary(t.end as usize));
                    assert_eq!(t.kind == Tok::Eof, i + 1 == tokens.len(), "{t:?}");
                    prev_end = t.end;
                }
            }
            Err(e) => assert!(e.offset as usize <= src.len(), "{e}"),
        }
    }
});
