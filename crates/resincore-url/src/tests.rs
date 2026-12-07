//! Unit tests for the public API.

use super::*;

fn p(s: &str) -> Url {
    Url::parse(s).unwrap_or_else(|e| panic!("{s:?} failed: {e}"))
}

fn href(s: &str) -> String {
    p(s).as_str().to_owned()
}

fn fails(s: &str) -> ParseErrorKind {
    Url::parse(s).expect_err(s).kind
}

#[test]
fn components() {
    let u = p("HTTP://user:pa%20ss@Example.COM:8080/a/b;c?q=1&r#frag");
    assert_eq!(
        u.as_str(),
        "http://user:pa%20ss@example.com:8080/a/b;c?q=1&r#frag"
    );
    assert_eq!(u.scheme(), "http");
    assert_eq!(u.username(), "user");
    assert_eq!(u.password(), Some("pa%20ss"));
    assert_eq!(u.host(), Some(&Host::Domain("example.com".into())));
    assert_eq!(u.host_str(), Some("example.com"));
    assert_eq!(u.port(), Some(8080));
    assert_eq!(u.port_or_known_default(), Some(8080));
    assert_eq!(u.path(), "/a/b;c");
    assert_eq!(u.query(), Some("q=1&r"));
    assert_eq!(u.fragment(), Some("frag"));
    assert_eq!(u.path_and_query(), "/a/b;c?q=1&r");
    assert_eq!(
        u.as_str_without_fragment(),
        "http://user:pa%20ss@example.com:8080/a/b;c?q=1&r"
    );
    assert!(u.is_special());
    assert_eq!(u.to_string(), u.as_str());
    assert_eq!(format!("{u:?}"), format!("Url({:?})", u.as_str()));
}

#[test]
fn default_ports() {
    for (s, default) in [
        ("http://h:80/", 80),
        ("https://h:443/", 443),
        ("ws://h:80/", 80),
        ("wss://h:443/", 443),
        ("ftp://h:21/", 21),
    ] {
        let u = p(s);
        assert_eq!(u.port(), None, "{s}");
        assert_eq!(u.port_or_known_default(), Some(default), "{s}");
        assert!(!u.as_str().contains(&format!(":{default}")));
    }
    assert_eq!(p("http://h:443/").port(), Some(443));
    assert_eq!(p("foo://h:80/").port(), Some(80));
    assert_eq!(p("foo://h/").port_or_known_default(), None);
    assert_eq!(p("http://h:/").port(), None);
    assert_eq!(p("http://h:00080/").port(), None);
    assert_eq!(fails("http://h:65536/"), ParseErrorKind::InvalidPort);
    assert_eq!(fails("http://h:8a/"), ParseErrorKind::InvalidPort);
    assert_eq!(p("http://h:65535/").port(), Some(65535));
}

#[test]
fn trimming_and_whitespace() {
    assert_eq!(href("  \u{0}\u{1f}http://h/ \u{1} "), "http://h/");
    assert_eq!(
        href("ht\ttp://ex\nam\rple.org/p\na"),
        "http://example.org/pa"
    );
}

#[test]
fn backslashes() {
    assert_eq!(href("http:\\\\h\\a\\b"), "http://h/a/b");
    assert_eq!(href("foo://h/\\a"), "foo://h/\\a");
    assert_eq!(fails("foo://h\\a"), ParseErrorKind::InvalidHost);
}

#[test]
fn paths_and_dots() {
    assert_eq!(href("http://h/a/./b/../c"), "http://h/a/c");
    assert_eq!(href("http://h/a/%2e/b/%2E%2e/c"), "http://h/a/c");
    assert_eq!(href("http://h/a/.."), "http://h/");
    assert_eq!(href("http://h/a/."), "http://h/a/");
    assert_eq!(href("http://h/../../x"), "http://h/x");
    assert_eq!(href("http://h"), "http://h/");
    assert_eq!(
        href("http://h/a b<>\"`{}"),
        "http://h/a%20b%3C%3E%22%60%7B%7D"
    );
    assert_eq!(href("http://h/\u{e9}"), "http://h/%C3%A9");
    assert_eq!(href("non-spec:/.//p"), "non-spec:/.//p");
    assert_eq!(p("non-spec:/.//p").path(), "//p");
    assert_eq!(href("non-spec:/..//p"), "non-spec:/.//p");
    assert_eq!(href("sc://h"), "sc://h");
    assert_eq!(p("sc://h").path(), "");
}

#[test]
fn query_and_fragment_encoding() {
    assert_eq!(
        href("http://h/?a b'\"#x y`"),
        "http://h/?a%20b%27%22#x%20y%60"
    );
    assert_eq!(href("sc://h/?a'b"), "sc://h/?a'b");
    assert_eq!(p("http://h/?").query(), Some(""));
    assert_eq!(p("http://h/#").fragment(), Some(""));
    assert_eq!(p("http://h/").query(), None);
    assert_eq!(p("http://h/").fragment(), None);
}

