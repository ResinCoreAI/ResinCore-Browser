//! SEC (phase-4 design §14, M4.4): the Content Security Policy of a document is enforced on
//! both sides: the browser refuses subresources and `fetch()` it does not allow, the
//! renderer refuses inline scripts and `eval`.

use resincore_browser::{BrowserHarness, Command, FakeNet, FakeResponse, Size};

fn open(csp: &str, html: &str) -> (BrowserHarness, FakeNet) {
    let net = FakeNet::new();
    let mut page = FakeResponse::html(html);
    page.headers
        .push(("Content-Security-Policy".into(), csp.into()));
    net.add("https://site.test/", page);
    net.add(
        "https://site.test/ok.js",
        FakeResponse::file("text/javascript", b"window.okJs = 1;", None),
    );
    net.add(
        "https://evil.test/x.js",
        FakeResponse::file("text/javascript", b"document.title = 'evil';", None),
    );
    net.add_html("https://site.test/api", "fine");
    net.add_html("https://other.test/api", "secret");
    let mut h = BrowserHarness::new(Size::new(800, 600), Box::new(net.clone()));
    h.command(Command::Navigate("https://site.test/".into()));
    for _ in 0..10 {
        h.tick(16);
    }
    (h, net)
}

#[test]
fn csp_blocks_inline_scripts_eval_and_foreign_loads() {
    let html = "<title>start</title>\
        <script>window.noNonce = 1;</script>\
        <script nonce=n1>\
          var log = [];\
          try { eval('1'); log.push('eval ran'); } catch (e) { log.push(e.name); }\
          try { new Function('return 1'); log.push('Function ran'); } catch (e) { log.push(e.name); }\
          var s = document.createElement('script'); s.textContent = 'log.push(\"inserted ran\")';\
          document.head.appendChild(s);\
          fetch('/api').then(function () { log.push('same'); }, function () { log.push('same failed'); })\
            .then(function () { return fetch('https://other.test/api'); })\
            .then(function () { log.push('other'); }, function (e) { log.push('other:' + e.name); })\
            .then(function () { document.title = log.join(',') + ',' + (window.okJs || 0) + (window.noNonce || 0); });\
        </script>\
        <script src=/ok.js></script>\
        <script src=https://evil.test/x.js></script>";
    let (h, net) = open(
        "default-src 'self'; script-src 'self' 'nonce-n1'; connect-src 'self'",
        html,
    );
    assert!(
        h.title()
            .starts_with("EvalError,EvalError,same,other:TypeError,10 "),
        "{}",
        h.title()
    );
    let fetched = net.fetched();
    assert!(fetched.iter().any(|u| u == "https://site.test/ok.js"), "{fetched:?}");
    assert!(!fetched.iter().any(|u| u.contains("evil.test")), "{fetched:?}");
    assert!(!fetched.iter().any(|u| u.contains("other.test")), "{fetched:?}");
}

#[test]
fn no_policy_changes_nothing() {
    let (h, _) = open(
        "",
        "<script>document.title = String(eval('1 + 1'));</script>",
    );
    assert!(h.title().starts_with("2 "), "{}", h.title());
}
