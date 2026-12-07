#![no_main]
//! Fuzz target `dump_render` (phase-1 design §13).
//!
//! Input: byte 0 picks the wrap width, byte 1 the options (link mode, scripting, a small
//! output limit, a small depth limit, a base URL), the rest is HTML (lossy UTF-8).
//!
//! The document comes from `resincore_html::parse_str` with the scripting flag of the options,
//! as `resincore dump` builds it.
//!
//! Invariants: `render_text` finishes; the output is UTF-8, has no control characters other
//! than `\n` and `\t`, ends with `\n` when non-empty, and its size matches `RenderStats` and
//! stays within `max_output_bytes`; rendering twice gives the same bytes; `write_tree`
//! finishes.

use libfuzzer_sys::fuzz_target;
use resincore_dump::{LinkMode, TextOptions, render_text, write_tree};
use resincore_html::ParseOptions;

fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let width = u16::from(data[0]);
    let flags = data[1];
    let html = String::from_utf8_lossy(&data[2..]);

    let scripting = flags & 8 != 0;
    let doc = resincore_html::parse_str(
        &html,
        &ParseOptions {
            scripting,
            ..ParseOptions::default()
        },
    )
    .document;

    let options = TextOptions {
        width,
        links: if flags & 1 != 0 {
            LinkMode::None
        } else {
            LinkMode::Numbered
        },
        base_url: (flags & 2 != 0)
            .then(|| resincore_url::Url::parse("https://example.com/a/b.html").ok())
            .flatten(),
        max_output_bytes: if flags & 4 != 0 { 512 } else { 1 << 20 },
        scripting,
        max_depth: if flags & 16 != 0 { 8 } else { 4096 },
    };
    let mut out = Vec::new();
    let stats = render_text(&doc, &options, &mut out).expect("Vec never fails");
    assert_eq!(stats.bytes, out.len() as u64);
    assert!(stats.bytes <= options.max_output_bytes);
    assert_eq!(
        stats.lines,
        out.iter().filter(|&&b| b == b'\n').count() as u64
    );
    let text = std::str::from_utf8(&out).expect("output is UTF-8");
    assert!(text.is_empty() || text.ends_with('\n'));
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n' && c != '\t'),
        "control character in output"
    );

    let mut again = Vec::new();
    let stats2 = render_text(&doc, &options, &mut again).expect("Vec never fails");
    assert_eq!(out, again);
    assert_eq!(stats, stats2);

    let mut tree = Vec::new();
    write_tree(&doc, &mut tree).expect("Vec never fails");
});
