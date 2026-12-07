#![no_main]
//! Fuzz target `html_tree` (phase-1 design §13).
//!
//! Input: bit 0 of byte 0 is the scripting flag, the rest of the bytes are the document,
//! parsed with `parse_bytes` under small limits.
//! Invariants: no panic; `check_invariants()` holds; `node_count` stays within the node limit;
//! `write_html5lib_tree` succeeds; parsing the same input again gives the same tree and the
//! same flags (the parse is deterministic).

use libfuzzer_sys::fuzz_target;
use resincore_dom::{debug, DomLimits};
use resincore_html::{parse_bytes, ByteInput, ParseLimits, ParseOptions, ParseOutput};

const MAX_NODES: u32 = 20_000;

fn options(scripting: bool) -> ParseOptions {
    ParseOptions {
        scripting,
        limits: ParseLimits {
            max_input_bytes: 1 << 20,
            max_depth: 128,
            max_errors: 64,
            dom: DomLimits {
                max_nodes: MAX_NODES,
                ..DomLimits::default()
            },
        },
        collect_errors: true,
    }
}

fn check(out: &ParseOutput) -> String {
    if let Err(e) = out.document.check_invariants() {
        panic!("invariant violated: {e}");
    }
    assert!(out.document.node_count() <= MAX_NODES, "node limit exceeded");
    let mut tree = String::new();
    debug::write_html5lib_tree(&out.document, out.document.root(), &mut tree)
        .expect("write_html5lib_tree");
    tree
}

fuzz_target!(|data: &[u8]| {
    let Some((&first, bytes)) = data.split_first() else {
        return;
    };
    let opts = options(first & 1 == 1);
    let input = ByteInput {
        bytes,
        ..ByteInput::default()
    };
    let a = parse_bytes(&input, &opts);
    let tree_a = check(&a);
    let b = parse_bytes(&input, &opts);
    let tree_b = check(&b);
    assert_eq!(tree_a, tree_b, "parse is not deterministic");
    assert_eq!(
        (a.encoding.name(), a.restarted, a.truncated, a.error_count),
        (b.encoding.name(), b.restarted, b.truncated, b.error_count),
        "parse flags are not deterministic"
    );
});
