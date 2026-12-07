//! P0 acceptance: every vendored data file is readable by the test helpers.

use resincore_testutil::{dat, data_path, json};

fn files(dir: &str, ext: &str) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(data_path(dir))
        .unwrap_or_else(|e| panic!("{dir}: {e}"))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .collect();
    v.sort();
    v
}

#[test]
fn tokenizer_json_parses() {
    let mut cases = 0;
    let mut lone_surrogates = 0;
    for path in files("tests/data/html5lib-tests/tokenizer", "test") {
        let v = json::parse_file(&path);
        let key = if v.get("tests").is_some() {
            "tests"
        } else {
            "xmlViolationTests"
        };
        let tests = v.get(key).and_then(|t| t.as_array()).expect("tests array");
        for t in tests {
            cases += 1;
            if t.get("input").and_then(|i| i.as_str()).is_none() {
                lone_surrogates += 1;
            }
        }
    }
    eprintln!("tokenizer cases: {cases}, non-str inputs: {lone_surrogates}");
    assert!(cases > 6000, "found {cases}");
}

#[test]
fn tree_construction_dat_parses() {
    let mut total = 0;
    for path in files("tests/data/html5lib-tests/tree-construction", "dat") {
        let text = String::from_utf8(std::fs::read(&path).unwrap()).unwrap();
        let expected = text.split('\n').filter(|l| *l == "#data").count();
        let tests = dat::parse(&text);
        assert_eq!(tests.len(), expected, "{}", path.display());
        for t in &tests {
            assert!(
                t.section("document").is_some(),
                "{}:{} has no #document",
                path.display(),
                t.line
            );
        }
        total += tests.len();
    }
    assert!(total > 1500, "found {total}");
}

#[test]
fn encoding_dat_parses() {
    for path in files("tests/data/html5lib-tests/encoding", "dat") {
        for t in dat::parse_file(&path) {
            assert!(
                t.section("encoding").is_some(),
                "{}:{}",
                path.display(),
                t.line
            );
        }
    }
}

#[test]
fn url_and_idna_json_parse() {
    for name in ["urltestdata.json", "toascii.json", "IdnaTestV2.json"] {
        let v = json::parse_file(&data_path(&format!(
            "crates/resincore-url/tests/data/{name}"
        )));
        assert!(v.as_array().is_some_and(|a| a.len() > 50), "{name}");
    }
    let e = json::parse_file(&data_path("crates/resincore-html/data/entities.json"));
    assert_eq!(e.as_object().map(|o| o.len()), Some(2231));
    let enc = json::parse_file(&data_path("crates/resincore-encoding/data/encodings.json"));
    assert!(enc.as_array().is_some());
}

#[test]
fn cr_bytes_survive_checkout() {
    let bytes = std::fs::read(data_path(
        "tests/data/html5lib-tests/tree-construction/plain-text-unsafe.dat",
    ))
    .unwrap();
    assert!(
        bytes.contains(&b'\r'),
        "CR bytes were normalised away; check .gitattributes"
    );
}