#[test]
fn userinfo() {
    assert_eq!(href("http://a@b@h/"), "http://a%40b@h/");
    assert_eq!(href("http://a:b:c@h/"), "http://a:b%3Ac@h/");
    assert_eq!(href("http://:@h/"), "http://h/");
    assert_eq!(href("http://u:@h/"), "http://u@h/");
    assert_eq!(p("http://:p@h/").username(), "");
    assert_eq!(p("http://:p@h/").password(), Some("p"));
    assert_eq!(fails("http://u@/"), ParseErrorKind::EmptyHost);
    assert_eq!(fails("http:///"), ParseErrorKind::EmptyHost);
}

#[test]
fn hosts() {
    assert_eq!(
        p("http://0x7f.1/").host(),
        Some(&Host::Ipv4(Ipv4Addr::new(127, 0, 0, 1)))
    );
    assert_eq!(p("http://[::1]:8080/").host_str(), Some("[::1]"));
    assert_eq!(p("http://[::1]:8080/").port(), Some(8080));
    assert_eq!(
        p("http://[1:2::3]/").host(),
        Some(&Host::Ipv6(Ipv6Addr::new(1, 2, 0, 0, 0, 0, 0, 3)))
    );
    assert_eq!(
        p("sc://Ex%41mple/").host(),
        Some(&Host::Opaque("Ex%41mple".into()))
    );
    assert_eq!(p("http://ไทย.com/").host_str(), Some("xn--o3cw4h.com"));
    assert_eq!(
        p("http://ทดสอบ.ไทย/").as_str(),
        "http://xn--l3cfk7dp.xn--o3cw4h/"
    );
    assert_eq!(p("http://ex%41mple.com/").host_str(), Some("example.com"));
    assert_eq!(fails("http://a b/"), ParseErrorKind::InvalidDomainCharacter);
    assert_eq!(
        fails("http://1.2.3.256/"),
        ParseErrorKind::InvalidIpv4Address
    );
    assert_eq!(fails("http://[::1/"), ParseErrorKind::InvalidIpv6Address);
    assert_eq!(fails("sc://a<b/"), ParseErrorKind::InvalidHost);
    assert_eq!(fails("http://a\u{fffd}b/"), ParseErrorKind::IdnaError);
    assert_eq!(p("http://XN--A/").host_str(), Some("xn--a"));
}

#[test]
fn file_urls() {
    let u = p("file:///C:/dir/file.txt");
    assert_eq!(u.host(), Some(&Host::Empty));
    assert_eq!(u.host_str(), Some(""));
    assert_eq!(u.path(), "/C:/dir/file.txt");
    assert_eq!(href("file:c:\\foo\\bar"), "file:///c:/foo/bar");
    assert_eq!(href("file:///C|/x"), "file:///C:/x");
    assert_eq!(href("file://localhost/x"), "file:///x");
    assert_eq!(href("file://server/share"), "file://server/share");
    assert_eq!(href("file:///C:/../.."), "file:///C:/");
    assert_eq!(href("file://C:/x"), "file:///C:/x");
    let base = p("file:///C:/a/b");
    assert_eq!(base.join("/x").unwrap().as_str(), "file:///C:/x");
    assert_eq!(base.join("..").unwrap().as_str(), "file:///C:/");
    assert_eq!(base.join("/D:/y").unwrap().as_str(), "file:///D:/y");
    assert_eq!(base.join("D:/y").unwrap().as_str(), "d:/y");
    assert_eq!(base.join("?q").unwrap().as_str(), "file:///C:/a/b?q");
}

#[test]
fn opaque_paths() {
    let u = p("mailto:User@Example.com?subject=hi");
    assert!(u.has_opaque_path());
    assert_eq!(u.host(), None);
    assert_eq!(u.host_str(), None);
    assert_eq!(u.path(), "User@Example.com");
    assert_eq!(u.query(), Some("subject=hi"));
    assert_eq!(
        href("data:text/plain,a b\u{e9}"),
        "data:text/plain,a b%C3%A9"
    );
    assert_eq!(href("sc:a #f"), "sc:a%20#f");
    assert_eq!(href("javascript:alert(1)"), "javascript:alert(1)");
    // A relative reference against an opaque-path base only works for fragments.
    assert_eq!(
        u.join("#x").unwrap().as_str(),
        "mailto:User@Example.com?subject=hi#x"
    );
    assert_eq!(
        u.join("x").unwrap_err().kind,
        ParseErrorKind::MissingSchemeNonRelativeUrl
    );
}

