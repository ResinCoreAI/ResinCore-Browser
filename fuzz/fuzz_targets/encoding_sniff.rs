#![no_main]
//! Fuzz target `encoding_sniff` (phase-1 design §13).
//!
//! Any bytes: `sniff` and `prescan_meta` finish and return a named encoding, and the result
//! does not depend on bytes after position 1024 unless the UTF-8 heuristic decided.

use libfuzzer_sys::fuzz_target;
use resincore_encoding::{Encoding, PRESCAN_LIMIT, SniffInput, Source, prescan_meta, sniff};

fuzz_target!(|data: &[u8]| {
    let meta = prescan_meta(data);
    if let Some(e) = meta {
        assert!(!e.name().is_empty());
        assert!(Encoding::all().contains(&e));
    }
    let head = &data[..data.len().min(PRESCAN_LIMIT)];
    assert_eq!(meta, prescan_meta(head), "prescan read past 1024 bytes");

    let full = sniff(&SniffInput { bytes: data, ..SniffInput::default() });
    assert!(!full.encoding.name().is_empty());
    let cut = sniff(&SniffInput { bytes: head, ..SniffInput::default() });
    if full.source != Source::Utf8Heuristic && cut.source != Source::Utf8Heuristic {
        assert_eq!(full, cut, "sniff depends on bytes after 1024");
    }

    // The first line also serves as transport label, host and locale.
    let line = data.split(|&b| b == b'\n').next().unwrap_or_default();
    let text = std::str::from_utf8(line).unwrap_or("");
    let with_labels = sniff(&SniffInput {
        bytes: data,
        override_label: None,
        transport_label: Some(line),
        host: Some(text),
        locale: Some(text),
    });
    assert!(!with_labels.encoding.name().is_empty());
});
