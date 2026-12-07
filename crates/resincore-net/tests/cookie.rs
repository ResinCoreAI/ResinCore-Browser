//! Cookie jar tests: the examples of RFC 6265bis §3.1, Public Suffix List cases, `SameSite`,
//! prefixes, partitioning, expiry and the limits of phase-3 design §11.2.

use resincore_net::cookie::{
    CookieChange, CookieContext, CookieJar, CookieRejected, MAX_PER_SITE, MAX_TOTAL, SameSite,
    parse_set_cookie,
};
use resincore_url::Url;

const NOW: u64 = 1_700_000_000;

fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}

/// A same-site, top-level, first-party context.
fn ctx(u: &Url) -> CookieContext<'_> {
    CookieContext {
        url: u,
        same_site: true,
        top_level_navigation: true,
        safe_method: true,
        partition: None,
    }
}

fn set(jar: &mut CookieJar, u: &str, header: &str) -> Result<(), CookieRejected> {
    let u = url(u);
    jar.set_from_header(&ctx(&u), header, NOW)
}

fn get(jar: &mut CookieJar, u: &str) -> Option<String> {
    let u = url(u);
    jar.cookie_header(&ctx(&u), NOW)
}

#[test]
fn rfc6265bis_examples() {
    // §3.1: a host-only cookie.
    let mut jar = CookieJar::new();
    set(&mut jar, "https://example.com/", "SID=31d4d96e407aad42").unwrap();
    assert_eq!(
        get(&mut jar, "https://example.com/").as_deref(),
        Some("SID=31d4d96e407aad42")
    );
    assert_eq!(get(&mut jar, "https://www.example.com/"), None);

    // §3.1: Path and Domain widen the scope to subdomains.
    let mut jar = CookieJar::new();
    set(
        &mut jar,
        "https://example.com/",
        "SID=31d4d96e407aad42; Path=/; Domain=example.com",
    )
    .unwrap();
    assert_eq!(
        get(&mut jar, "https://www.example.com/x").as_deref(),
        Some("SID=31d4d96e407aad42")
    );

    // §3.1: Secure and HttpOnly; a second cookie.
    let mut jar = CookieJar::new();
    set(
        &mut jar,
        "https://example.com/",
        "SID=31d4d96e407aad42; Path=/; Secure; HttpOnly",
    )
    .unwrap();
    set(
        &mut jar,
        "https://example.com/",
        "lang=en-US; Path=/; Domain=example.com",
    )
    .unwrap();
    assert_eq!(
        get(&mut jar, "https://example.com/").as_deref(),
        Some("SID=31d4d96e407aad42; lang=en-US")
    );
    // The Secure cookie is not sent over http.
    assert_eq!(
        get(&mut jar, "http://example.com/").as_deref(),
        Some("lang=en-US")
    );

    // §3.1: Expires in the future keeps it; an Expires in the past removes it.
    let mut jar = CookieJar::new();
    set(
        &mut jar,
        "https://example.com/",
        "lang=en-US; Expires=Wed, 09 Jun 2100 10:18:14 GMT",
    )
    .unwrap();
    assert_eq!(
        get(&mut jar, "https://example.com/").as_deref(),
        Some("lang=en-US")
    );
    assert_eq!(
        set(
            &mut jar,
            "https://example.com/",
            "lang=; Expires=Sun, 06 Nov 1994 08:49:37 GMT"
        ),
        Err(CookieRejected::Expired)
    );
    assert_eq!(get(&mut jar, "https://example.com/"), None);
    assert!(jar.is_empty());
}

#[test]
fn parse_details() {
    let c = parse_set_cookie(
        "  a = b c ; Max-Age=10; Expires=Sun, 06 Nov 1994 08:49:37 GMT",
        NOW,
    )
    .unwrap();
    assert_eq!((c.name.as_str(), c.value.as_str()), ("a", "b c"));
    // Max-Age wins over Expires.
    assert_eq!(c.expires, Some(NOW + 10));
    // No '=': empty name.
    let c = parse_set_cookie("justvalue", NOW).unwrap();
    assert_eq!((c.name.as_str(), c.value.as_str()), ("", "justvalue"));
    // CTL characters make the whole header invalid; empty name and value too.
    assert_eq!(parse_set_cookie("a=b\x01", NOW), None);
    assert_eq!(parse_set_cookie("=", NOW), None);
    // The 4 KiB limit on name + value.
    assert!(parse_set_cookie(&format!("a={}", "x".repeat(4095)), NOW).is_some());
    assert_eq!(
        parse_set_cookie(&format!("a={}", "x".repeat(4096)), NOW),
        None
    );
    // Expiry is capped at 400 days.
    let c = parse_set_cookie("a=b; Max-Age=999999999", NOW).unwrap();
    assert_eq!(c.expires, Some(NOW + 400 * 86_400));
    // Unknown SameSite values mean the default; the last valid attribute wins.
    assert_eq!(
        parse_set_cookie("a=b; SameSite=bogus", NOW)
            .unwrap()
            .same_site,
        SameSite::Default
    );
    assert_eq!(
        parse_set_cookie("a=b; SameSite=Strict; samesite=lax", NOW)
            .unwrap()
            .same_site,
        SameSite::Lax
    );
    // Over-long attribute values are ignored.
    let long = format!("a=b; Path=/{}", "p".repeat(1100));
    assert_eq!(parse_set_cookie(&long, NOW).unwrap().path, None);
}

