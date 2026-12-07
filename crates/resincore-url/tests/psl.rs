//! Public Suffix List lookups against the generated table (phase-3 design §11.1). Cases follow
//! the shapes of the list's own `checkPublicSuffix` tests: normal, wildcard and exception
//! rules, the implicit `*` rule, the private section, and IDN rules stored as A-labels.

use resincore_url::{Host, Url, is_public_suffix, public_suffix, registrable_domain, site};

fn rd(s: &str) -> Option<&str> {
    registrable_domain(s)
}

#[test]
fn normal_rules() {
    assert_eq!(rd("com"), None);
    assert_eq!(rd("example.com"), Some("example.com"));
    assert_eq!(rd("b.example.com"), Some("example.com"));
    assert_eq!(rd("a.b.example.com"), Some("example.com"));
    assert_eq!(rd("uk"), None);
    assert_eq!(rd("co.uk"), None);
    assert_eq!(rd("example.co.uk"), Some("example.co.uk"));
    assert_eq!(rd("www.example.co.uk"), Some("example.co.uk"));
    assert_eq!(public_suffix("www.example.co.uk"), Some("co.uk"));
    assert_eq!(rd("co.th"), None);
    assert_eq!(rd("www.example.co.th"), Some("example.co.th"));
    // Two-level rule under a one-level one.
    assert_eq!(rd("kyoto.jp"), None);
    assert_eq!(rd("ide.kyoto.jp"), None);
    assert_eq!(rd("b.ide.kyoto.jp"), Some("b.ide.kyoto.jp"));
    assert_eq!(rd("a.b.ide.kyoto.jp"), Some("b.ide.kyoto.jp"));
}

#[test]
fn unlisted_tld_uses_the_implicit_rule() {
    assert_eq!(public_suffix("example"), Some("example"));
    assert_eq!(rd("example"), None);
    assert_eq!(rd("example.example"), Some("example.example"));
    assert_eq!(rd("b.example.example"), Some("example.example"));
    assert_eq!(public_suffix("a.b.notatld"), Some("notatld"));
}

#[test]
fn wildcard_and_exception_rules() {
    // *.ck, !www.ck
    assert_eq!(rd("ck"), None);
    assert_eq!(rd("test.ck"), None);
    assert!(is_public_suffix("test.ck"));
    assert_eq!(rd("b.test.ck"), Some("b.test.ck"));
    assert_eq!(rd("a.b.test.ck"), Some("b.test.ck"));
    assert_eq!(rd("www.ck"), Some("www.ck"));
    assert_eq!(rd("www.www.ck"), Some("www.ck"));
    assert_eq!(public_suffix("www.ck"), Some("ck"));
    // *.kawasaki.jp, !city.kawasaki.jp
    // No rule `kawasaki.jp` itself: only `jp` matches it.
    assert_eq!(rd("kawasaki.jp"), Some("kawasaki.jp"));
    assert_eq!(rd("test.kawasaki.jp"), None);
    assert_eq!(rd("b.test.kawasaki.jp"), Some("b.test.kawasaki.jp"));
    assert_eq!(rd("city.kawasaki.jp"), Some("city.kawasaki.jp"));
    assert_eq!(rd("www.city.kawasaki.jp"), Some("city.kawasaki.jp"));
    // *.mm: every second-level name is a suffix.
    assert_eq!(rd("c.mm"), None);
    assert_eq!(rd("b.c.mm"), Some("b.c.mm"));
}

#[test]
fn private_section_is_used() {
    assert!(is_public_suffix("github.io"));
    assert_eq!(rd("github.io"), None);
    assert_eq!(rd("user.github.io"), Some("user.github.io"));
    assert_eq!(rd("www.user.github.io"), Some("user.github.io"));
    assert_eq!(rd("blogspot.com"), None);
    // *.compute.amazonaws.com
    assert_eq!(rd("x.compute.amazonaws.com"), None);
    assert_eq!(
        rd("a.x.compute.amazonaws.com"),
        Some("a.x.compute.amazonaws.com")
    );
}

#[test]
fn idn_rules_match_parsed_hosts() {
    // 公司.cn, 中国 and ไทย are IDN rules; the URL parser produces A-labels.
    for (input, expected_rd) in [
        ("http://www.ตัวอย่าง.ไทย/", "ตัวอย่าง.ไทย"),
        ("http://shishi.公司.cn/", "shishi.公司.cn"),
        ("http://www.食狮.中国/", "食狮.中国"),
    ] {
        let url = Url::parse(input).unwrap();
        let Some(Host::Domain(d)) = url.host() else {
            panic!("{input}: no domain");
        };
        let expected = Url::parse(&format!("http://{expected_rd}/")).unwrap();
        assert_eq!(registrable_domain(d), expected.host_str(), "{input}");
        assert_eq!(
            url.host().unwrap().registrable_domain(),
            expected.host_str()
        );
    }
    let url = Url::parse("http://公司.cn/").unwrap();
    assert!(is_public_suffix(url.host_str().unwrap()));
}

#[test]
fn rejects_non_candidates() {
    assert_eq!(public_suffix(""), None);
    assert_eq!(public_suffix("."), None);
    assert_eq!(public_suffix("a..com"), None);
    assert_eq!(public_suffix(".com"), None);
    assert_eq!(public_suffix("Example.COM"), None); // hosts are lower case
    assert_eq!(rd("127.0.0.1"), None);
    assert_eq!(rd("[::1]"), None);
    assert_eq!(rd(&"a.".repeat(200)), None);
    // A trailing dot is accepted and kept in the slice.
    assert_eq!(rd("www.example.com."), Some("example.com."));
    assert_eq!(public_suffix("example.com."), Some("com."));
    let ip = Url::parse("http://10.0.0.1/").unwrap();
    assert_eq!(ip.host().unwrap().registrable_domain(), None);
}

#[test]
fn sites() {
    let s = |u: &str| site(&Url::parse(u).unwrap()).map(|s| s.to_string());
    assert_eq!(
        s("https://a.b.example.co.uk:8443/x"),
        Some("https://example.co.uk".into())
    );
    assert_eq!(
        s("http://example.co.uk/"),
        Some("http://example.co.uk".into())
    );
    assert_eq!(
        s("https://user.github.io/"),
        Some("https://user.github.io".into())
    );
    assert_eq!(s("https://github.io/"), Some("https://github.io".into()));
    assert_eq!(s("http://127.0.0.1:8080/"), Some("http://127.0.0.1".into()));
    assert_eq!(s("http://[::1]/"), Some("http://[::1]".into()));
    assert_eq!(s("data:text/plain,x"), None);
    let a = site(&Url::parse("https://www.example.com/").unwrap()).unwrap();
    let b = site(&Url::parse("http://example.com/").unwrap()).unwrap();
    assert_ne!(a, b);
    assert!(a.same_site_schemeless(&b));
    assert_eq!(resincore_url::Site::parse(&a.to_string()), Some(a));
    assert_eq!(resincore_url::Site::parse("nope"), None);
}
