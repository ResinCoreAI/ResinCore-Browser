//! Acceptance of WP-LC (phase-3 design §16.7): tab lifecycle, memory pressure and the
//! renderer cap, driven through `BrowserHarness` with in-process renderers, a fake network
//! and memory reports made up by the test (the fake memory source).

use std::path::{Path, PathBuf};

use resincore_browser::{
    BrowserHarness, Command, FREEZE_AFTER_MS, FakeNet, FakeResponse, MemoryPolicy, MemoryReport,
    Profile, ShellEvent, Size, TabContent, TabId, TabInfo,
};
use resincore_ipc::codec::{BoundedString, BoundedVec};
use resincore_ipc::renderer::{FromRenderer, ToRenderer};
use resincore_ipc::types::{Disposition, Lifecycle, NavMethod, RendererId};
use resincore_store::downloads::DownloadState;

const MODERATE: u64 = 1_000;
const CRITICAL: u64 = 2_000;

fn sites() -> Vec<String> {
    (0..8).map(|i| format!("https://s{i}.test/")).collect()
}

fn net() -> FakeNet {
    let n = FakeNet::new();
    for (i, url) in sites().iter().enumerate() {
        n.add_html(url, &format!("<title>Site {i}</title><p>site {i}"));
    }
    n.add_html("https://s0.test/two", "<title>Two</title><p>two");
    n
}

fn policy(cap: usize) -> MemoryPolicy {
    MemoryPolicy {
        renderer_cap: cap,
        moderate: MODERATE,
        critical: CRITICAL,
    }
}

fn harness(n: &FakeNet, cap: usize) -> BrowserHarness {
    let mut h = BrowserHarness::new(Size::new(800, 500), Box::new(n.clone()));
    h.browser_mut().set_memory_policy(policy(cap));
    started(&mut h);
    h
}

/// Show the first frame, as the window does (tabs then load when shown, design §10).
fn started(h: &mut BrowserHarness) {
    h.frame();
    h.tick(1);
}

/// Open `url` in a new tab, which becomes active (the clock moves on first, so the tab left
/// is hidden at a time of its own).
fn open(h: &mut BrowserHarness, url: &str) -> TabId {
    h.tick(10);
    h.command(Command::NewTab);
    h.command(Command::Navigate(url.to_owned()));
    h.browser().active_tab().expect("active tab")
}

/// Show tab `id`, moving the clock on first so "hidden longest" is well defined.
fn show(h: &mut BrowserHarness, id: TabId) {
    h.tick(10);
    h.command(Command::ActivateTab(id));
}

fn tab(h: &BrowserHarness, id: TabId) -> TabInfo {
    h.browser()
        .tabs()
        .into_iter()
        .find(|t| t.id == id)
        .expect("tab")
}

fn report(h: &mut BrowserHarness, total: u64) {
    h.event(ShellEvent::Memory(MemoryReport {
        browser: total,
        ..MemoryReport::default()
    }));
}

fn lifecycles_sent(h: &BrowserHarness, rid: RendererId) -> Vec<Lifecycle> {
    h.sent()
        .iter()
        .filter(|(r, _)| *r == rid)
        .filter_map(|(_, m)| match m {
            ToRenderer::SetLifecycle(l) => Some(*l),
            _ => None,
        })
        .collect()
}

fn discarded(h: &BrowserHarness, id: TabId) -> bool {
    tab(h, id).content == TabContent::Discarded
}

#[test]
fn a_hidden_tab_is_frozen_after_five_minutes_and_thawed_when_shown() {
    let n = net();
    let mut h = harness(&n, 12);
    let a = open(&mut h, "https://s0.test/");
    let rid = tab(&h, a).renderer.expect("renderer");
    assert_eq!(tab(&h, a).lifecycle, Some(Lifecycle::Active));
    let b = open(&mut h, "https://s1.test/");
    assert_eq!(tab(&h, a).lifecycle, Some(Lifecycle::Background));

    h.clear_log();
    h.tick(FREEZE_AFTER_MS - 100);
    assert_eq!(tab(&h, a).lifecycle, Some(Lifecycle::Background));
    h.tick(200);
    assert_eq!(tab(&h, a).lifecycle, Some(Lifecycle::Frozen));
    assert_eq!(lifecycles_sent(&h, rid), vec![Lifecycle::Frozen]);
    // Its tiles go back to the renderer.
    assert!(
        h.sent()
            .iter()
            .any(|(r, m)| *r == rid && matches!(m, ToRenderer::TilesReleased(_)))
    );
    // The active tab is never frozen.
    assert_eq!(tab(&h, b).lifecycle, Some(Lifecycle::Active));

    show(&mut h, a);
    assert_eq!(tab(&h, a).lifecycle, Some(Lifecycle::Active));
    assert_eq!(
        lifecycles_sent(&h, rid),
        vec![Lifecycle::Frozen, Lifecycle::Active]
    );
    // It shows again: a fresh frame was drawn.
    assert!(!tab(&h, a).loading);
    assert_eq!(tab(&h, a).content, TabContent::Page);
}