#[test]
fn public_suffix_domains_are_refused() {
    let mut jar = CookieJar::new();
    assert_eq!(
        set(&mut jar, "https://www.example.co.uk/", "a=1; Domain=co.uk"),
        Err(CookieRejected::Domain)
    );
    assert_eq!(
        set(&mut jar, "https://www.example.com/", "a=1; Domain=com"),
        Err(CookieRejected::Domain)
    );
    assert_eq!(
        set(&mut jar, "https://user.github.io/", "a=1; Domain=github.io"),
        Err(CookieRejected::Domain)
    );
    // A wildcard rule (*.ck): `test.ck` is a suffix.
    assert_eq!(
        set(&mut jar, "https://b.test.ck/", "a=1; Domain=test.ck"),
        Err(CookieRejected::Domain)
    );
    // Domain equal to the host that is itself a public suffix: becomes host-only.
    set(&mut jar, "https://github.io/", "a=1; Domain=github.io").unwrap();
    assert_eq!(get(&mut jar, "https://github.io/").as_deref(), Some("a=1"));
    assert_eq!(get(&mut jar, "https://user.github.io/"), None);
    // The registrable domain is fine.
    set(
        &mut jar,
        "https://www.example.co.uk/",
        "b=2; Domain=example.co.uk",
    )
    .unwrap();
    assert_eq!(
        get(&mut jar, "https://other.example.co.uk/").as_deref(),
        Some("b=2")
    );
    assert_eq!(get(&mut jar, "https://example2.co.uk/"), None);
    // A Domain the host does not domain-match.
    assert_eq!(
        set(
            &mut jar,
            "https://www.example.com/",
            "a=1; Domain=other.com"
        ),
        Err(CookieRejected::Domain)
    );
    assert_eq!(
        set(
            &mut jar,
            "https://www.example.com/",
            "a=1; Domain=ww.example.com"
        ),
        Err(CookieRejected::Domain)
    );
    // IP hosts: host-only, and Domain must equal the address.
    set(&mut jar, "http://10.0.0.1/", "ip=1").unwrap();
    assert_eq!(get(&mut jar, "http://10.0.0.1/").as_deref(), Some("ip=1"));
    assert_eq!(
        set(&mut jar, "http://10.0.0.1/", "ip=2; Domain=0.0.1"),
        Err(CookieRejected::Domain)
    );
    // A leading dot in Domain is ignored; case is folded.
    set(
        &mut jar,
        "https://a.Example.org/",
        "d=1; Domain=.EXAMPLE.org",
    )
    .unwrap();
    assert_eq!(
        get(&mut jar, "https://b.example.org/").as_deref(),
        Some("d=1")
    );
}

#[test]
fn paths() {
    let mut jar = CookieJar::new();
    set(&mut jar, "https://e.test/docs/page", "dflt=1").unwrap(); // default-path /docs
    set(&mut jar, "https://e.test/", "root=1; Path=/").unwrap();
    set(&mut jar, "https://e.test/", "deep=1; Path=/docs/web").unwrap();
    assert_eq!(get(&mut jar, "https://e.test/").as_deref(), Some("root=1"));
    assert_eq!(
        get(&mut jar, "https://e.test/docs").as_deref(),
        Some("dflt=1; root=1")
    );
    // Longer paths first.
    assert_eq!(
        get(&mut jar, "https://e.test/docs/web/x").as_deref(),
        Some("deep=1; dflt=1; root=1")
    );
    assert_eq!(
        get(&mut jar, "https://e.test/docsx").as_deref(),
        Some("root=1")
    );
}

