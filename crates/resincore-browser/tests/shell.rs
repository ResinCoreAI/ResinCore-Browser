//! Acceptance of WP-SF (phase-3 design §15, §20.7): history and suggestions, bookmarks,
//! downloads, session restore, the four error pages, the update bar, `resincore://sandbox` and
//! the search engine of `resincore://settings`, driven through `BrowserHarness` with in-process renderers and a fake network. Profiles on
//! disk live in fresh directories under the system temp folder, removed afterwards.

use std::path::{Path, PathBuf};

use resincore_browser::{
    BrowserHarness, Command, ErrorKind, FakeNet, FakeResponse, Focus, LAST_UPDATE_CHECK, Layout,
    MAX_SUGGESTIONS, Profile, SEARCH_ENGINE_SETTING, SearchChoice, ShellEvent, ShellPage, Size,
    SystemRequest, TabContent, TabInfo, Typed, UPDATE_INTERVAL_MS, UpdateStatus, classify,
};
use resincore_ipc::codec::BoundedString;
use resincore_ipc::net::{FromNet, NetError};
use resincore_ipc::renderer::{FromRenderer, SandboxReport};
use resincore_ipc::types::{Disposition, Modifiers, NamedKey, NavMethod, RendererId};
use resincore_render::PxRect;
use resincore_store::downloads::DownloadState;

const W: u32 = 800;
const H: u32 = 500;
const CTRL: u8 = Modifiers::CTRL;