#[test]
fn moderate_pressure_freezes_every_background_tab_at_once() {
    let n = net();
    let mut h = harness(&n, 12);
    let a = open(&mut h, "https://s0.test/");
    let b = open(&mut h, "https://s1.test/");
    let c = open(&mut h, "https://s2.test/");
    report(&mut h, MODERATE - 1);
    assert_eq!(tab(&h, a).lifecycle, Some(Lifecycle::Background));
    report(&mut h, MODERATE);
    for id in [a, b] {
        assert_eq!(tab(&h, id).lifecycle, Some(Lifecycle::Frozen));
        assert!(!discarded(&h, id));
    }
    assert_eq!(tab(&h, c).lifecycle, Some(Lifecycle::Active));
    assert_eq!(h.browser().discarded_tabs(), 0);
    assert_eq!(
        h.browser().memory_report().map(MemoryReport::total),
        Some(MODERATE)
    );
}

#[test]
fn critical_pressure_discards_the_tab_hidden_longest_one_per_report() {
    let n = net();
    let mut h = harness(&n, 12);
    let a = open(&mut h, "https://s0.test/");
    let b = open(&mut h, "https://s1.test/");
    let c = open(&mut h, "https://s2.test/");
    // Hidden longest: b (shown before a was shown again).
    show(&mut h, b);
    show(&mut h, a);
    show(&mut h, c);
    let renderers = h.renderer_count();

    report(&mut h, CRITICAL);
    assert!(discarded(&h, b), "{:?}", tab(&h, b));
    assert!(!discarded(&h, a));
    assert_eq!(tab(&h, b).renderer, None);
    assert_eq!(tab(&h, b).url, "https://s1.test/");
    assert_eq!(h.renderer_count(), renderers - 1);
    assert_eq!(h.browser().discarded_tabs(), 1);

    report(&mut h, CRITICAL);
    assert!(discarded(&h, a));
    // The active tab stays, however high the pressure.
    report(&mut h, u64::MAX);
    assert!(!discarded(&h, c));
    assert_eq!(h.browser().discarded_tabs(), 2);

    // A discarded tab loads again when shown.
    let fetched = n.fetched().len();
    show(&mut h, b);
    let t = tab(&h, b);
    assert_eq!(t.content, TabContent::Page);
    assert!(t.renderer.is_some());
    assert_eq!(t.title, "Site 1");
    assert_eq!(n.fetched().len(), fetched + 1);
}

#[test]
fn normal_pressure_discards_nothing() {
    let n = net();
    let mut h = harness(&n, 12);
    let a = open(&mut h, "https://s0.test/");
    open(&mut h, "https://s1.test/");
    report(&mut h, 0);
    report(&mut h, MODERATE - 1);
    assert_eq!(tab(&h, a).lifecycle, Some(Lifecycle::Background));
    assert_eq!(h.browser().discarded_tabs(), 0);
}

#[test]
fn pinned_tabs_and_tabs_with_form_state_are_never_discarded() {
    let n = net();
    let mut h = harness(&n, 12);
    let pinned = open(&mut h, "https://s0.test/");
    h.command(Command::PinTab {
        tab: pinned,
        pinned: true,
    });
    let form = open(&mut h, "https://s1.test/");
    let rid = tab(&h, form).renderer.expect("renderer");
    h.event(ShellEvent::Renderer(
        rid,
        FromRenderer::FormState(BoundedVec::new(b"name=typed".to_vec()).expect("state")),
    ));
    let other = open(&mut h, "https://s2.test/");
    for _ in 0..4 {
        report(&mut h, u64::MAX);
    }
    assert!(!discarded(&h, pinned));
    assert!(!discarded(&h, form));
    // Both are still frozen: freezing keeps state.
    assert_eq!(tab(&h, pinned).lifecycle, Some(Lifecycle::Frozen));
    assert_eq!(tab(&h, form).lifecycle, Some(Lifecycle::Frozen));
    assert_eq!(h.browser().discarded_tabs(), 0);

    // A navigation clears the form state; then the tab may go.
    show(&mut h, form);
    h.command(Command::Navigate("https://s3.test/".to_owned()));
    assert_eq!(h.browser().form_state(form), Some(&[][..]));
    open(&mut h, "https://s4.test/");
    // `other` was hidden longer, so it goes first.
    report(&mut h, u64::MAX);
    assert!(discarded(&h, other));
    assert!(!discarded(&h, form));
    report(&mut h, u64::MAX);
    assert!(discarded(&h, form));
    assert!(!discarded(&h, pinned));
}