#[test]
fn samesite_rules() {
    let mut jar = CookieJar::new();
    set(&mut jar, "https://a.test/", "none=1; SameSite=None; Secure").unwrap();
    set(&mut jar, "https://a.test/", "lax=1; SameSite=Lax").unwrap();
    set(&mut jar, "https://a.test/", "strict=1; SameSite=Strict").unwrap();
    set(&mut jar, "https://a.test/", "dflt=1").unwrap();
    let u = url("https://a.test/");
    let mut cross = CookieContext {
        url: &u,
        same_site: false,
        top_level_navigation: false,
        safe_method: true,
        partition: None,
    };
    // Cross-site subresource: only SameSite=None.
    assert_eq!(jar.cookie_header(&cross, NOW).as_deref(), Some("none=1"));
    // Cross-site top-level GET navigation: None, Lax and the default.
    cross.top_level_navigation = true;
    assert_eq!(
        jar.cookie_header(&cross, NOW).as_deref(),
        Some("none=1; lax=1; dflt=1")
    );
    // Cross-site POST navigation: Lax is not sent.
    cross.safe_method = false;
    assert_eq!(jar.cookie_header(&cross, NOW).as_deref(), Some("none=1"));
    // SameSite=None requires Secure.
    assert_eq!(
        set(&mut jar, "https://a.test/", "n2=1; SameSite=None"),
        Err(CookieRejected::SameSite)
    );
    // A cross-site subresource cannot set Lax/Strict/default cookies.
    let sub = CookieContext {
        url: &u,
        same_site: false,
        top_level_navigation: false,
        safe_method: true,
        partition: None,
    };
    assert_eq!(
        jar.set_from_header(&sub, "x=1; SameSite=Lax", NOW),
        Err(CookieRejected::SameSite)
    );
    assert_eq!(
        jar.set_from_header(&sub, "x=1", NOW),
        Err(CookieRejected::SameSite)
    );
    assert!(
        jar.set_from_header(&sub, "x=1; SameSite=None; Secure", NOW)
            .is_ok()
    );
}

#[test]
fn prefixes_and_secure() {
    let mut jar = CookieJar::new();
    assert_eq!(
        set(&mut jar, "http://a.test/", "s=1; Secure"),
        Err(CookieRejected::Secure)
    );
    assert_eq!(
        set(&mut jar, "https://a.test/", "__Secure-a=1"),
        Err(CookieRejected::Prefix)
    );
    set(&mut jar, "https://a.test/", "__Secure-a=1; Secure").unwrap();
    assert_eq!(
        set(&mut jar, "https://a.test/", "__Host-b=1; Secure"),
        Ok(())
    ); // Path defaults to "/"
    assert_eq!(
        set(&mut jar, "https://a.test/x/y", "__Host-c=1; Secure"),
        Err(CookieRejected::Prefix)
    );
    assert_eq!(
        set(
            &mut jar,
            "https://a.test/",
            "__Host-d=1; Secure; Path=/; Domain=a.test"
        ),
        Err(CookieRejected::Prefix)
    );
    assert_eq!(
        set(&mut jar, "https://a.test/", "__host-e=1; Path=/"),
        Err(CookieRejected::Prefix)
    );
    assert_eq!(
        set(&mut jar, "https://a.test/", "=__Host-f"),
        Err(CookieRejected::Prefix)
    );
    // Leave secure cookies alone: an insecure response may not overwrite or shadow one.
    set(&mut jar, "https://a.test/", "sid=secure; Secure; Path=/").unwrap();
    assert_eq!(
        set(&mut jar, "http://a.test/", "sid=evil; Path=/"),
        Err(CookieRejected::Secure)
    );
    assert_eq!(
        set(
            &mut jar,
            "http://www.a.test/",
            "sid=evil; Domain=a.test; Path=/x"
        ),
        Err(CookieRejected::Secure)
    );
    assert_eq!(set(&mut jar, "http://a.test/", "other=ok"), Ok(()));
}

#[test]
fn replacement_keeps_creation_and_records_changes() {
    let mut jar = CookieJar::new();
    let u = url("https://a.test/");
    jar.set_from_header(&ctx(&u), "p=1; Max-Age=100", NOW)
        .unwrap();
    jar.set_from_header(&ctx(&u), "p=2; Max-Age=100", NOW + 5)
        .unwrap();
    let c: Vec<_> = jar.iter().cloned().collect();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].value, "2");
    assert_eq!(c[0].creation, NOW);
    let changes = jar.take_changes();
    assert_eq!(changes.len(), 2);
    assert!(matches!(&changes[1], CookieChange::Upsert(x) if x.value == "2"));
    // A session cookie replacing a persistent one: removal recorded, not an upsert.
    jar.set_from_header(&ctx(&u), "p=3", NOW + 6).unwrap();
    assert!(matches!(jar.take_changes().as_slice(), [CookieChange::Remove(k)] if k.name == "p"));
    // Expiry: not sent after its time.
    jar.set_from_header(&ctx(&u), "q=1; Max-Age=10", NOW)
        .unwrap();
    assert_eq!(
        jar.cookie_header(&ctx(&u), NOW + 11).as_deref(),
        Some("p=3")
    );
}