/// A fresh directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "resincore-browser-{name}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("temp dir");
        TempDir(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn page(title: &str) -> String {
    format!("<title>{title}</title><body style='margin:0'><h1>{title}</h1>")
}

fn net() -> FakeNet {
    let n = FakeNet::new();
    n.add_html("https://alpha.test/", &page("Alpha page"));
    n.add_html("https://beta.test/", &page("Beta page"));
    n.add_html("https://c.test/", &page("Gamma"));
    n
}

fn harness(n: &FakeNet) -> BrowserHarness {
    BrowserHarness::new(Size::new(W, H), Box::new(n.clone()))
}

fn on_profile(n: &FakeNet, dir: &Path) -> BrowserHarness {
    let profile = Profile::open(dir).expect("profile");
    BrowserHarness::with_profile(Size::new(W, H), Box::new(n.clone()), profile)
}

/// Type `text` in the address bar and press Enter.
fn go(h: &mut BrowserHarness, text: &str) {
    h.chord("l", CTRL);
    h.type_text(text);
    h.key(NamedKey::Enter, 0);
}

fn active(h: &BrowserHarness) -> TabInfo {
    let id = h.browser().active_tab().expect("active tab");
    h.browser()
        .tabs()
        .into_iter()
        .find(|t| t.id == id)
        .expect("tab")
}

fn renderer(h: &BrowserHarness) -> RendererId {
    active(h).renderer.expect("renderer")
}

fn centre(r: PxRect) -> (i32, i32) {
    (r.x + r.width as i32 / 2, r.y + r.height as i32 / 2)
}

fn click_line(h: &mut BrowserHarness, text: &str) {
    let r = h
        .browser()
        .page_line_rect(text)
        .unwrap_or_else(|| panic!("no line {text:?} in {:?}", h.browser().page()));
    let (x, y) = centre(r);
    h.click(x, y);
}

fn click_bar(h: &mut BrowserHarness, text: &str) {
    let r = h
        .browser()
        .bar_item_rect(text)
        .unwrap_or_else(|| panic!("no bar item {text:?} in {:?}", h.browser().bars()));
    let (x, y) = centre(r);
    h.click(x, y);
}

fn page_texts(h: &BrowserHarness) -> Vec<String> {
    h.browser()
        .page()
        .map(|p| p.lines.iter().map(|l| l.text.clone()).collect())
        .unwrap_or_default()
}

fn bar_texts(h: &BrowserHarness) -> Vec<String> {
    h.browser()
        .bars()
        .iter()
        .flat_map(|b| b.items.iter().map(|i| i.text.clone()))
        .collect()
}

/// The window kept by honouring `Redraw` effects equals a full composite.
fn assert_screen(h: &mut BrowserHarness) {
    let screen = h.screen();
    let full = h.frame();
    assert!(screen.pixels == full.pixels, "a Redraw effect is missing");
}

/// Show the first frame and let the deferred start-up run.
fn start(h: &mut BrowserHarness) {
    let _ = h.frame();
    h.tick(1);
}

fn checks(h: &BrowserHarness) -> usize {
    h.system_requests()
        .iter()
        .filter(|r| **r == SystemRequest::CheckForUpdate)
        .count()
}

#[test]
fn history_page_and_address_bar_suggestions() {
    let n = net();
    let mut h = harness(&n);
    go(&mut h, "alpha.test");
    go(&mut h, "beta.test");
    go(&mut h, "c.test");
    go(&mut h, "alpha.test");
    assert_eq!(active(&h).title, "Alpha page");

    // resincore://history lists the visits, newest first; a click opens one.
    go(&mut h, "resincore://history");
    let t = active(&h);
    assert_eq!(t.content, TabContent::Shell(ShellPage::History));
    assert_eq!(t.url, "resincore://history");
    let lines = page_texts(&h);
    assert_eq!(lines[0], "History");
    assert_eq!(lines[1], "Alpha page  -  https://alpha.test/");
    assert!(
        lines.contains(&"Gamma  -  https://c.test/".to_owned()),
        "{lines:?}"
    );
    assert_screen(&mut h);
    click_line(&mut h, "https://beta.test/");
    assert_eq!(active(&h).url, "https://beta.test/");
    assert_eq!(active(&h).content, TabContent::Page);

    // Prefix of the address (without scheme).
    h.chord("l", CTRL);
    h.type_text("alp");
    assert_eq!(
        h.browser().suggestions(),
        vec![("Alpha page".to_owned(), "https://alpha.test/".to_owned())]
    );
    assert_screen(&mut h);
    // Prefix of the title; Down selects, Enter opens it.
    h.chord("l", CTRL);
    h.type_text("gam");
    assert_eq!(
        h.browser().suggestions(),
        vec![("Gamma".to_owned(), "https://c.test/".to_owned())]
    );
    h.key(NamedKey::ArrowDown, 0);
    assert_eq!(h.browser().suggestion_selected(), Some(0));
    assert_screen(&mut h);
    h.key(NamedKey::Enter, 0);
    assert_eq!(active(&h).url, "https://c.test/");
    assert!(h.browser().suggestions().is_empty());
    assert_screen(&mut h);

    // A click on a suggestion opens it.
    h.chord("l", CTRL);
    h.type_text("bet");
    let row = Layout::new(W, &[false]).suggestion_rows(1)[0];
    let (x, y) = centre(row);
    h.click(x, y);
    assert_eq!(active(&h).url, "https://beta.test/");

    // Not a prefix: nothing.
    h.chord("l", CTRL);
    h.type_text("lpha");
    assert!(h.browser().suggestions().is_empty());
    h.key(NamedKey::Escape, 0);

    // The list is bounded.
    for i in 0..(MAX_SUGGESTIONS + 4) {
        let url = format!("https://s{i}.test/");
        n.add_html(&url, &page(&format!("Site {i}")));
        go(&mut h, &format!("s{i}.test"));
    }
    h.chord("l", CTRL);
    h.type_text("s");
    assert_eq!(h.browser().suggestions().len(), MAX_SUGGESTIONS);
    assert_screen(&mut h);
    // No search engine by default: text that is not an address still asks.
    h.key(NamedKey::Escape, 0);
    go(&mut h, "hello world");
    assert_eq!(h.browser().prompt(), Some("https://hello world"));
}

#[test]
fn bookmark_star_toggles_and_bookmarks_page_lists() {
    let n = net();
    let mut h = harness(&n);
    go(&mut h, "alpha.test");
    start(&mut h);
    assert_eq!(h.browser().bookmark_star(), Some(false));
    assert_screen(&mut h);

    // The star bookmarks the page.
    let star = Layout::new(W, &[false]).star;
    let (x, y) = centre(star);
    h.click(x, y);
    assert_eq!(h.browser().bookmark_star(), Some(true));
    assert_screen(&mut h);

    go(&mut h, "resincore://bookmarks");
    assert_eq!(
        h.browser().bookmark_star(),
        None,
        "no star on browser pages"
    );
    let lines = page_texts(&h);
    assert_eq!(lines[0], "Bookmarks");
    assert_eq!(lines[1], "Alpha page  -  https://alpha.test/");
    assert_screen(&mut h);

    // Back on the page the star is on; Ctrl+D removes the bookmark.
    h.command(Command::Back);
    assert_eq!(active(&h).url, "https://alpha.test/");
    assert_eq!(h.browser().bookmark_star(), Some(true));
    h.chord("d", CTRL);
    assert_eq!(h.browser().bookmark_star(), Some(false));
    assert_screen(&mut h);
    go(&mut h, "resincore://bookmarks");
    assert!(page_texts(&h)[1].starts_with("No bookmarks yet"));
}

#[test]
fn bookmarks_persist_in_a_profile_on_disk() {
    let dir = TempDir::new("bookmarks");
    let n = net();
    {
        let mut h = on_profile(&n, dir.path());
        go(&mut h, "beta.test");
        h.command(Command::ToggleBookmark);
    }
    let mut p = Profile::open(dir.path()).expect("profile");
    assert!(p.is_bookmarked("https://beta.test/"));
    assert_eq!(p.recent_history(10)[0].url, "https://beta.test/");
}

#[test]
fn an_image_address_opens_in_the_tab() {
    // A 1 × 1 GIF.
    const DOT: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\xff\xff\x00\x00\x00!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let n = net();
    n.add(
        "https://img.test/dot.gif",
        FakeResponse::file("image/gif", DOT, None),
    );
    n.add(
        "https://img.test/save.gif",
        FakeResponse::file("image/gif", DOT, Some("save.gif")),
    );
    let mut h = harness(&n);
    go(&mut h, "https://img.test/dot.gif");
    let t = active(&h);
    assert_eq!(t.content, TabContent::Page);
    assert_eq!(t.title, "dot.gif (GIF image, 1 \u{d7} 1 pixels)");
    assert!(h.browser().downloads().is_empty());
    // An attachment is still a download.
    go(&mut h, "https://img.test/save.gif");
    assert_eq!(h.browser().downloads()[0].name, "save.gif");
}

#[test]
fn downloads_go_to_the_bar_the_folder_and_the_downloads_page() {
    let dir = TempDir::new("downloads");
    let n = net();
    let body = b"%PDF-1.4 a small report".to_vec();
    n.add(
        "https://files.test/report",
        FakeResponse::file("application/pdf", &body, Some("report.pdf")),
    );
    let data: Vec<u8> = (0..100u8).collect();
    n.add(
        "https://files.test/data.bin",
        FakeResponse::file("application/octet-stream", &data, None),
    );
    n.add_html("https://files.test/", &page("Files"));
    n.fail("https://files.test/broken.zip", NetError::Connect);
    n.set_chunk_size(16);
    let mut h = on_profile(&n, dir.path());
    let folder = dir.path().join("Downloads");

    // An attachment opened as a document becomes a download; the tab stays.
    go(&mut h, "https://files.test/report");
    assert_eq!(active(&h).content, TabContent::NewTab);
    assert!(!active(&h).loading);
    let d = &h.browser().downloads()[0];
    assert_eq!(d.state, DownloadState::Complete);
    assert_eq!(d.name, "report.pdf");
    assert_eq!(d.received, body.len() as u64);
    assert_eq!(
        std::fs::read(folder.join("report.pdf")).expect("file"),
        body
    );
    assert!(!folder.join("report.pdf.part").exists());
    assert_eq!(bar_texts(&h)[0], "report.pdf: done");
    assert_screen(&mut h);

    // A download the page asks for (Disposition::Download): progress from the network.
    go(&mut h, "files.test");
    let rid = renderer(&h);
    h.event(ShellEvent::Renderer(
        rid,
        FromRenderer::RequestNavigation {
            url: BoundedString::truncated("https://files.test/data.bin"),
            method: NavMethod::Get,
            body: None,
            disposition: Disposition::Download,
            user_gesture: true,
        },
    ));
    assert_eq!(active(&h).url, "https://files.test/");
    let d = h.browser().downloads()[1].clone();
    assert_eq!(d.state, DownloadState::Complete);
    assert_eq!(d.name, "data.bin");
    assert_eq!((d.received, d.total), (100, Some(100)));
    assert_eq!(std::fs::read(folder.join("data.bin")).expect("file"), data);
    assert_eq!(d.path, Some(folder.join("data.bin")));

    // A failed one.
    h.event(ShellEvent::Renderer(
        rid,
        FromRenderer::RequestNavigation {
            url: BoundedString::truncated("https://files.test/broken.zip"),
            method: NavMethod::Get,
            body: None,
            disposition: Disposition::Download,
            user_gesture: true,
        },
    ));
    assert_eq!(h.browser().downloads()[2].state, DownloadState::Failed);
    assert!(
        bar_texts(&h)[0].ends_with(": failed"),
        "{:?}",
        bar_texts(&h)
    );
    assert_screen(&mut h);

    // The bar closes; the next download shows it again.
    let close = h.browser().bars()[0].close;
    assert_eq!(close, resincore_browser::BarAction::CloseDownloads);
    let bar = PxRect::new(
        0,
        H as i32 - resincore_browser::BAR_H as i32,
        W,
        resincore_browser::BAR_H,
    );
    h.click(bar.x + bar.width as i32 - 20, bar.y + 18);
    assert!(h.browser().bars().is_empty());
    assert_screen(&mut h);
    go(&mut h, "https://files.test/report");
    assert_eq!(h.browser().downloads()[3].name, "report (1).pdf");
    assert_eq!(bar_texts(&h)[0], "report (1).pdf: done");

    // "Open folder" asks the embedder; "All downloads" opens resincore://downloads.
    click_bar(&mut h, "Open folder");
    assert!(
        h.system_requests()
            .contains(&SystemRequest::OpenFolder(folder.clone())),
        "{:?}",
        h.system_requests()
    );
    click_bar(&mut h, "All downloads");
    assert_eq!(active(&h).content, TabContent::Shell(ShellPage::Downloads));
    let lines = page_texts(&h);
    assert_eq!(lines[0], "Downloads");
    assert_eq!(lines[1], "Open folder");
    assert!(lines[2].starts_with("report (1).pdf  -  done"), "{lines:?}");
    assert!(
        lines.iter().any(
            |l| l.starts_with("broken.zip  -  failed") || l.starts_with("(no name)  -  failed")
        ),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.starts_with("data.bin  -  done")),
        "{lines:?}"
    );
    assert_screen(&mut h);

    // The profile kept the list.
    drop(h);
    let mut p = Profile::open(dir.path()).expect("profile");
    let records = p.downloads(10);
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|r| r.state != DownloadState::InProgress));
}

