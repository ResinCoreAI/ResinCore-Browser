#![no_main]
//! Fuzz target `html_fragment` (phase-1 design §13).
//!
//! Input: byte 0 picks the context element from `CONTEXTS` (low 5 bits), the scripting flag
//! (bit 6) and quirks mode (bit 7); bytes 1..3 pick a split point; the rest is the fragment
//! (lossy UTF-8), parsed with `parse_fragment` under small limits.
//! Invariants: no panic; `check_invariants()` holds; `node_count` stays within the node limit;
//! `write_html5lib_tree` succeeds; parsing again gives the same tree (deterministic), and
//! feeding the text to `Parser::new_fragment` in two chunks split at the chosen point gives
//! the same tree too.

use libfuzzer_sys::fuzz_target;
use resincore_dom::{debug, DomLimits, Namespace, QuirksMode};
use resincore_html::{parse_fragment, FragmentContext, ParseLimits, ParseOptions, ParseOutput, Parser};

const MAX_NODES: u32 = 20_000;

const CONTEXTS: &[(Namespace, &str)] = &[
    (Namespace::Html, "div"),
    (Namespace::Html, "body"),
    (Namespace::Html, "html"),
    (Namespace::Html, "head"),
    (Namespace::Html, "table"),
    (Namespace::Html, "tbody"),
    (Namespace::Html, "tr"),
    (Namespace::Html, "td"),
    (Namespace::Html, "caption"),
    (Namespace::Html, "colgroup"),
    (Namespace::Html, "select"),
    (Namespace::Html, "option"),
    (Namespace::Html, "template"),
    (Namespace::Html, "frameset"),
    (Namespace::Html, "title"),
    (Namespace::Html, "textarea"),
    (Namespace::Html, "style"),
    (Namespace::Html, "script"),
    (Namespace::Html, "noscript"),
    (Namespace::Html, "plaintext"),
    (Namespace::Html, "form"),
    (Namespace::Html, "p"),
    (Namespace::Html, "x-custom"),
    (Namespace::Svg, "svg"),
    (Namespace::Svg, "foreignObject"),
    (Namespace::Svg, "path"),
    (Namespace::MathMl, "math"),
    (Namespace::MathMl, "mi"),
    (Namespace::MathMl, "annotation-xml"),
];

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
    if data.len() < 3 {
        return;
    }
    let (namespace, local_name) = CONTEXTS[usize::from(data[0] & 0x1f) % CONTEXTS.len()];
    let context = FragmentContext {
        namespace,
        local_name,
        quirks_mode: if data[0] & 0x80 != 0 {
            QuirksMode::Quirks
        } else {
            QuirksMode::NoQuirks
        },
    };
    let opts = options(data[0] & 0x40 != 0);
    let split = usize::from(u16::from_le_bytes([data[1], data[2]]));
    let text = String::from_utf8_lossy(&data[3..]);

    let a = parse_fragment(&text, &context, &opts);
    let tree_a = check(&a);
    let b = parse_fragment(&text, &context, &opts);
    assert_eq!(tree_a, check(&b), "parse is not deterministic");

    let mut at = split % (text.len() + 1);
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let mut parser = Parser::new_fragment(&opts, &context);
    parser.feed(&text[..at]);
    parser.feed(&text[at..]);
    let c = parser.finish();
    assert_eq!(tree_a, check(&c), "split feeding changed the tree");
    assert_eq!(a.truncated, c.truncated, "split feeding changed truncation");
});