/// A fresh directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "resincore-lifecycle-{name}-{}-{nanos}",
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

#[test]
fn a_tab_with_a_running_download_is_not_discarded() {
    let dir = TempDir::new("download");
    let n = net();
    n.add(
        "https://s0.test/big.bin",
        FakeResponse::file("application/octet-stream", &[7u8; 64], None),
    );
    let profile = Profile::open(dir.path()).expect("profile");
    let mut h = BrowserHarness::with_profile(Size::new(800, 500), Box::new(n.clone()), profile);
    h.browser_mut().set_memory_policy(policy(12));
    started(&mut h);
    let a = open(&mut h, "https://s0.test/");
    let rid = tab(&h, a).renderer.expect("renderer");
    n.set_paused(true);
    h.event(ShellEvent::Renderer(
        rid,
        FromRenderer::RequestNavigation {
            url: BoundedString::truncated("https://s0.test/big.bin"),
            method: NavMethod::Get,
            body: None,
            disposition: Disposition::Download,
            user_gesture: true,
        },
    ));
    assert_eq!(h.browser().downloads()[0].state, DownloadState::InProgress);
    open(&mut h, "https://s1.test/");
    report(&mut h, u64::MAX);
    assert!(!discarded(&h, a));

    n.set_paused(false);
    h.pump();
    assert_eq!(h.browser().downloads()[0].state, DownloadState::Complete);
    report(&mut h, u64::MAX);
    assert!(discarded(&h, a));
}

#[test]
fn at_the_cap_the_oldest_background_site_is_discarded_first() {
    let n = net();
    let mut h = harness(&n, 2);
    let a = open(&mut h, "https://s0.test/");
    let b = open(&mut h, "https://s1.test/");
    assert_eq!(h.browser().renderer_groups(), 2);
    // A same-site tab joins its site's process: no cap involved.
    let a2 = open(&mut h, "https://s0.test/two");
    assert_eq!(h.browser().renderer_groups(), 2);
    show(&mut h, b);
    show(&mut h, a2);

    // A third site: the group hidden longest (s1: b was shown before a2) goes.
    let c = open(&mut h, "https://s2.test/");
    assert!(discarded(&h, b));
    assert!(!discarded(&h, a));
    assert!(!discarded(&h, a2));
    assert_eq!(h.browser().renderer_groups(), 2);
    assert_eq!(h.browser().renderer_cap_exceeded(), 0);
    assert_eq!(tab(&h, c).title, "Site 2");
}

#[test]
fn at_the_cap_sites_without_cookies_share_a_process() {
    let n = net();
    for url in sites() {
        n.set_site_cookies(&url, false);
    }
    let mut h = harness(&n, 2);
    // Pinned tabs may not be discarded, so the cap must be met by sharing.
    let a = open(&mut h, "https://s0.test/");
    let b = open(&mut h, "https://s1.test/");
    for id in [a, b] {
        h.command(Command::PinTab {
            tab: id,
            pinned: true,
        });
    }
    assert!(h.browser().site_without_cookies("https://s0.test"));
    let c = open(&mut h, "https://s2.test/");
    assert_eq!(tab(&h, c).title, "Site 2");
    assert_eq!(h.browser().renderer_groups(), 2);
    assert_eq!(h.browser().renderer_cap_exceeded(), 0);
    assert!(!discarded(&h, a) && !discarded(&h, b));
}

#[test]
fn a_site_with_cookies_never_shares_a_process() {
    let n = net();
    n.set_site_cookies("https://s0.test/", false);
    n.set_site_cookies("https://s1.test/", false);
    n.set_site_cookies("https://s2.test/", true);
    let mut h = harness(&n, 2);
    let a = open(&mut h, "https://s0.test/");
    let b = open(&mut h, "https://s1.test/");
    for id in [a, b] {
        h.command(Command::PinTab {
            tab: id,
            pinned: true,
        });
    }
    let c = open(&mut h, "https://s2.test/");
    assert_eq!(tab(&h, c).title, "Site 2");
    assert!(!h.browser().site_without_cookies("https://s2.test"));
    assert_eq!(h.browser().renderer_groups(), 3);
    assert!(h.browser().renderer_cap_exceeded() >= 1);
}
