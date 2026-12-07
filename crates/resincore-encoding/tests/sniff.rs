//! Encoding sniffing: each of the 8 steps of phase-1 design §5.3 on its own, every adjacent
//! priority pair, and the prescan's 1024-byte bound and termination.

use resincore_encoding::{
    Confidence, Encoding, ISO_8859_2, KOI8_R, PRESCAN_LIMIT, SHIFT_JIS, SniffInput, Sniffed,
    Source, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_874, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252,
    prescan_meta, sniff,
};

const META_1250: &[u8] = b"<meta charset=windows-1250>hello";
const UTF8_THAI: &[u8] = "<p>ภาษาไทย</p>".as_bytes();
const TIS620_THAI: &[u8] = b"<p>\xC0\xD2\xC9\xD2\xE4\xB7\xC2</p>";

fn expect(input: SniffInput<'_>, encoding: &'static Encoding, source: Source) {
    let got = sniff(&input);
    let confidence = match source {
        Source::Bom | Source::Override | Source::Transport => Confidence::Certain,
        _ => Confidence::Tentative,
    };
    assert_eq!(
        got,
        Sniffed {
            encoding,
            confidence,
            source
        },
        "{input:?}"
    );
}

fn input(bytes: &[u8]) -> SniffInput<'_> {
    SniffInput {
        bytes,
        ..SniffInput::default()
    }
}

// ---- each step alone ----

#[test]
fn step1_bom() {
    expect(input(b"\xEF\xBB\xBFabc"), &UTF_8, Source::Bom);
    expect(input(b"\xFE\xFF\x00a"), &UTF_16BE, Source::Bom);
    expect(input(b"\xFF\xFEa\x00"), &UTF_16LE, Source::Bom);
}

#[test]
fn step2_override() {
    let i = SniffInput {
        override_label: Some(b"koi8-r"),
        ..input(b"abc")
    };
    expect(i, &KOI8_R, Source::Override);
    // Unknown override labels are ignored here (the CLI rejects them before sniffing).
    let i = SniffInput {
        override_label: Some(b"bogus"),
        ..input(b"abc")
    };
    expect(i, &WINDOWS_1252, Source::Fallback);
}

#[test]
fn step3_transport() {
    let i = SniffInput {
        transport_label: Some(b" TIS-620 "),
        ..input(b"abc")
    };
    expect(i, &WINDOWS_874, Source::Transport);
    let i = SniffInput {
        transport_label: Some(b"x-unknown"),
        ..input(b"abc")
    };
    expect(i, &WINDOWS_1252, Source::Fallback);
}

#[test]
fn step4_meta_prescan() {
    expect(input(META_1250), &WINDOWS_1250, Source::MetaPrescan);
    expect(
        input(b"<meta http-equiv=Content-Type content='text/html; charset=tis-620'>"),
        &WINDOWS_874,
        Source::MetaPrescan,
    );
    // UTF-16 from <meta> becomes UTF-8; x-user-defined becomes windows-1252.
    expect(
        input(b"<meta charset=utf-16le>"),
        &UTF_8,
        Source::MetaPrescan,
    );
    expect(
        input(b"<meta charset=x-user-defined>"),
        &WINDOWS_1252,
        Source::MetaPrescan,
    );
    // Encodings without a decoder are still reported.
    expect(
        input(b"<meta charset=shift_jis>"),
        &SHIFT_JIS,
        Source::MetaPrescan,
    );
}

#[test]
fn step5_utf8_heuristic() {
    expect(input(UTF8_THAI), &UTF_8, Source::Utf8Heuristic);
    // Pure ASCII is not evidence of UTF-8.
    expect(input(b"<p>plain</p>"), &WINDOWS_1252, Source::Fallback);
    // Invalid UTF-8 (TIS-620 Thai) does not trigger it.
    expect(input(TIS620_THAI), &WINDOWS_1252, Source::Fallback);
    // A truncated sequence at the end is not valid UTF-8 either.
    expect(input(&UTF8_THAI[..5]), &WINDOWS_1252, Source::Fallback);
}