#[test]
fn a_profile_in_memory_has_no_download_folder() {
    let n = net();
    n.add(
        "https://files.test/report",
        FakeResponse::file("application/pdf", b"x", Some("report.pdf")),
    );
    let mut h = harness(&n);
    go(&mut h, "https://files.test/report");
    assert_eq!(h.browser().downloads()[0].state, DownloadState::Failed);
}

#[test]
fn session_comes_back_after_a_crash() {
    let dir = TempDir::new("session");
    let n = net();
    let (before, active_before) = {
        let mut h = on_profile(&n, dir.path());
        go(&mut h, "alpha.test");
        go(&mut h, "beta.test");
        h.command(Command::OpenInNewTab("c.test".into()));
        h.command(Command::OpenInNewTab("alpha.test".into()));
        h.command(Command::NewTab);
        let tabs = h.browser().tabs();
        h.command(Command::PinTab {
            tab: tabs[0].id,
            pinned: true,
        });
        h.command(Command::ActivateTab(tabs[1].id));
        let tabs = h.browser().tabs();
        let active = h.browser().active_tab();
        // Dropped without `Quit` or any shutdown: what a crash leaves.
        (tabs, active)
    };
    assert_eq!(before.len(), 4);

    let mut h = on_profile(&n, dir.path());
    // Before the first frame only the session stub is read (design §10): the selected tab's
    // address and title, not loaded.
    let stub = h.browser().tabs();
    assert_eq!(stub.len(), 1, "{stub:?}");
    assert_eq!(
        (stub[0].url.as_str(), &stub[0].content),
        ("https://c.test/", &TabContent::Discarded)
    );
    assert_eq!(stub[0].title, "Gamma");
    assert_eq!(h.renderer_count(), 0);
    // The first frame, then the journal: every tab comes back.
    let _ = h.frame();
    h.tick(1);
    let after = h.browser().tabs();
    let urls = |v: &[TabInfo]| -> Vec<(u32, String, bool)> {
        v.iter()
            .map(|t| (t.id.0, t.url.clone(), t.pinned))
            .collect()
    };
    assert_eq!(urls(&after), urls(&before));
    assert_eq!(h.browser().active_tab(), active_before);
    // Inactive tabs stay discarded.
    assert_eq!(after[0].content, TabContent::Discarded);
    assert_eq!(after[3].content, TabContent::NewTab);
    assert!(after[0].can_back, "history came back");
    let t = active(&h);
    assert_eq!(
        (t.url.as_str(), &t.content),
        ("https://c.test/", &TabContent::Page)
    );
    assert_eq!(h.renderer_count(), 1);
    let tabs = h.browser().tabs();
    assert_eq!(tabs[0].content, TabContent::Discarded);
    assert_eq!(tabs[0].renderer, None);
    assert_eq!(tabs[2].renderer, None);
    assert_screen(&mut h);

    // A discarded tab loads when activated, with its history.
    h.command(Command::ActivateTab(tabs[0].id));
    let t = active(&h);
    assert_eq!(
        (t.url.as_str(), &t.content),
        ("https://beta.test/", &TabContent::Page)
    );
    assert!(t.can_back);
    h.command(Command::Back);
    assert_eq!(active(&h).url, "https://alpha.test/");
    assert_eq!(h.renderer_count(), 2);
    assert_screen(&mut h);

    // Closing a tab is journaled too.
    let gone = h.browser().tabs()[2].id;
    h.command(Command::CloseTab(gone));
    drop(h);
    let mut h = on_profile(&n, dir.path());
    start(&mut h);
    let ids: Vec<u32> = h.browser().tabs().iter().map(|t| t.id.0).collect();
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(&gone.0));
}

