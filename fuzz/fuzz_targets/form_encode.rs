//! Fuzz target `form_encode` (phase-3 design §18, WP-IX): the urlencoded form serializer and
//! the form-state reader.
//!
//! Invariants:
//! - the serialized form is ASCII, has exactly one `=` per pair and `&` between pairs;
//! - in UTF-8, percent-decoding each name and value gives the input back;
//! - in windows-874, percent-decoding and decoding gives the input with every character
//!   the encoding cannot represent written as `&#N;`;
//! - `restore_form_state` never panics on any bytes and never sets a password field;
//!   `form_state` never contains one and is a fixed point of restoring.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_encoding::{Encoding, UTF_8, WINDOWS_874, urlencoded_serialize};
use resincore_render::{Page, Viewport};

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = s.get(i + 1..i + 3).expect("two hex digits after %");
                out.push(u8::from_str_radix(hex, 16).expect("hex escape"));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// `text` as `encoding` represents it after a form round trip: unencodable characters as
/// decimal references.
fn expected(text: &str, encoding: &'static Encoding) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let one = c.to_string();
        let mut bytes = Vec::new();
        encoding.encode_html(&one, &mut bytes);
        let (back, _) = encoding.decode(&bytes);
        if back == one {
            out.push(c);
        } else {
            out.push_str(&format!("&#{};", u32::from(c)));
        }
    }
    out
}

fn check(pairs: &[(&str, &str)], encoding: &'static Encoding) {
    let s = urlencoded_serialize(pairs.iter().copied(), encoding);
    assert!(s.is_ascii(), "serialized form is ASCII");
    if pairs.is_empty() {
        assert!(s.is_empty());
        return;
    }
    let parts: Vec<&str> = s.split('&').collect();
    assert_eq!(parts.len(), pairs.len(), "one part per pair");
    for (part, (name, value)) in parts.iter().zip(pairs) {
        let (n, v) = part.split_once('=').expect("name=value");
        assert!(!v.contains('='));
        for (got, want) in [(n, name), (v, value)] {
            let bytes = percent_decode(got);
            let (text, _) = encoding.decode(&bytes);
            assert_eq!(text, expected(want, encoding));
        }
    }
}

const PAGE: &str = r#"<form><input name=a value=x><input type=password name=p value=PWSECRET>
<input type=checkbox name=c><textarea name=t>y</textarea><select name=s><option>1<option>2</select></form>"#;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let fields: Vec<&str> = text.split('\u{1}').take(32).collect();
    let pairs: Vec<(&str, &str)> = fields
        .chunks(2)
        .map(|c| (c[0], c.get(1).copied().unwrap_or("")))
        .collect();
    check(&pairs, &UTF_8);
    check(&pairs, &WINDOWS_874);

    let mut page = Page::load(PAGE, Viewport::new(320, 240));
    assert!(!page.form_state().windows(8).any(|w| w == b"PWSECRET"));
    let pw = {
        let doc = page.document();
        doc.get(doc.root())
            .and_then(|r| r.descendants().find(|n| n.attr(resincore_common::atoms::NAME) == Some("p")))
            .map(|n| n.id())
            .expect("password field")
    };
    page.restore_form_state(data);
    assert_eq!(page.control_value(pw).as_deref(), Some("PWSECRET"), "restore never sets a password");
    let state = page.form_state();
    page.restore_form_state(&state);
    assert_eq!(page.form_state(), state, "form state is a fixed point");
});
