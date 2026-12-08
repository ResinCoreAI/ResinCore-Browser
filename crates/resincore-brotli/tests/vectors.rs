//! The decoder against the test vectors of the reference implementation (`tests/data`, see
//! `tests/data/SOURCE.md`): every `<name>.compressed[.NN]` must decode to `<name>`.

use std::path::{Path, PathBuf};

use resincore_brotli::{BrotliError, decompress, decompress_into};

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(data_dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Every vector pair: (compressed file name, original file name).
fn vectors() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(data_dir()).expect("test data") {
        let name = entry
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        if let Some(i) = name.find(".compressed") {
            out.push((name.clone(), name[..i].to_owned()));
        }
    }
    out.sort();
    out
}

#[test]
fn reference_vectors_decode() {
    let list = vectors();
    assert!(list.len() >= 35, "{} vectors", list.len());
    for (compressed, original) in list {
        let input = read(&compressed);
        let want = read(&original);
        let got = decompress(&input, 1 << 26).unwrap_or_else(|e| panic!("{compressed}: {e}"));
        assert!(
            got == want,
            "{compressed}: output differs ({} vs {} bytes)",
            got.len(),
            want.len()
        );
        // The whole input is the stream.
        let mut out = Vec::new();
        assert_eq!(
            decompress_into(&input, &mut out, 1 << 26),
            Ok(input.len()),
            "{compressed}"
        );
    }
}

#[test]
fn output_limit_is_exact() {
    for name in ["alice29.txt", "zeros", "quickfox_repeated", "backward65536"] {
        let input = read(&format!("{name}.compressed"));
        let n = read(name).len();
        assert!(decompress(&input, n).is_ok(), "{name}");
        assert_eq!(
            decompress(&input, n - 1),
            Err(BrotliError::OutputLimit),
            "{name}"
        );
    }
}

#[test]
fn appends_after_existing_output() {
    let input = read("alice29.txt.compressed");
    let want = read("alice29.txt");
    let mut out = b"prefix".to_vec();
    decompress_into(&input, &mut out, want.len()).expect("decodes");
    assert_eq!(&out[..6], b"prefix");
    assert!(out[6..] == want[..]);
}

#[test]
fn truncated_streams_fail() {
    for name in [
        "alice29.txt",
        "monkey",
        "random_org_10k.bin",
        "cp1251-utf16le",
    ] {
        let input = read(&format!("{name}.compressed"));
        for cut in [1, input.len() / 3, input.len() / 2, input.len() - 1] {
            let r = decompress(&input[..cut], 1 << 24);
            assert!(r.is_err(), "{name} cut at {cut} decoded");
        }
    }
}

#[test]
fn corrupted_streams_never_panic() {
    // Deterministic bit flips over every vector: any result is fine except a panic or an
    // output past the limit.
    let mut seed: u32 = 0x1234_5678;
    for (compressed, _) in vectors() {
        let input = read(&compressed);
        if input.is_empty() {
            continue;
        }
        for _ in 0..40 {
            let mut bad = input.clone();
            for _ in 0..3 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let i = seed as usize % bad.len();
                bad[i] ^= 1 << (seed >> 29);
            }
            if let Ok(out) = decompress(&bad, 1 << 20) {
                assert!(out.len() <= 1 << 20);
            }
        }
    }
}

#[test]
fn trailing_bytes_are_left_unused() {
    let mut input = read("quickfox.compressed");
    let used = input.len();
    input.extend_from_slice(b"trailing");
    let mut out = Vec::new();
    assert_eq!(decompress_into(&input, &mut out, 1 << 20), Ok(used));
    assert_eq!(out, read("quickfox"));
}