/// The first frame reads the session stub only (design §10); an event that could change the
/// tabs before it reads the journal first, so nothing done then is lost. A profile with a
/// journal and no stub (written before the stub existed) comes back after the first frame.
#[test]
fn session_stub_then_journal() {
    let dir = TempDir::new("stub");
    let n = net();
    {
        let mut h = on_profile(&n, dir.path());
        go(&mut h, "alpha.test");
        h.command(Command::OpenInNewTab("beta.test".into()));
    }
    let stub = resincore_store::profile::Profile::new(dir.path(), Default::default())
        .session_stub()
        .expect("read the stub")
        .expect("a stub");
    assert_eq!(stub.tab_count, 2);
    assert_eq!(stub.selected_url, "https://beta.test/");
    assert_eq!(stub.selected_title, "Beta page");

    // A navigation before the first frame acts on the restored session.
    let mut h = on_profile(&n, dir.path());
    assert_eq!(h.browser().tabs().len(), 1);
    go(&mut h, "c.test");
    let tabs = h.browser().tabs();
    assert_eq!(tabs.len(), 2, "{tabs:?}");
    assert_eq!(tabs[0].url, "https://alpha.test/");
    assert_eq!(active(&h).url, "https://c.test/");
    drop(h);

    // No stub: a new tab first, then the journal's tabs.
    std::fs::remove_file(dir.path().join(resincore_store::profile::SESSION_STUB_FILE))
        .expect("remove the stub");
    let mut h = on_profile(&n, dir.path());
    let first = h.browser().tabs();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].content, TabContent::NewTab);
    start(&mut h);
    let urls: Vec<String> = h.browser().tabs().iter().map(|t| t.url.clone()).collect();
    assert_eq!(urls, ["https://alpha.test/", "https://c.test/"]);
    assert_eq!(active(&h).content, TabContent::Page);
}