#[test]
fn step6_tld() {
    for host in [
        "www.example.th",
        "example.co.th",
        "EXAMPLE.TH.",
        "xn--o3cw4h",
        "a.xn--o3cw4h",
    ] {
        let i = SniffInput {
            host: Some(host),
            ..input(TIS620_THAI)
        };
        expect(i, &WINDOWS_874, Source::TldDefault);
    }
    let i = SniffInput {
        host: Some("example.com"),
        ..input(TIS620_THAI)
    };
    expect(i, &WINDOWS_1252, Source::Fallback);
}

#[test]
fn step7_locale() {
    for (locale, enc) in [
        ("th", &WINDOWS_874),
        ("th-TH", &WINDOWS_874),
        ("ru", &WINDOWS_1251),
    ] {
        let i = SniffInput {
            locale: Some(locale),
            ..input(TIS620_THAI)
        };
        expect(i, enc, Source::LocaleDefault);
    }
    let i = SniffInput {
        locale: Some("en-US"),
        ..input(TIS620_THAI)
    };
    expect(i, &WINDOWS_1252, Source::Fallback);
}

#[test]
fn step8_fallback() {
    expect(input(b""), &WINDOWS_1252, Source::Fallback);
    expect(input(TIS620_THAI), &WINDOWS_1252, Source::Fallback);
}

// ---- adjacent priority pairs: the higher step wins when both apply ----

#[test]
fn pair_1_bom_beats_2_override() {
    let i = SniffInput {
        override_label: Some(b"koi8-r"),
        ..input(b"\xEF\xBB\xBFabc")
    };
    expect(i, &UTF_8, Source::Bom);
}

#[test]
fn pair_2_override_beats_3_transport() {
    let i = SniffInput {
        override_label: Some(b"koi8-r"),
        transport_label: Some(b"tis-620"),
        ..input(b"abc")
    };
    expect(i, &KOI8_R, Source::Override);
}

#[test]
fn pair_3_transport_beats_4_meta() {
    let i = SniffInput {
        transport_label: Some(b"tis-620"),
        ..input(META_1250)
    };
    expect(i, &WINDOWS_874, Source::Transport);
}

#[test]
fn pair_4_meta_beats_5_utf8_heuristic() {
    let mut bytes = META_1250.to_vec();
    bytes.extend_from_slice(UTF8_THAI);
    expect(input(&bytes), &WINDOWS_1250, Source::MetaPrescan);
}

#[test]
fn pair_5_utf8_heuristic_beats_6_tld() {
    let i = SniffInput {
        host: Some("example.th"),
        ..input(UTF8_THAI)
    };
    expect(i, &UTF_8, Source::Utf8Heuristic);
}

#[test]
fn pair_6_tld_beats_7_locale() {
    let i = SniffInput {
        host: Some("example.th"),
        locale: Some("ru"),
        ..input(TIS620_THAI)
    };
    expect(i, &WINDOWS_874, Source::TldDefault);
}

#[test]
fn pair_7_locale_beats_8_fallback() {
    let i = SniffInput {
        locale: Some("th"),
        ..input(TIS620_THAI)
    };
    expect(i, &WINDOWS_874, Source::LocaleDefault);
}

#[test]
fn everything_at_once_bom_wins() {
    let mut bytes = b"\xEF\xBB\xBF".to_vec();
    bytes.extend_from_slice(META_1250);
    let i = SniffInput {
        bytes: &bytes,
        override_label: Some(b"koi8-r"),
        transport_label: Some(b"tis-620"),
        host: Some("example.th"),
        locale: Some("th"),
    };
    expect(i, &UTF_8, Source::Bom);
}

// ---- prescan details ----

#[test]
fn prescan_reads_at_most_1024_bytes() {
    let meta = b"<meta charset=iso-8859-2>";
    // Ends exactly at byte 1024: found.
    let mut doc = vec![b' '; PRESCAN_LIMIT - meta.len()];
    doc.extend_from_slice(meta);
    assert_eq!(prescan_meta(&doc), Some(&ISO_8859_2));
    // One byte later the closing '>' is outside the window: not found.
    let mut doc = vec![b' '; PRESCAN_LIMIT - meta.len() + 1];
    doc.extend_from_slice(meta);
    assert_eq!(prescan_meta(&doc), None);
    // An unterminated attribute value cut by the window is failure, not a guess.
    let mut doc = vec![b' '; PRESCAN_LIMIT - 20];
    doc.extend_from_slice(b"<meta charset=\"iso-8859-2\">");
    assert_eq!(prescan_meta(&doc), None);
    // Bytes after the window never matter.
    let mut doc = vec![b'x'; PRESCAN_LIMIT];
    doc.extend_from_slice(meta);
    assert_eq!(prescan_meta(&doc), None);
}