#[test]
fn partitioned_third_party_cookies() {
    let mut jar = CookieJar::new();
    let u = url("https://widget.test/");
    let third = |top: &'static str| CookieContext {
        url: &u,
        same_site: false,
        top_level_navigation: false,
        safe_method: true,
        partition: Some(top),
    };
    jar.set_from_header(&third("https://a.test"), "tp=a; SameSite=None; Secure", NOW)
        .unwrap();
    // Visible under the same top-level site only.
    assert_eq!(
        jar.cookie_header(&third("https://a.test"), NOW).as_deref(),
        Some("tp=a")
    );
    assert_eq!(jar.cookie_header(&third("https://b.test"), NOW), None);
    // Not visible first-party either.
    assert_eq!(jar.cookie_header(&ctx(&u), NOW), None);
    // The same name under another partition is a different cookie.
    jar.set_from_header(&third("https://b.test"), "tp=b; SameSite=None; Secure", NOW)
        .unwrap();
    assert_eq!(jar.len(), 2);
    assert_eq!(
        jar.cookie_header(&third("https://b.test"), NOW).as_deref(),
        Some("tp=b")
    );
}

#[test]
fn per_site_and_total_limits() {
    let mut jar = CookieJar::new();
    let u = url("https://www.big.test/");
    for i in 0..MAX_PER_SITE + 20 {
        // Subdomain cookies count toward the same site.
        let header = format!("c{i}=v; Domain=big.test; Max-Age=1000");
        jar.set_from_header(&ctx(&u), &header, NOW + i as u64)
            .unwrap();
    }
    assert_eq!(jar.len(), MAX_PER_SITE);
    // The least recently used were evicted (and reported as removals).
    let names: Vec<String> = jar.iter().map(|c| c.name.clone()).collect();
    assert!(!names.contains(&"c0".to_owned()));
    assert!(names.contains(&format!("c{}", MAX_PER_SITE + 19)));
    let removals = jar
        .take_changes()
        .iter()
        .filter(|c| matches!(c, CookieChange::Remove(_)))
        .count();
    assert_eq!(removals, 20);

    let mut jar = CookieJar::new();
    let sites = MAX_TOTAL / 100 + 5;
    for s in 0..sites {
        let u = url(&format!("https://site{s}.test/"));
        for i in 0..100 {
            let t = NOW + (s * 100 + i) as u64;
            jar.set_from_header(&ctx(&u), &format!("c{i}=v"), t)
                .unwrap();
        }
    }
    assert_eq!(jar.len(), MAX_TOTAL);
    // The oldest site lost its cookies first.
    assert_eq!(get(&mut jar, "https://site0.test/"), None);
    assert!(get(&mut jar, &format!("https://site{}.test/", sites - 1)).is_some());
}

#[test]
fn persistence_round_trip() {
    let mut jar = CookieJar::new();
    let u = url("https://a.test/");
    jar.set_from_header(&ctx(&u), "keep=1; Max-Age=100", NOW)
        .unwrap();
    jar.set_from_header(&ctx(&u), "session=1", NOW).unwrap();
    jar.set_from_header(&ctx(&u), "soon=1; Max-Age=5", NOW)
        .unwrap();
    let stored: Vec<_> = jar
        .take_changes()
        .into_iter()
        .filter_map(|c| match c {
            CookieChange::Upsert(c) => Some(c),
            CookieChange::Remove(_) => None,
        })
        .collect();
    assert_eq!(stored.len(), 2); // session cookies are not persisted
    let mut next = CookieJar::from_stored(stored, NOW + 10);
    assert_eq!(
        next.cookie_header(&ctx(&u), NOW + 10).as_deref(),
        Some("keep=1")
    );
    // The expired one was dropped on load and reported.
    assert!(
        matches!(next.take_changes().as_slice(), [CookieChange::Remove(k)] if k.name == "soon")
    );
    next.clear_since(0);
    assert!(next.is_empty());
}