#[test]
fn error_page_network_offers_try_again() {
    let n = net();
    let mut h = harness(&n);
    go(&mut h, "nowhere.test");
    let t = active(&h);
    assert_eq!(t.url, "https://nowhere.test/");
    assert!(
        matches!(
            t.content,
            TabContent::Error {
                kind: ErrorKind::Network,
                ..
            }
        ),
        "{:?}",
        t.content
    );
    assert_eq!(
        h.browser().prompt(),
        None,
        "a name error is not an HTTPS-first failure"
    );
    let lines = page_texts(&h);
    assert_eq!(lines[0], "This page could not be opened");
    assert_eq!(lines[2], "The server's name could not be found.");
    assert_screen(&mut h);
    n.add_html("https://nowhere.test/", &page("Found"));
    click_line(&mut h, "Try again");
    let t = active(&h);
    assert_eq!((t.content, t.title.as_str()), (TabContent::Page, "Found"));
    assert!(!t.can_back, "the retry replaced the error entry");
    assert_screen(&mut h);
}

#[test]
fn error_page_certificate_does_not_load_the_page() {
    let n = net();
    n.fail("https://badcert.test/", NetError::Certificate);
    let mut h = harness(&n);
    go(&mut h, "https://badcert.test");
    let t = active(&h);
    assert!(
        matches!(
            t.content,
            TabContent::Error {
                kind: ErrorKind::Certificate,
                ..
            }
        ),
        "{:?}",
        t.content
    );
    assert_eq!(h.renderer_count(), 1);
    assert!(
        h.browser().prompt().is_none(),
        "an explicit https:// is not downgraded"
    );
    let lines = page_texts(&h);
    assert_eq!(lines[0], "This connection is not private");
    assert_eq!(lines[2], "The server's certificate is not valid.");
    assert_screen(&mut h);
}