#[test]
fn prescan_spec_cases() {
    let cases: &[(&[u8], Option<&'static Encoding>)] = &[
        (b"<meta charset=koi8-r>", Some(&KOI8_R)),
        (b"<META CHARSET=\"KOI8-R\">", Some(&KOI8_R)),
        (b"<meta/charset=koi8-r>", Some(&KOI8_R)),
        (b"<meta charset = 'koi8-r' >", Some(&KOI8_R)),
        (b"<meta charset=koi8-r", None),
        (b"<metacharset=koi8-r>", None),
        (b"<meta content='text/html; charset=koi8-r'>", None),
        (
            b"<meta content='text/html; charset=koi8-r' http-equiv=content-type>",
            Some(&KOI8_R),
        ),
        (
            b"<meta http-equiv=content-type charset=koi8-r>",
            Some(&KOI8_R),
        ),
        (b"<meta charset=bogus><meta charset=koi8-r>", Some(&KOI8_R)),
        (b"<meta charset=koi8-r charset=utf-8>", Some(&KOI8_R)),
        (
            b"<meta charset=utf-8 content='charset=koi8-r'>",
            Some(&UTF_8),
        ),
        (
            b"<!-- <meta charset=koi8-r> --><meta charset=utf-8>",
            Some(&UTF_8),
        ),
        (b"<!--><meta charset=koi8-r>", Some(&KOI8_R)),
        (b"<!---><meta charset=koi8-r>", Some(&KOI8_R)),
        (b"<!-- -><meta charset=koi8-r>", None),
        (
            b"<x a='<meta charset=utf-8>'><meta charset=koi8-r>",
            Some(&KOI8_R),
        ),
        (
            b"<! <meta charset=utf-8>><meta charset=koi8-r>",
            Some(&KOI8_R),
        ),
        (
            b"<? <meta charset=utf-8>><meta charset=koi8-r>",
            Some(&KOI8_R),
        ),
        (
            b"</ <meta charset=utf-8>><meta charset=koi8-r>",
            Some(&KOI8_R),
        ),
        (b"</p <meta charset=utf-8>", None),
        (b"<3<meta charset=koi8-r>", Some(&KOI8_R)),
        (b"<\x00\x3C\x00\x3F\x00\x78\x00", None),
        (b"\x3C\x00\x3F\x00\x78\x00", Some(&UTF_16LE)),
        (b"\x00\x3C\x00\x3F\x00\x78", Some(&UTF_16BE)),
        (b"", None),
        (b"<", None),
        (b"<meta", None),
        (b"<meta ", None),
        (b"<!--", None),
    ];
    for (bytes, want) in cases {
        assert_eq!(
            prescan_meta(bytes),
            *want,
            "{:?}",
            String::from_utf8_lossy(bytes)
        );
    }
}

/// Adversarial shapes finish and stay within the window.
#[test]
fn prescan_always_terminates() {
    let shapes: [&[u8]; 8] = [
        b"<",
        b"<a",
        b"<a ",
        b"<meta a",
        b"<meta a=",
        b"<meta a='",
        b"<!--",
        b"<meta =",
    ];
    for shape in shapes {
        let doc: Vec<u8> = shape.iter().copied().cycle().take(100_000).collect();
        let _ = prescan_meta(&doc);
        let _ = sniff(&input(&doc));
    }
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..2000 {
        let doc: Vec<u8> = (0..1100)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                b"<>/='\" \tmetacharsx-!?"[(state % 21) as usize]
            })
            .collect();
        let head = prescan_meta(&doc);
        assert_eq!(head, prescan_meta(&doc[..PRESCAN_LIMIT]));
    }
}