#[test]
fn relative_resolution() {
    let base = p("http://a/b/c/d;p?q");
    // RFC 3986 section 5.4 normal and abnormal examples.
    let cases = [
        ("g:h", "g:h"),
        ("g", "http://a/b/c/g"),
        ("./g", "http://a/b/c/g"),
        ("g/", "http://a/b/c/g/"),
        ("/g", "http://a/g"),
        ("//g", "http://g/"),
        ("?y", "http://a/b/c/d;p?y"),
        ("g?y", "http://a/b/c/g?y"),
        ("#s", "http://a/b/c/d;p?q#s"),
        ("g#s", "http://a/b/c/g#s"),
        (";x", "http://a/b/c/;x"),
        ("", "http://a/b/c/d;p?q"),
        (".", "http://a/b/c/"),
        ("./", "http://a/b/c/"),
        ("..", "http://a/b/"),
        ("../", "http://a/b/"),
        ("../g", "http://a/b/g"),
        ("../..", "http://a/"),
        ("../../g", "http://a/g"),
        ("../../../g", "http://a/g"),
        ("/./g", "http://a/g"),
        ("/../g", "http://a/g"),
        ("g.", "http://a/b/c/g."),
        ("..g", "http://a/b/c/..g"),
        ("./../g", "http://a/b/g"),
        ("g;x=1/../y", "http://a/b/c/y"),
        ("http:g", "http://a/b/c/g"),
        ("\\\\h\\x", "http://h/x"),
        ("https:g", "https://g/"),
    ];
    for (rel, expected) in cases {
        assert_eq!(base.join(rel).unwrap().as_str(), expected, "{rel}");
    }
    assert_eq!(
        Url::parse("/x").unwrap_err().kind,
        ParseErrorKind::MissingSchemeNonRelativeUrl
    );
    let base = p("http://u:p@h:81/a");
    assert_eq!(base.join("b").unwrap().as_str(), "http://u:p@h:81/b");
    assert_eq!(base.join("//o/").unwrap().as_str(), "http://o/");
}

#[test]
fn origins() {
    assert_eq!(
        p("https://h:443/x").origin().ascii_serialization(),
        "https://h"
    );
    assert_eq!(p("http://h:81/x").origin().to_string(), "http://h:81");
    assert_eq!(p("http://[::1]/").origin().to_string(), "http://[::1]");
    assert!(p("file:///x").origin().is_opaque());
    assert!(p("data:,x").origin().is_opaque());
    assert_eq!(p("blob:https://h/uuid").origin().to_string(), "https://h");
    assert!(p("blob:ftp://h/uuid").origin().is_opaque());
    assert!(
        p("http://h/a")
            .origin()
            .same_origin(&p("http://h:80/b").origin())
    );
    assert!(
        !p("http://h/")
            .origin()
            .same_origin(&p("https://h/").origin())
    );
    assert!(!Origin::Opaque.same_origin(&Origin::Opaque));
}

#[test]
fn traits() {
    let u: Url = "http://h/".parse().unwrap();
    assert_eq!(u, p("HTTP://H:80/"));
    let s: String = u.clone().into();
    assert_eq!(s, "http://h/");
    assert_eq!(AsRef::<str>::as_ref(&u), "http://h/");
    let mut set = std::collections::HashSet::new();
    set.insert(u);
    assert!(set.contains(&p("http://h")));
    assert_eq!(Host::Ipv6(Ipv6Addr::LOCALHOST).to_string(), "[::1]");
    let e = Url::parse("x").unwrap_err();
    assert_eq!(e.to_string(), "relative URL without a base");
}

#[test]
fn pseudo_random_inputs_do_not_panic_and_reparse_stably() {
    const PIECES: &[&str] = &[
        "http:",
        "https:",
        "file:",
        "sc:",
        "a:",
        "/",
        "//",
        "\\",
        "?",
        "#",
        "@",
        ":",
        "[",
        "]",
        ".",
        "..",
        "%2e",
        "%",
        "%41",
        "x",
        "Y",
        "0x",
        "1",
        "255",
        "C|",
        "c:",
        " ",
        "\t",
        "\u{e9}",
        "\u{e44}",
        "::",
        "1.2",
        "[::1]",
        "xn--",
        "%zz",
        "\u{ad}",
        "localhost",
        "-",
        "'",
        "\u{0}",
    ];
    let base = Url::parse("http://user:pw@example.com:81/a/b/c?q#f").unwrap();
    let file_base = Url::parse("file:///C:/dir/x").unwrap();
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    for _ in 0..20_000 {
        let mut input = String::new();
        // xorshift64
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let n = (state % 8) as usize + 1;
        let mut s = state;
        for _ in 0..n {
            input.push_str(PIECES[(s % PIECES.len() as u64) as usize]);
            s /= PIECES.len() as u64;
            if s == 0 {
                s = state.rotate_left(17) | 1;
            }
        }
        for url in [
            Url::parse(&input),
            base.join(&input),
            file_base.join(&input),
        ]
        .into_iter()
        .flatten()
        {
            // Every accessor must be callable.
            let _ = (url.scheme(), url.username(), url.password(), url.host_str());
            let _ = (url.path(), url.query(), url.fragment(), url.origin());
            let again = Url::parse(url.as_str())
                .unwrap_or_else(|e| panic!("{input:?} -> {url:?} does not reparse: {e}"));
            assert_eq!(again, url, "input {input:?}");
            assert_eq!(again.path(), url.path(), "input {input:?}");
        }
    }
}
