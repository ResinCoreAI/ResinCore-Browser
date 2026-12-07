//! html5lib-tests `encoding/*.dat` through [`sniff`] with no transport label, host or locale
//! (phase-1 design §5.4 item 4). Known differences are listed with their spec reason in
//! `tests/expectations/html5lib-encoding.skip`.
//!
//! Not read: `encoding/scripted/` (needs script execution: `document.write` of a `<meta>`) and
//! `encoding/chardet/` (a raw Big5 text for statistical detectors, not in `.dat` form) —
//! see the skip file header.

use std::path::Path;

use resincore_encoding::{SniffInput, sniff};
use resincore_testutil::{dat, data_path, expect::Expectations};

const FILES: &[&str] = &["test-yahoo-jp.dat", "tests1.dat", "tests2.dat"];

#[test]
fn file_list_matches_directory() {
    let dir = data_path("tests/data/html5lib-tests/encoding");
    let mut found: Vec<String> = std::fs::read_dir(&dir)
        .expect("encoding dir")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".dat"))
        .collect();
    found.sort();
    assert_eq!(found, FILES, "register new .dat files in FILES");
}

#[test]
fn html5lib_encoding_prescan() {
    let dir = data_path("tests/data/html5lib-tests/encoding");
    let exp = Expectations::load(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/expectations/html5lib-encoding.skip"),
    );
    let mut report = exp.report("html5lib encoding");
    for file in FILES {
        for (i, test) in dat::parse_file(&dir.join(file)).iter().enumerate() {
            let id = format!("{file}#{i}");
            let data = test.section_bytes("data").unwrap_or_default();
            let want = String::from_utf8_lossy(test.section_bytes("encoding").unwrap_or_default())
                .trim()
                .to_string();
            let got = sniff(&SniffInput {
                bytes: data,
                ..SniffInput::default()
            });
            let failure = (!got.encoding.name().eq_ignore_ascii_case(&want)).then(|| {
                format!(
                    "expected {want}, got {} via {:?} (line {})",
                    got.encoding.name(),
                    got.source,
                    test.line
                )
            });
            report.record(&id, failure);
        }
    }
    report.finish();
}
