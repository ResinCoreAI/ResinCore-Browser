#![no_main]
//! `Content-Type` parsing: never panics, the essence is a lowercase
//! `token/token`, the charset holds only quoted-string token code points,
//! and re-parsing the essence alone gives the same essence.

use libfuzzer_sys::fuzz_target;
use resincore_net::mime::parse_content_type;

fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fuzz_target!(|data: &[u8]| {
    let input = String::from_utf8_lossy(data);
    let Some(ct) = parse_content_type(&input) else {
        return;
    };
    let (ty, subtype) = ct.essence.split_once('/').expect("essence has a slash");
    assert!(is_token(ty) && is_token(subtype), "{:?}", ct.essence);
    assert!(!ct.essence.bytes().any(|b| b.is_ascii_uppercase()));
    if let Some(charset) = &ct.charset {
        assert!(
            charset
                .chars()
                .all(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{FF}'))
        );
    }
    let again = parse_content_type(&ct.essence).expect("essence re-parses");
    assert_eq!(again.essence, ct.essence);
    assert_eq!(again.charset, None);
});
