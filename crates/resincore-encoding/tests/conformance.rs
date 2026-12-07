//! Conformance against the vendored Encoding Standard data (phase-1 design §5.4 items 1, 2, 6).
//!
//! The index files and `encodings.json` are read directly, not through the generated tables.

use std::path::{Path, PathBuf};

use resincore_encoding::{
    Encoding, ISO_8859_8, ISO_8859_8_I, REPLACEMENT, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_874,
    WINDOWS_1252, X_USER_DEFINED,
};
use resincore_testutil::json;

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("data")
}

/// `(heading, name, labels)` for every encoding in `encodings.json`.
fn encodings_json() -> Vec<(String, String, Vec<String>)> {
    let v = json::parse_file(&data_dir().join("encodings.json"));
    let mut out = Vec::new();
    for group in v.as_array().expect("array") {
        let heading = group
            .get("heading")
            .and_then(|h| h.as_str())
            .expect("heading");
        for e in group
            .get("encodings")
            .and_then(|e| e.as_array())
            .expect("encodings")
        {
            let name = e.get("name").and_then(|n| n.as_str()).expect("name");
            let labels = e
                .get("labels")
                .and_then(|l| l.as_array())
                .expect("labels")
                .iter()
                .map(|l| l.as_str().expect("label"))
                .collect();
            out.push((heading.clone(), name, labels));
        }
    }
    out
}

/// Expected decoding of bytes 0x00..=0xFF according to an index file.
fn expected_from_index(file: &str) -> Vec<char> {
    let text = std::fs::read_to_string(data_dir().join(file)).expect("index file");
    let mut high = [None::<char>; 128];
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut f = line.split('\t');
        let pointer: usize = f.next().unwrap().trim().parse().unwrap();
        let cp =
            u32::from_str_radix(f.next().unwrap().trim().trim_start_matches("0x"), 16).unwrap();
        high[pointer] = Some(char::from_u32(cp).unwrap());
    }
    (0u8..=0x7F)
        .map(char::from)
        .chain(high.iter().map(|c| c.unwrap_or('\u{FFFD}')))
        .collect()
}

#[test]
fn index_every_byte_of_every_single_byte_encoding() {
    let all = encodings_json();
    let single: Vec<_> = all
        .iter()
        .filter(|(h, _, _)| h == "Legacy single-byte encodings")
        .collect();
    assert_eq!(single.len(), 28);
    let every_byte: Vec<u8> = (0u8..=0xFF).collect();
    for (_, name, labels) in single {
        let enc = Encoding::for_label(labels[0].as_bytes()).expect("label");
        assert_eq!(enc.name(), name);
        assert!(enc.has_decoder());
        let file = if name == "ISO-8859-8-I" {
            "index-iso-8859-8.txt".to_string()
        } else {
            format!("index-{}.txt", name.to_ascii_lowercase())
        };
        let expected = expected_from_index(&file);
        let unmapped = expected.contains(&'\u{FFFD}');

        // Byte by byte through one streaming decoder.
        let mut d = enc.new_decoder();
        for (b, want) in every_byte.iter().zip(&expected) {
            let mut out = String::new();
            let replaced = d.decode_to_string(&[*b], &mut out, false);
            assert_eq!(
                out.chars().collect::<Vec<_>>(),
                [*want],
                "{name} byte {b:#04X}"
            );
            assert_eq!(replaced, *want == '\u{FFFD}', "{name} byte {b:#04X} flag");
            assert!(out.len() <= d.max_utf8_len(1));
        }

        // Whole input at once.
        let (s, replaced) = enc.decode(&every_byte);
        assert_eq!(s.chars().collect::<Vec<_>>(), expected, "{name} whole");
        assert_eq!(replaced, unmapped, "{name} whole flag");
    }
}

#[test]
fn x_user_defined_every_byte() {
    let every_byte: Vec<u8> = (0u8..=0xFF).collect();
    let (s, replaced) = X_USER_DEFINED.decode(&every_byte);
    assert!(!replaced);
    for (b, c) in every_byte.iter().zip(s.chars()) {
        let want = if *b < 0x80 {
            u32::from(*b)
        } else {
            0xF780 + u32::from(*b) - 0x80
        };
        assert_eq!(c as u32, want);
    }
    assert_eq!(s.chars().count(), 256);
}

#[test]
fn every_label_maps_to_its_canonical_name() {
    let all = encodings_json();
    assert_eq!(all.len(), 40);
    assert_eq!(Encoding::all().len(), all.len());
    let mut count = 0;
    for (heading, name, labels) in &all {
        assert!(
            Encoding::all().iter().any(|e| e.name() == name),
            "{name} missing from Encoding::all()"
        );
        for label in labels {
            count += 1;
            let enc = Encoding::for_label(label.as_bytes())
                .unwrap_or_else(|| panic!("label {label:?} not recognised"));
            assert_eq!(enc.name(), name, "label {label:?}");
            // Mixed case and surrounding ASCII whitespace.
            let mixed: String = label
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    if i % 2 == 0 {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    }
                })
                .collect();
            for variant in [
                label.to_ascii_uppercase(),
                mixed.clone(),
                format!(" \t{mixed}\n\x0C\r "),
                format!("\n{label}"),
            ] {
                assert_eq!(
                    Encoding::for_label(variant.as_bytes()).map(|e| e.name()),
                    Some(name.as_str()),
                    "variant {variant:?}"
                );
            }
            // Not a label: inner whitespace, non-ASCII whitespace, extra characters.
            assert_eq!(Encoding::for_label(format!("{label}x").as_bytes()), None);
            assert_eq!(
                Encoding::for_label(format!("{label}\u{A0}").as_bytes()),
                None
            );
            assert_eq!(Encoding::for_label(format!("\x0B{label}").as_bytes()), None);

            let decodable = !heading.starts_with("Legacy multi-byte");
            assert_eq!(enc.has_decoder(), decodable, "{name} has_decoder");
        }
    }
    assert_eq!(count, 228);
}

