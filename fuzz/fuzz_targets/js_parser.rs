//! Fuzz target `js_parser` (phase-2 design §13): the parser on hostile text, as a script and
//! as a module. Never panics or overflows the stack; errors point inside the source; a parsed
//! tree is a tree (every node reached at most once from the root), spans lie inside the source
//! and the iterative dump succeeds.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_script::{ParseLimits, parse_module, parse_script};

fuzz_target!(|data: &[u8]| {
    let Ok(src) = std::str::from_utf8(data) else {
        return;
    };
    let limits = ParseLimits {
        max_source_len: 256 * 1024,
        ..ParseLimits::default()
    };
    for module in [false, true] {
        let r = if module {
            parse_module(src, &limits)
        } else {
            parse_script(src, &limits)
        };
        let ast = match r {
            Ok(ast) => ast,
            Err(e) => {
                assert!(e.offset as usize <= src.len(), "{e}");
                continue;
            }
        };
        assert_eq!(ast.is_module(), module);
        let count = ast.nodes().len();
        let mut seen = vec![false; count];
        let mut stack = vec![ast.root()];
        let mut children = Vec::new();
        while let Some(id) = stack.pop() {
            assert!(id.index() < count);
            assert!(!seen[id.index()], "node reached twice");
            seen[id.index()] = true;
            let span = ast.node(id).span;
            assert!(span.start <= span.end && span.end as usize <= src.len());
            children.clear();
            ast.children(id, &mut children);
            stack.extend_from_slice(&children);
        }
        let _ = ast.dump();
    }
});
