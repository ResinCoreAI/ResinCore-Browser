//! URL parser: no panics, and serialization is a fixed point.
#![no_main]
use libfuzzer_sys::fuzz_target;
use resincore_url::Url;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else { return };
    let (base, rel) = s.split_once('\n').unwrap_or((s, ""));
    if let Ok(url) = Url::parse(base) {
        let again = Url::parse(url.as_str()).expect("serialization must re-parse");
        assert_eq!(url.as_str(), again.as_str());
        let _ = (url.scheme(), url.host_str(), url.port(), url.path(), url.query(), url.fragment());
        if let Ok(joined) = url.join(rel) {
            let again = Url::parse(joined.as_str()).expect("joined serialization must re-parse");
            assert_eq!(joined.as_str(), again.as_str());
        }
    }
});