#[test]
fn spot_labels_from_the_design() {
    for l in [
        "tis-620",
        "iso-8859-11",
        "iso8859-11",
        "iso885911",
        "dos-874",
        "windows-874",
    ] {
        assert_eq!(Encoding::for_label(l.as_bytes()), Some(&WINDOWS_874), "{l}");
    }
    for l in ["iso-8859-1", "latin1", "ascii", "us-ascii", "l1", "cp1252"] {
        assert_eq!(
            Encoding::for_label(l.as_bytes()),
            Some(&WINDOWS_1252),
            "{l}"
        );
    }
    assert_eq!(Encoding::for_label(b"utf-16"), Some(&UTF_16LE));
    assert_eq!(Encoding::for_label(b"utf-16be"), Some(&UTF_16BE));
    assert_eq!(Encoding::for_label(b"unicode-1-1-utf-8"), Some(&UTF_8));
    assert_eq!(Encoding::for_label(b"iso-2022-kr"), Some(&REPLACEMENT));
    assert_eq!(Encoding::for_label(b"iso-8859-8-i"), Some(&ISO_8859_8_I));
    assert_eq!(Encoding::for_label(b"visual"), Some(&ISO_8859_8));
    assert_eq!(Encoding::for_label(b"utf-7"), None);
    assert_eq!(
        Encoding::for_label(b"x-user-defined"),
        Some(&X_USER_DEFINED)
    );
    for l in [
        "shift_jis",
        "sjis",
        "euc-jp",
        "iso-2022-jp",
        "euc-kr",
        "gbk",
        "gb2312",
        "gb18030",
        "big5",
    ] {
        let e = Encoding::for_label(l.as_bytes()).unwrap();
        assert!(!e.has_decoder(), "{l}");
    }
}

/// TIS-620 bytes 0xA1..=0xFB (every consonant, vowel, tone mark, digit and sign) decoded with
/// windows-874, against a hand-written expectation. 0xDB..=0xDE are unassigned.
#[test]
fn thai_tis620_and_windows_874() {
    let consonants = "กขฃคฅฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรฤลฦวศษสหฬอฮ"; // 0xA1..=0xCE
    // 0xCF..=0xDA: ฯ ะ ั า ำ ิ ี ึ ื ุ ู ฺ (combining marks written as escapes).
    let vowels_in_order = [
        'ฯ', 'ะ', '\u{0E31}', 'า', 'ำ', '\u{0E34}', '\u{0E35}', '\u{0E36}', '\u{0E37}', '\u{0E38}',
        '\u{0E39}', '\u{0E3A}',
    ];
    let unassigned = ['\u{FFFD}'; 4]; // 0xDB..=0xDE
    let rest = [
        '฿', 'เ', 'แ', 'โ', 'ใ', 'ไ', 'ๅ', 'ๆ', '\u{0E47}', '\u{0E48}', '\u{0E49}', '\u{0E4A}',
        '\u{0E4B}', '\u{0E4C}', '\u{0E4D}', '\u{0E4E}', '๏', '๐', '๑', '๒', '๓', '๔', '๕', '๖',
        '๗', '๘', '๙', '๚', '๛',
    ]; // 0xDF..=0xFB
    let expected: Vec<char> = consonants
        .chars()
        .chain(vowels_in_order)
        .chain(unassigned)
        .chain(rest)
        .collect();
    let bytes: Vec<u8> = (0xA1u8..=0xFB).collect();
    assert_eq!(expected.len(), bytes.len());

    let tis = Encoding::for_label(b"TIS-620").unwrap();
    assert_eq!(tis, &WINDOWS_874);
    let (s, replaced) = tis.decode(&bytes);
    assert!(replaced, "0xDB..=0xDE are unassigned");
    assert_eq!(s.chars().collect::<Vec<_>>(), expected);

    // windows-874 additions over TIS-620.
    let specials = [
        (0x80, '€'),
        (0x85, '…'),
        (0x91, '‘'),
        (0x92, '’'),
        (0x93, '“'),
        (0x94, '”'),
        (0x95, '•'),
        (0x96, '–'),
        (0x97, '—'),
        (0xA0, '\u{A0}'),
    ];
    for (b, c) in specials {
        assert_eq!(
            WINDOWS_874.decode(&[b]).0.as_ref(),
            c.to_string(),
            "{b:#04X}"
        );
    }

    // A sentence: "สวัสดีครับ ราคา 100 บาท".
    let sentence = b"\xCA\xC7\xD1\xCA\xB4\xD5\xA4\xC3\xD1\xBA \xC3\xD2\xA4\xD2 100 \xBA\xD2\xB7";
    let (s, replaced) = WINDOWS_874.decode(sentence);
    assert!(!replaced);
    assert_eq!(s, "สวัสดีครับ ราคา 100 บาท");
}