#[test]
fn error_page_crash_reloads() {
    let n = net();
    let mut h = harness(&n);
    go(&mut h, "alpha.test");
    let rid = renderer(&h);
    h.event(ShellEvent::RendererGone(rid));
    assert_eq!(active(&h).content, TabContent::Crashed);
    assert_eq!(h.renderer_count(), 0);
    assert_eq!(page_texts(&h)[0], "This page stopped working");
    assert_screen(&mut h);
    click_line(&mut h, "Reload");
    let t = active(&h);
    assert_eq!(
        (t.content, t.url.as_str()),
        (TabContent::Page, "https://alpha.test/")
    );
    assert_eq!(h.renderer_count(), 1);
    assert_screen(&mut h);
}

#[test]
fn error_page_https_first_offers_http() {
    let n = net();
    n.fail("https://legacy.test/", NetError::Tls);
    n.add_html("http://legacy.test/", &page("Legacy"));
    let mut h = harness(&n);
    go(&mut h, "legacy.test");
    let t = active(&h);
    assert_eq!(t.url, "https://legacy.test/");
    assert!(
        matches!(
            t.content,
            TabContent::Error {
                kind: ErrorKind::HttpsFirst,
                ..
            }
        ),
        "{:?}",
        t.content
    );
    assert_eq!(page_texts(&h)[0], "This site has no secure connection");
    // The existing question, for the http:// address.
    assert_eq!(h.browser().prompt(), Some("http://legacy.test/"));
    assert_screen(&mut h);
    let (_, open, _) = Layout::new(W, &[false]).prompt();
    h.click(open.x + 5, open.y + 5);
    let t = active(&h);
    assert_eq!(
        (t.url.as_str(), t.title.as_str()),
        ("http://legacy.test/", "Legacy")
    );
    assert_eq!(t.content, TabContent::Page);
    assert_screen(&mut h);

    // Typed with https:// the failure is a plain network error, no question.
    go(&mut h, "https://legacy.test/");
    assert!(matches!(
        active(&h).content,
        TabContent::Error {
            kind: ErrorKind::Network,
            ..
        }
    ));
    assert_eq!(h.browser().prompt(), None);
}

#[test]
fn update_check_runs_after_the_first_frame_at_most_daily() {
    let dir = TempDir::new("update");
    let n = net();
    let first = {
        let mut h = on_profile(&n, dir.path());
        h.tick(10);
        assert_eq!(checks(&h), 0, "not before the first frame");
        start(&mut h);
        assert_eq!(checks(&h), 1);
        let first = h
            .browser()
            .profile()
            .setting_int(LAST_UPDATE_CHECK)
            .expect("last check saved");
        h.tick(60_000);
        assert_eq!(checks(&h), 1);
        assert!(h.browser().bars().is_empty());

        h.command(Command::UpdateResult(UpdateStatus::Available(
            "1.2.0".into(),
        )));
        assert!(bar_texts(&h)[0].starts_with("Update available: version 1.2.0"));
        assert_screen(&mut h);
        h.command(Command::UpdateResult(UpdateStatus::Staged("1.2.0".into())));
        assert_eq!(
            bar_texts(&h),
            vec!["Restart to finish updating to version 1.2.0.", "Restart"]
        );
        assert_screen(&mut h);
        click_bar(&mut h, "Restart");
        assert!(
            h.system_requests()
                .contains(&SystemRequest::RestartToUpdate)
        );
        h.command(Command::DismissUpdateBar);
        assert!(h.browser().bars().is_empty());
        assert_screen(&mut h);
        h.command(Command::UpdateResult(UpdateStatus::UpToDate));
        assert!(h.browser().bars().is_empty());
        first
    };
    // The last check is in the profile: a restart within 24 h does not check again.
    let mut h = on_profile(&n, dir.path());
    start(&mut h);
    assert_eq!(checks(&h), 0);
    // (Both browsers start from the system clock; a minute covers the time between them.)
    h.tick(UPDATE_INTERVAL_MS as u64 + 60_000);
    assert_eq!(checks(&h), 1);
    let last = h.browser().profile().setting_int(LAST_UPDATE_CHECK);
    assert!(
        last.is_some_and(|l| l >= first + UPDATE_INTERVAL_MS),
        "{last:?} after {first}"
    );
}

