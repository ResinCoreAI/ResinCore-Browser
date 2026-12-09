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
    assert!(
        fetched.iter().any(|u| u == "https://site.test/ok.js"),
        "{fetched:?}"
    );
    assert!(
        !fetched.iter().any(|u| u.contains("evil.test")),
        "{fetched:?}"
    );
    assert!(
        !fetched.iter().any(|u| u.contains("other.test")),
        "{fetched:?}"
    );
}

#[test]
fn no_policy_changes_nothing() {
    let (h, _) = open(
        "",
        "<script>document.title = String(eval('1 + 1'));</script>",
    );
    assert!(h.title().starts_with("2 "), "{}", h.title());
}

/// A renderer stuck in one message (its busy count stays odd; here the test holds it, as a
/// `while (true) {}` would) gets the "not responding" bar after 5 s; "stop script" sets the
/// flag the renderer's realms check; still busy 2 s later, it is ended.
#[test]
fn hung_renderer_gets_the_bar_then_stop_then_is_ended() {
    use resincore_browser::{BarAction, HANG_AFTER_MS, KILL_AFTER_STOP_MS, TabContent};
    let (mut h, _) = open("", "<title>t</title>");
    let id = h.browser().active_tab().expect("tab");
    let tab = |h: &BrowserHarness| {
        h.browser()
            .tabs()
            .into_iter()
            .find(|t| t.id == id)
            .expect("tab")
    };
    let rid = tab(&h).renderer.expect("renderer");
    let watch = h
        .browser()
        .renderer_memory(rid)
        .expect("memory")
        .script_watch();
    let hang_bar = |h: &BrowserHarness| {
        h.browser()
            .bars()
            .iter()
            .any(|b| b.close == BarAction::CloseHang)
    };
    watch.begin();
    // The shell ticks soon after (`next_wake`); the browser sees the count then.
    assert!(h.browser().next_wake().is_some());
    h.tick(1);
    h.tick(HANG_AFTER_MS - 100);
    assert!(!hang_bar(&h));
    h.tick(200);
    assert!(hang_bar(&h));
    assert!(
        h.browser().bars()[0]
            .items
            .iter()
            .any(|i| i.action == Some(BarAction::StopScript))
    );
    h.command(Command::StopScript);
    assert!(watch.stop_requested());
    h.tick(KILL_AFTER_STOP_MS - 100);
    assert_eq!(tab(&h).content, TabContent::Page);
    h.tick(200);
    assert_eq!(tab(&h).content, TabContent::Crashed);
    assert!(!hang_bar(&h));
}

/// A renderer that answers after the stop keeps its page; the bar goes away.
#[test]
fn renderer_that_comes_back_keeps_its_page() {
    use resincore_browser::{BarAction, HANG_AFTER_MS, TabContent};
    let (mut h, _) = open("", "<title>t</title>");
    let id = h.browser().active_tab().expect("tab");
    let rid = h
        .browser()
        .tabs()
        .into_iter()
        .find(|t| t.id == id)
        .and_then(|t| t.renderer)
        .expect("renderer");
    let watch = h
        .browser()
        .renderer_memory(rid)
        .expect("memory")
        .script_watch();
    watch.begin();
    h.tick(1);
    h.tick(HANG_AFTER_MS + 100);
    assert!(
        h.browser()
            .bars()
            .iter()
            .any(|b| b.close == BarAction::CloseHang)
    );
    h.command(Command::StopScript);
    watch.end();
    let _ = watch.take_stop();
    h.tick(3_000);
    let t = h
        .browser()
        .tabs()
        .into_iter()
        .find(|t| t.id == id)
        .expect("tab");
    assert_eq!(t.content, TabContent::Page);
    assert!(
        !h.browser()
            .bars()
            .iter()
            .any(|b| b.close == BarAction::CloseHang)
    );
}