#[test]
fn sandbox_page_lists_each_process() {
    let n = net();
    let mut h = harness(&n);
    go(&mut h, "alpha.test");
    let alpha = renderer(&h);
    h.command(Command::OpenInNewTab("beta.test".into()));
    h.event(ShellEvent::Renderer(
        alpha,
        FromRenderer::SandboxStatus(SandboxReport::None),
    ));
    let site = h
        .browser()
        .sandbox_reports()
        .keys()
        .next()
        .cloned()
        .expect("a report");
    h.command(Command::OpenInNewTab("resincore://sandbox".into()));
    assert_eq!(active(&h).content, TabContent::Shell(ShellPage::Sandbox));
    let lines = page_texts(&h);
    assert_eq!(lines[0], "Sandbox");
    // The harness's network runs in this process.
    assert!(
        lines
            .iter()
            .any(|l| l == "Network process: none (runs inside the browser process)"),
        "{lines:?}"
    );
    assert!(
        lines.contains(&format!("Renderer for {site}: none")),
        "{lines:?}"
    );
    // The other renderer runs in this process (the harness) and reported nothing.
    assert!(
        lines
            .iter()
            .any(|l| l.ends_with(": none (runs inside the browser process)")),
        "{lines:?}"
    );
    assert_screen(&mut h);
    // A later report shows at once.
    h.event(ShellEvent::Renderer(
        alpha,
        FromRenderer::SandboxStatus(SandboxReport::Reduced(BoundedString::truncated("win32k"))),
    ));
    assert!(page_texts(&h).contains(&format!("Renderer for {site}: reduced (win32k)")));
    assert_screen(&mut h);
}

/// The network process's report (WP-SW): shown once it arrives, forgotten when the process
/// restarts (the new one reports its own).
#[test]
fn sandbox_page_shows_the_network_process() {
    let n = net();
    let mut h = harness(&n);
    h.command(Command::OpenInNewTab("resincore://sandbox".into()));
    h.event(ShellEvent::Net(FromNet::SandboxStatus(
        SandboxReport::Reduced(BoundedString::truncated("restricted token")),
    )));
    assert_eq!(
        h.browser().net_sandbox_report(),
        Some(&SandboxReport::Reduced(BoundedString::truncated(
            "restricted token"
        )))
    );
    let lines = page_texts(&h);
    assert!(
        lines
            .iter()
            .any(|l| l == "Network process: reduced (restricted token)"),
        "{lines:?}"
    );
    assert_screen(&mut h);
    h.event(ShellEvent::NetRestarted);
    assert_eq!(h.browser().net_sandbox_report(), None);
    assert!(
        page_texts(&h)
            .iter()
            .any(|l| l == "Network process: none (runs inside the browser process)")
    );
    assert_screen(&mut h);
}

#[test]
fn pages_cannot_open_browser_pages() {
    let n = net();
    let mut h = harness(&n);
    go(&mut h, "alpha.test");
    let rid = renderer(&h);
    h.event(ShellEvent::Renderer(
        rid,
        FromRenderer::RequestNavigation {
            url: BoundedString::truncated("resincore://history"),
            method: NavMethod::Get,
            body: None,
            disposition: Disposition::CurrentTab,
            user_gesture: true,
        },
    ));
    let t = active(&h);
    assert_eq!(
        (t.url.as_str(), t.content),
        ("https://alpha.test/", TabContent::Page)
    );
    // Typed, they open; unknown names are an address error.
    assert!(
        matches!(classify("resincore://history"), Typed::Open(u) if u.starts_with("resincore://history"))
    );
    go(&mut h, "resincore://nothing");
    assert!(matches!(
        active(&h).content,
        TabContent::Error {
            kind: ErrorKind::Address,
            ..
        }
    ));
    assert_eq!(
        ShellPage::from_url("RESINCORE://Downloads/"),
        Some(ShellPage::Downloads)
    );
    assert_eq!(ShellPage::from_url("resincore:/history"), None);
}

#[test]
fn search_engine_is_chosen_on_the_settings_page_and_kept() {
    let dir = TempDir::new("search");
    let n = net();
    n.add_html(
        "https://duckduckgo.com/?q=hello%20world",
        &page("Duck results"),
    );
    n.add_html(
        "https://s.test/find?q=%E0%B9%84%E0%B8%97%E0%B8%A2%20a%2Bb",
        &page("Mine"),
    );
    {
        let mut h = on_profile(&n, dir.path());
        assert_eq!(h.browser().search_choice(), &SearchChoice::None);
        go(&mut h, "hello world");
        assert_eq!(h.browser().prompt(), Some("https://hello world"));
        h.key(NamedKey::Escape, 0);

        // The toolbar button opens the settings page in a new tab; Ctrl+, finds it again.
        let tabs = h.browser().tabs().len();
        let (x, y) = centre(Layout::new(W, &[false]).settings);
        h.click(x, y);
        assert_eq!(h.browser().tabs().len(), tabs + 1);
        assert_eq!(active(&h).content, TabContent::Shell(ShellPage::Settings));
        h.chord("t", CTRL);
        h.chord(",", CTRL);
        assert_eq!(h.browser().tabs().len(), tabs + 2);
        assert_eq!(active(&h).content, TabContent::Shell(ShellPage::Settings));
        let texts = page_texts(&h);
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with("In use: No search engine"))
        );
        assert!(texts.iter().any(|t| t.starts_with("Startpage")));

        // Keyboard: Tab reaches the first engine (DuckDuckGo), Enter picks it.
        assert_eq!(h.browser().focus(), Focus::Content);
        h.key(NamedKey::Tab, 0);
        let focused = h
            .browser()
            .page()
            .and_then(|p| p.focused)
            .expect("focus ring");
        assert!(page_texts(&h)[focused].starts_with("DuckDuckGo"));
        assert_screen(&mut h);
        h.key(NamedKey::Enter, 0);
        assert_eq!(h.browser().search_choice().id(), "duckduckgo");
        assert!(
            page_texts(&h)
                .iter()
                .any(|t| t.starts_with("In use: DuckDuckGo"))
        );
        assert_screen(&mut h);

        // Text searches; addresses still open.
        go(&mut h, "hello world");
        assert_eq!(h.browser().prompt(), None);
        assert_eq!(active(&h).url, "https://duckduckgo.com/?q=hello%20world");
        go(&mut h, "alpha.test");
        assert_eq!(active(&h).url, "https://alpha.test/");

        // A custom engine, typed in the address bar: a bad one is refused with a reason.
        h.chord(",", CTRL);
        click_line(&mut h, "Set your own search engine");
        assert_eq!(h.browser().focus(), Focus::Address);
        h.type_text("Mine http://s.test/find?q=%s");
        h.key(NamedKey::Enter, 0);
        assert!(
            page_texts(&h)
                .iter()
                .any(|t| t.contains("must start with https://"))
        );
        assert_eq!(h.browser().search_choice().id(), "duckduckgo");
        assert!(h.browser().suggestions().is_empty());
        // Esc leaves the entry; clicking the button again starts it afresh.
        h.key(NamedKey::Escape, 0);
        assert!(
            !page_texts(&h)
                .iter()
                .any(|t| t.contains("must start with https://"))
        );
        click_line(&mut h, "Set your own search engine");
        h.type_text("Mine https://s.test/find?q=%s");
        h.key(NamedKey::Enter, 0);
        assert_eq!(h.browser().search_choice().id(), "custom");
        assert!(
            page_texts(&h)
                .iter()
                .any(|t| t.starts_with("In use: Mine (your own)"))
        );
        assert_eq!(active(&h).content, TabContent::Shell(ShellPage::Settings));
        go(&mut h, "ไทย a+b");
        assert_eq!(
            active(&h).url,
            "https://s.test/find?q=%E0%B9%84%E0%B8%97%E0%B8%A2%20a%2Bb"
        );
    }
    // Kept in the profile.
    {
        let p = Profile::open(dir.path()).expect("profile");
        assert_eq!(p.setting_str(SEARCH_ENGINE_SETTING), Some("custom"));
    }
    let h = on_profile(&n, dir.path());
    let e = h.browser().search_choice().engine().expect("engine");
    assert_eq!(e.name, "Mine");
}
