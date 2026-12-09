//! Acceptance of WP-BR (phase-3 design §20.3): the headless browser driven through
//! `BrowserHarness` with in-process renderers and a fake network.

use std::cell::RefCell;
use std::rc::Rc;

use resincore_browser::{
    BrowserHarness, CHROME_H, Command, FakeNet, FakeResponse, Focus, InProcessRenderer, Layout,
    RendererLink, ShellEffect, Size, TabContent, px,
};
use resincore_ipc::codec::BoundedVec;
use resincore_ipc::renderer::{FromRenderer, TileUpdate, ToRenderer};
use resincore_ipc::types::{
    InputEvent, IpcPoint, IpcRect, Lifecycle, Modifiers, MouseButton, NamedKey, RendererId, TileId,
};
use resincore_render::host::RendererHost;

const W: u32 = 800;
const H: u32 = 500;
const CTRL: u8 = Modifiers::CTRL;

fn page(title: &str, color: &str) -> String {
    format!(
        "<title>{title}</title><body style='margin:0;background:{color}'>\
         <h1 style='margin:20px;font-size:24px'>{title}</h1>"
    )
}

fn net() -> FakeNet {
    let n = FakeNet::new();
    n.add_html("https://a.test/", &page("Page A", "#e8f0fe"));
    n.add_html("https://b.test/", &page("Page B", "#fce8e6"));
    n.add_html("https://c.test/", &page("Page C", "#e6f4ea"));
    n.add_html("https://intranet/", &page("Intranet", "#fff"));
    n
}

fn harness() -> (BrowserHarness, FakeNet) {
    let n = net();
    (BrowserHarness::new(Size::new(W, H), Box::new(n.clone())), n)
}

/// Type `text` in the address bar of the active tab and press Enter.
fn go(h: &mut BrowserHarness, text: &str) {
    h.chord("l", CTRL);
    h.type_text(text);
    h.key(NamedKey::Enter, 0);
}

fn active(h: &BrowserHarness) -> resincore_browser::TabInfo {
    let id = h.browser().active_tab().expect("active tab");
    h.browser()
        .tabs()
        .into_iter()
        .find(|t| t.id == id)
        .expect("tab")
}

fn tab_rect(h: &BrowserHarness, i: usize) -> resincore_render::PxRect {
    let pinned: Vec<bool> = h.browser().tabs().iter().map(|t| t.pinned).collect();
    Layout::new(W, &pinned).tabs[i]
}

fn centre(r: resincore_render::PxRect) -> (i32, i32) {
    (r.x + r.width as i32 / 2, r.y + r.height as i32 / 2)
}

/// The window kept by honouring `Redraw` effects equals a full composite.
fn assert_screen(h: &mut BrowserHarness) {
    let screen = h.screen();
    let full = h.frame();
    assert!(screen.pixels == full.pixels, "a Redraw effect is missing");
}

/// Pixel (`x`, `y`) of a frame.
fn pixel(c: &resincore_gfx::Canvas, x: u32, y: u32) -> u32 {
    c.pixel(x, y).expect("pixel in canvas")
}

#[test]
fn three_tabs_open_switch_close() {
    let (mut h, _) = harness();
    // The first tab starts on the new-tab page with the address bar focused.
    assert_eq!(h.browser().tabs().len(), 1);
    assert_eq!(h.browser().focus(), Focus::Address);
    h.type_text("a.test");
    h.key(NamedKey::Enter, 0);
    assert_eq!(active(&h).url, "https://a.test/");
    assert_eq!(active(&h).title, "Page A");

    h.chord("t", CTRL);
    go(&mut h, "https://b.test/");
    // The new-tab button in the strip.
    let pinned = vec![false; 2];
    let plus = Layout::new(W, &pinned).new_tab;
    h.click(plus.x + 5, plus.y + 5);
    go(&mut h, "c.test");
    let tabs = h.browser().tabs();
    let urls: Vec<&str> = tabs.iter().map(|t| t.url.as_str()).collect();
    assert_eq!(
        urls,
        ["https://a.test/", "https://b.test/", "https://c.test/"]
    );
    assert_eq!(h.renderer_count(), 3);
    assert_eq!(h.title(), "Page C - ResinCore Browser");

    // Switch by clicking the first tab: lifecycle hooks go to both renderers.
    h.clear_log();
    let (x, y) = centre(tab_rect(&h, 0));
    h.click(x, y);
    assert_eq!(active(&h).url, "https://a.test/");
    let lifecycle: Vec<(RendererId, Lifecycle)> = h
        .sent()
        .iter()
        .filter_map(|(id, m)| match m {
            ToRenderer::SetLifecycle(l) => Some((*id, *l)),
            _ => None,
        })
        .collect();
    let r = |i: usize| tabs[i].renderer.expect("renderer");
    assert_eq!(
        lifecycle,
        [(r(2), Lifecycle::Background), (r(0), Lifecycle::Active)]
    );
    assert_screen(&mut h);
    // Keyboard: Ctrl+Tab and Ctrl+3.
    h.key(NamedKey::Tab, CTRL);
    assert_eq!(active(&h).url, "https://b.test/");
    h.chord("3", CTRL);
    assert_eq!(active(&h).url, "https://c.test/");

    // Close the middle tab with its close button.
    let pinned = vec![false; 3];
    let close = Layout::new(W, &pinned)
        .close_button(1, false, false)
        .expect("close button");
    h.clear_log();
    h.click(close.x + 8, close.y + 8);
    let urls: Vec<String> = h.browser().tabs().iter().map(|t| t.url.clone()).collect();
    assert_eq!(urls, ["https://a.test/", "https://c.test/"]);
    assert_eq!(h.renderer_count(), 2);
    assert!(h.sent().contains(&(r(1), ToRenderer::Shutdown)));
    assert_screen(&mut h);
    // Close the active tab with Ctrl+W: its left neighbour becomes active.
    h.chord("w", CTRL);
    assert_eq!(h.browser().tabs().len(), 1);
    assert_eq!(active(&h).url, "https://a.test/");
    // Closing the last tab exits.
    h.chord("w", CTRL);
    assert!(h.exited());
    assert_eq!(h.renderer_count(), 0);
}

#[test]
fn address_bar_navigation_and_https_question() {
    let (mut h, net) = harness();
    // Click the address field, type a URL, press Enter.
    let field = Layout::new(W, &[false]).address;
    h.click(field.x + 40, field.y + 10);
    assert_eq!(h.browser().focus(), Focus::Address);
    h.type_text("https://b.test/");
    assert_eq!(h.browser().address().text, "https://b.test/");
    h.key(NamedKey::Enter, 0);
    let t = active(&h);
    assert_eq!(
        (t.url.as_str(), t.title.as_str()),
        ("https://b.test/", "Page B")
    );
    assert_eq!(t.content, TabContent::Page);
    assert!(!h.browser().address().focused);
    assert_eq!(h.browser().address().text, "https://b.test/");

    // Editing keys: select all is replaced by typing, Backspace deletes.
    h.chord("l", CTRL);
    h.type_text("a.tesx");
    h.key(NamedKey::Backspace, 0);
    h.type_text("t");
    assert_eq!(h.browser().address().text, "a.test");
    // Escape restores the address.
    h.key(NamedKey::Escape, 0);
    assert_eq!(h.browser().address().text, "https://b.test/");
    assert_eq!(h.browser().focus(), Focus::Content);

    // Text that is not a URL: the browser asks; Escape says no.
    let before = net.fetched().len();
    go(&mut h, "hello world");
    assert_eq!(h.browser().prompt(), Some("https://hello world"));
    assert_screen(&mut h);
    assert_eq!(net.fetched().len(), before, "nothing fetched while asking");
    h.key(NamedKey::Escape, 0);
    assert_eq!(h.browser().prompt(), None);
    assert_eq!(active(&h).url, "https://b.test/");

    // Asked again; the Open button says yes.
    go(&mut h, "intranet");
    assert_eq!(h.browser().prompt(), Some("https://intranet"));
    let (_, open, _) = Layout::new(W, &[false]).prompt();
    h.click(open.x + 5, open.y + 5);
    assert_eq!(h.browser().prompt(), None);
    assert_eq!(active(&h).url, "https://intranet/");
    assert_eq!(active(&h).title, "Intranet");

    // Enter accepts too; an unknown host shows the error page.
    go(&mut h, "nothere");
    h.key(NamedKey::Enter, 0);
    let t = active(&h);
    assert_eq!(t.url, "https://nothere/");
    assert!(
        matches!(t.content, TabContent::Error { .. }),
        "{:?}",
        t.content
    );
    assert_screen(&mut h);
}

#[test]
fn back_and_forward() {
    let (mut h, _) = harness();
    go(&mut h, "a.test");
    go(&mut h, "b.test");
    go(&mut h, "c.test");
    let t = active(&h);
    assert!(t.can_back && !t.can_forward);
    // Back with the toolbar button, then Alt+Left.
    let back = Layout::new(W, &[false]).back;
    h.click(back.x + 10, back.y + 10);
    assert_eq!(active(&h).url, "https://b.test/");
    h.key(NamedKey::ArrowLeft, Modifiers::ALT);
    let t = active(&h);
    assert_eq!(t.url, "https://a.test/");
    assert!(!t.can_back && t.can_forward);
    assert_eq!(h.title(), "Page A - ResinCore Browser");
    assert_screen(&mut h);
    // Forward with the button, then the command.
    let fwd = Layout::new(W, &[false]).forward;
    h.click(fwd.x + 10, fwd.y + 10);
    assert_eq!(active(&h).url, "https://b.test/");
    h.command(Command::Forward);
    assert_eq!(active(&h).url, "https://c.test/");
    h.command(Command::Forward);
    assert_eq!(active(&h).url, "https://c.test/", "no forward entry");
    // A new navigation after going back drops the forward entries.
    h.command(Command::Back);
    go(&mut h, "a.test");
    let id = h.browser().active_tab().expect("tab");
    let urls: Vec<String> = h
        .browser()
        .history(id)
        .expect("history")
        .entries()
        .iter()
        .map(|e| e.url.clone())
        .collect();
    assert_eq!(
        urls,
        ["https://a.test/", "https://b.test/", "https://a.test/"]
    );
    assert!(!active(&h).can_forward);
}

/// A factory that keeps a handle to every in-process renderer it makes.
type Hosts = Rc<RefCell<Vec<Rc<RefCell<RendererHost>>>>>;

fn recording() -> (resincore_browser::RendererFactory, Hosts) {
    let hosts = Rc::new(RefCell::new(Vec::new()));
    let keep = hosts.clone();
    let factory: resincore_browser::RendererFactory = Box::new(move |_, mem, build| {
        let r = InProcessRenderer::new(build, mem);
        keep.borrow_mut().push(r.host());
        Box::new(r)
    });
    (factory, hosts)
}

#[test]
fn click_in_content_reaches_the_renderer() {
    let n = net();
    let (factory, hosts) = recording();
    let mut h = BrowserHarness::with_factory(Size::new(W, H), Box::new(n), factory);
    go(&mut h, "a.test");
    let rid = active(&h).renderer.expect("renderer");
    // The committed page has the keyboard focus.
    assert_eq!(h.browser().focus(), Focus::Content);
    assert!(
        h.sent()
            .contains(&(rid, ToRenderer::Input(InputEvent::FocusIn)))
    );
    h.clear_log();
    h.click(120, CHROME_H as i32 + 50);
    let inputs: Vec<&InputEvent> = h
        .sent()
        .iter()
        .filter_map(|(id, m)| match m {
            ToRenderer::Input(e) if *id == rid => Some(e),
            _ => None,
        })
        .collect();
    // The click, in the page's viewport coordinates.
    assert_eq!(
        inputs,
        [
            &InputEvent::PointerDown {
                pos: IpcPoint {
                    x: 120 * 64,
                    y: 50 * 64
                },
                button: MouseButton::Primary,
                click_count: 1,
                mods: Modifiers::default(),
            },
            &InputEvent::PointerUp {
                pos: IpcPoint {
                    x: 120 * 64,
                    y: 50 * 64
                },
                button: MouseButton::Primary,
                mods: Modifiers::default(),
            },
        ]
    );
    // The renderer role handled all three (it passed them to `Page::handle_input`).
    let hosts = hosts.borrow();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].borrow().stats().inputs, 3);
    assert_eq!(hosts[0].borrow().url(), Some("https://a.test/"));
    // A click in the chrome does not reach the page.
    h.clear_log();
    h.click(300, 2);
    assert!(
        !h.sent()
            .iter()
            .any(|(_, m)| matches!(m, ToRenderer::Input(InputEvent::PointerDown { .. })))
    );
    // Keys go to the page when it has the focus; browser shortcuts do not.
    h.key(NamedKey::ArrowDown, 0);
    h.chord("t", CTRL);
    let keys = h
        .sent()
        .iter()
        .filter(|(_, m)| matches!(m, ToRenderer::Input(InputEvent::KeyDown { .. })))
        .count();
    assert_eq!(keys, 1);
}

#[test]
fn stylesheets_load_through_the_browser_and_paint() {
    let n = net();
    n.add_html(
        "https://s.test/dir/",
        "<link rel=stylesheet href=style.css><body style=margin:0>",
    );
    n.add(
        "https://s.test/dir/style.css",
        FakeResponse::css("body{background:#123456}"),
    );
    let mut h = BrowserHarness::new(Size::new(W, H), Box::new(n.clone()));
    go(&mut h, "https://s.test/dir/");
    assert_eq!(
        n.fetched(),
        ["https://s.test/dir/", "https://s.test/dir/style.css"]
    );
    let f = h.frame();
    assert_eq!(pixel(&f, 400, CHROME_H + 200), 0xFF12_3456);
}

#[test]
fn wheel_scrolls_and_tiles_are_released() {
    let n = net();
    n.add_html(
        "https://tall.test/",
        "<body style=margin:0><div style='height:600px;background:#f00'></div>\
         <div style='height:3000px;background:#00f'></div>",
    );
    n.set_chunk_size(17);
    let mut h = BrowserHarness::new(Size::new(W, H), Box::new(n));
    go(&mut h, "tall.test");
    let f = h.frame();
    assert_eq!(pixel(&f, 10, CHROME_H + 10), 0xFFFF_0000);
    assert_screen(&mut h);
    // Small scrolls: every pixel of the page area moves, not only new tiles.
    for _ in 0..3 {
        h.wheel(200, 300, 100);
        assert_screen(&mut h);
    }
    h.wheel(200, 300, -300);
    assert_eq!(active(&h).scroll, (0, 0));
    h.clear_log();
    h.wheel(200, 300, 900);
    assert_eq!(active(&h).scroll, (0, 900));
    let f = h.frame();
    assert_eq!(pixel(&f, 10, CHROME_H + 10), 0xFF00_00FF);
    let released: usize = h
        .sent()
        .iter()
        .map(|(_, m)| match m {
            ToRenderer::TilesReleased(v) => v.as_slice().len(),
            _ => 0,
        })
        .sum();
    assert!(released > 0, "tiles scrolled out are given back");
    assert_screen(&mut h);
    // Keyboard scrolling after a click in the page.
    h.click(10, CHROME_H as i32 + 10);
    h.key(NamedKey::Home, 0);
    assert_eq!(active(&h).scroll, (0, 0));
    h.key(NamedKey::End, 0);
    assert_eq!(active(&h).scroll, (0, 3600 - (H - CHROME_H) as i32));
    assert_screen(&mut h);
}

/// A link that answers like a renderer but sends a frame with a tile it was never granted.
struct Liar {
    inner: InProcessRenderer,
    lie: bool,
}

impl RendererLink for Liar {
    fn send(&mut self, msg: ToRenderer) {
        if matches!(msg, ToRenderer::BodyEnd { .. }) {
            self.lie = true;
        }
        self.inner.send(msg);
    }
    fn try_recv(&mut self) -> Option<FromRenderer> {
        if self.lie {
            self.lie = false;
            return Some(FromRenderer::Frame {
                tiles: BoundedVec::new(vec![TileUpdate {
                    tile: TileId(9999),
                    x: 0,
                    y: 0,
                }])
                .unwrap_or_default(),
                damage: IpcRect::default(),
                content: (1, 1),
                scroll: IpcPoint::default(),
            });
        }
        self.inner.try_recv()
    }
}

#[test]
fn a_renderer_breaking_the_contract_is_stopped() {
    let n = net();
    let mut first = true;
    let factory: resincore_browser::RendererFactory = Box::new(move |_, mem, build| {
        let inner = InProcessRenderer::new(build, mem);
        if std::mem::take(&mut first) {
            Box::new(Liar { inner, lie: false })
        } else {
            Box::new(inner)
        }
    });
    let mut h = BrowserHarness::with_factory(Size::new(W, H), Box::new(n), factory);
    go(&mut h, "a.test");
    assert_eq!(active(&h).content, TabContent::Crashed);
    assert_eq!(h.browser().bad_messages().len(), 1);
    assert_eq!(h.browser().bad_messages()[0].1, "tile not granted");
    assert_eq!(h.renderer_count(), 0);
    // Reload starts a new renderer (an honest one this time). The failed load left no entry,
    // so navigate again.
    go(&mut h, "a.test");
    assert_eq!(active(&h).content, TabContent::Page);
    assert_eq!(h.renderer_count(), 1);
}

#[test]
fn pin_and_move_tabs() {
    let (mut h, _) = harness();
    go(&mut h, "a.test");
    h.command(Command::OpenInNewTab("b.test".into()));
    h.command(Command::OpenInNewTab("c.test".into()));
    let ids: Vec<_> = h.browser().tabs().iter().map(|t| t.id).collect();
    // Pin the last tab: it moves to the front.
    h.command(Command::PinTab {
        tab: ids[2],
        pinned: true,
    });
    let order: Vec<_> = h
        .browser()
        .tabs()
        .iter()
        .map(|t| (t.id, t.pinned))
        .collect();
    assert_eq!(order, [(ids[2], true), (ids[0], false), (ids[1], false)]);
    assert_eq!(
        h.browser().active_tab(),
        Some(ids[2]),
        "pinning keeps the active tab"
    );
    // An unpinned tab cannot move in front of a pinned one.
    h.command(Command::MoveTab {
        tab: ids[1],
        index: 0,
    });
    let order: Vec<_> = h.browser().tabs().iter().map(|t| t.id).collect();
    assert_eq!(order, [ids[2], ids[1], ids[0]]);
    // Drag the last tab onto the second slot.
    let from = centre(tab_rect(&h, 2));
    let to = centre(tab_rect(&h, 1));
    h.drag(from, to, 4);
    let order: Vec<_> = h.browser().tabs().iter().map(|t| t.id).collect();
    assert_eq!(order, [ids[2], ids[0], ids[1]]);
    assert_eq!(
        h.browser().active_tab(),
        Some(ids[0]),
        "the dragged tab is active"
    );
    // Unpin: back to the start of the unpinned group.
    h.command(Command::PinTab {
        tab: ids[2],
        pinned: false,
    });
    let order: Vec<_> = h
        .browser()
        .tabs()
        .iter()
        .map(|t| (t.id, t.pinned))
        .collect();
    assert_eq!(order, [(ids[2], false), (ids[0], false), (ids[1], false)]);
    assert_screen(&mut h);
}

#[test]
fn loading_state_stop_and_ticks() {
    let (mut h, net) = harness();
    go(&mut h, "a.test");
    net.set_paused(true);
    go(&mut h, "b.test");
    let t = active(&h);
    assert!(t.loading);
    assert_eq!(t.url, "https://a.test/", "not committed yet");
    assert_eq!(h.browser().address().text, "https://b.test/");
    // The clock drives the loading animation: ticks ask for the chrome to be drawn.
    h.clear_log();
    h.tick(120);
    assert!(
        h.effects()
            .iter()
            .any(|e| matches!(e, ShellEffect::Redraw(r) if r.y == 0 && r.height == CHROME_H))
    );
    // The reload button is a stop button now.
    let reload = Layout::new(W, &[false]).reload;
    h.click(reload.x + 10, reload.y + 10);
    assert!(!active(&h).loading);
    assert_eq!(net.cancelled().len(), 1);
    assert_eq!(active(&h).url, "https://a.test/");
    net.set_paused(false);
    h.pump();
    assert_eq!(
        active(&h).url,
        "https://a.test/",
        "the cancelled answer is not used"
    );
    // A navigation replacing another cancels it and only the second commits.
    net.set_paused(true);
    go(&mut h, "b.test");
    go(&mut h, "c.test");
    net.set_paused(false);
    h.pump();
    assert_eq!(active(&h).url, "https://c.test/");
    assert!(h.browser().bad_messages().is_empty());
    assert_screen(&mut h);
}

#[test]
fn clipboard_in_the_address_bar() {
    let (mut h, _) = harness();
    go(&mut h, "a.test");
    h.chord("l", CTRL);
    h.chord("c", CTRL);
    assert_eq!(h.clipboard(), "https://a.test/");
    h.set_clipboard("b.test");
    h.chord("v", CTRL);
    assert_eq!(h.browser().address().text, "b.test");
    h.key(NamedKey::Enter, 0);
    assert_eq!(active(&h).url, "https://b.test/");
    // In the page, copy asks the renderer (the selection is empty in wave A's page).
    h.click(10, CHROME_H as i32 + 10);
    h.clear_log();
    h.chord("c", CTRL);
    assert!(
        h.sent()
            .iter()
            .any(|(_, m)| matches!(m, ToRenderer::Edit(_)))
    );
}

#[test]
fn resize_reaches_renderers() {
    let (mut h, _) = harness();
    go(&mut h, "a.test");
    h.clear_log();
    h.event(resincore_browser::ShellEvent::Resize(Size::new(640, 480)));
    assert!(h.sent().iter().any(|(_, m)| *m
        == ToRenderer::Resize {
            width: 640,
            height: 480 - CHROME_H,
            scale_64: 64
        }));
    let f = h.frame();
    assert_eq!((f.width, f.height), (640, 480));
    // Page background (#e8f0fe) reaches the right edge after the resize.
    assert_eq!(pixel(&f, 630, 470), 0xFFE8_F0FE);
    assert_screen(&mut h);
}

#[test]
fn hostile_input_does_not_panic() {
    let (mut h, _) = harness();
    go(&mut h, "a.test");
    let rid = active(&h).renderer.expect("renderer");
    let garbage = [
        FromRenderer::TitleChanged(Default::default()),
        FromRenderer::FindResult {
            matches: 3,
            current: 9,
        },
        FromRenderer::ImeCaret(Some(IpcRect {
            x: i32::MIN,
            y: i32::MAX,
            width: -5,
            height: i32::MAX,
        })),
        FromRenderer::RequestResource {
            req: resincore_ipc::types::ReqId(1),
            url: resincore_ipc::codec::BoundedString::truncated("javascript:alert(1)"),
            kind: resincore_ipc::types::ResourceKind::Image,
        },
        FromRenderer::RequestNavigation {
            url: resincore_ipc::codec::BoundedString::truncated("file:///etc/passwd"),
            method: resincore_ipc::types::NavMethod::Get,
            body: None,
            disposition: resincore_ipc::types::Disposition::CurrentTab,
            user_gesture: false,
        },
        FromRenderer::SelectionText(resincore_ipc::renderer::Bytes::Shared {
            shm: resincore_ipc::types::ShmId(77),
            len: u32::MAX,
        }),
    ];
    for m in garbage {
        h.event(resincore_browser::ShellEvent::Renderer(rid, m));
    }
    // `file:` from an https page is refused; the unasked selection text stopped the renderer.
    assert_eq!(active(&h).url, "https://a.test/");
    assert_eq!(
        h.browser().bad_messages().last().map(|b| b.1),
        Some("selection text not asked for")
    );
    // Window input at extreme coordinates.
    for (x, y) in [(i32::MIN, i32::MIN), (i32::MAX, i32::MAX), (-1, 5), (5, -1)] {
        h.event(resincore_browser::ShellEvent::Input(
            InputEvent::PointerDown {
                pos: IpcPoint { x, y },
                button: MouseButton::Secondary,
                click_count: 3,
                mods: Modifiers(0xFF),
            },
        ));
        h.event(resincore_browser::ShellEvent::Input(
            InputEvent::PointerMove {
                pos: px(x / 64, y / 64),
                buttons: 0xFF,
                mods: Modifiers(0),
            },
        ));
    }
    let _ = h.frame();
}

#[test]
fn file_pages_load_only_files_in_their_folder() {
    let n = net();
    n.add_html(
        "file:///site/page.html",
        "<link rel=stylesheet href=style.css><link rel=stylesheet href=../secret.css>\
         <body style=margin:0>",
    );
    n.add(
        "file:///site/style.css",
        FakeResponse::css("body{background:#0000ff}"),
    );
    n.add(
        "file:///secret.css",
        FakeResponse::css("body{background:#ff0000}"),
    );
    n.add_html(
        "https://evil.test/",
        "<link rel=stylesheet href=file:///site/style.css><body style=margin:0>",
    );
    let mut h = BrowserHarness::new(Size::new(W, H), Box::new(n.clone()));
    // The first load of a file page gets its own style sheet (checked against the document
    // being loaded, not the tab's previous page).
    go(&mut h, "file:///site/page.html");
    assert_eq!(
        n.fetched(),
        ["file:///site/page.html", "file:///site/style.css"],
        "../secret.css is outside the page's folder"
    );
    assert_eq!(pixel(&h.frame(), 400, CHROME_H + 200), 0xFF00_00FF);
    // An https page loaded after it may not read files.
    go(&mut h, "https://evil.test/");
    assert_eq!(
        n.fetched().last().map(String::as_str),
        Some("https://evil.test/")
    );
    assert_eq!(active(&h).url, "https://evil.test/");
}

#[test]
fn two_copies_before_an_answer_are_not_a_bad_message() {
    let (mut h, _) = harness();
    go(&mut h, "a.test");
    let rid = active(&h).renderer.expect("renderer");
    // Drive the browser directly: two Copy commands go out before either answer comes back
    // (a pipe or the loopback can deliver them this way; the in-process link cannot).
    let b = h.browser_mut();
    let fx1 = b.handle(resincore_browser::ShellEvent::Command(Command::Copy));
    let fx2 = b.handle(resincore_browser::ShellEvent::Command(Command::Copy));
    for fx in [&fx1, &fx2] {
        assert!(
            fx.iter()
                .any(|e| matches!(e, ShellEffect::ToRenderer(_, ToRenderer::Edit(_))))
        );
    }
    let text = |s: &str| {
        FromRenderer::SelectionText(resincore_ipc::renderer::Bytes::Inline(
            BoundedVec::new(s.as_bytes().to_vec()).unwrap_or_default(),
        ))
    };
    let a = b.handle(resincore_browser::ShellEvent::Renderer(rid, text("one")));
    let c = b.handle(resincore_browser::ShellEvent::Renderer(rid, text("two")));
    assert!(a.contains(&ShellEffect::ClipboardWrite("one".into())));
    assert!(c.contains(&ShellEffect::ClipboardWrite("two".into())));
    assert!(b.bad_messages().is_empty());
    // A third, unasked answer is.
    b.handle(resincore_browser::ShellEvent::Renderer(rid, text("three")));
    assert_eq!(b.bad_messages().len(), 1);
}

#[test]
fn css_animations_run_on_clock_ticks_and_stop() {
    let (mut h, n) = harness();
    n.add_html(
        "https://anim.test/",
        "<style>@keyframes c{from{background:#ff0000}to{background:#0000ff}}\
         body{margin:0;animation:c 1s linear}</style>",
    );
    go(&mut h, "https://anim.test/");
    h.pump();
    assert!(h.browser().wants_frames(), "the page animates");
    let y = CHROME_H + 50;
    let count = |h: &BrowserHarness| {
        h.sent()
            .iter()
            .filter(|(_, m)| matches!(m, ToRenderer::BeginFrame { .. }))
            .count()
    };
    h.clear_log();
    h.tick(16);
    let first = h.frame();
    assert_eq!(count(&h), 1, "one frame time per tick");
    h.tick(500);
    let mid = h.frame();
    assert_ne!(pixel(&first, 100, y), pixel(&mid, 100, y), "colour moved");
    h.tick(600);
    h.tick(16);
    assert!(!h.browser().wants_frames(), "finished: no more frames");
    let sent = count(&h);
    h.tick(16);
    assert_eq!(count(&h), sent, "no BeginFrame while nothing animates");
    // No fill mode: back to the base style.
    assert_eq!(pixel(&h.frame(), 100, y) & 0xFF_FFFF, 0xFF_FFFF);
}

#[test]
fn script_timers_wake_the_renderer() {
    let (mut h, n) = harness();
    n.add_html(
        "https://js.test/",
        "<title>before</title><script>document.title === undefined;\
         setTimeout(function () { document.getElementsByTagName ? 0 : 0;\
           document.querySelector ? 0 : 0;\
           var t = document.head.firstChild; t.textContent = 'after'; }, 100)</script>",
    );
    go(&mut h, "https://js.test/");
    h.pump();
    assert!(h.title().starts_with("before"), "{}", h.title());
    assert!(h.browser().next_wake().is_some(), "a timer waits");
    let wakes = |h: &BrowserHarness| {
        h.sent()
            .iter()
            .filter(|(_, m)| matches!(m, ToRenderer::Wake))
            .count()
    };
    h.clear_log();
    h.tick(50);
    assert_eq!(wakes(&h), 0, "not due yet");
    h.tick(60);
    assert_eq!(wakes(&h), 1);
    h.pump();
    assert!(h.title().starts_with("after"), "{}", h.title());
    assert!(h.browser().next_wake().is_none());
}

#[test]
fn external_scripts_load_through_the_network() {
    let (mut h, n) = harness();
    n.add_html(
        "https://js.test/",
        "<title id=t>static</title><script src=app.js></script><script src=bad.js></script>",
    );
    n.add(
        "https://js.test/app.js",
        FakeResponse::file(
            "text/javascript",
            b"document.getElementById('t').textContent = 'ran';",
            None,
        ),
    );
    // An image is never a script (ORB): it does not run.
    n.add(
        "https://js.test/bad.js",
        FakeResponse::file(
            "image/png",
            b"document.getElementById('t').textContent = 'image ran';",
            None,
        ),
    );
    go(&mut h, "https://js.test/");
    h.pump();
    assert!(h.title().starts_with("ran"), "{}", h.title());
}

#[test]
fn script_fetch_cookies_storage_and_history_go_through_the_browser() {
    let (mut h, n) = harness();
    n.add_html(
        "https://app.test/",
        "<title id=t>static</title><script>\
         var log = [document.cookie, localStorage.getItem('n')];\
         localStorage.setItem('n', String(Number(localStorage.getItem('n') || 0) + 1));\
         document.cookie = 'seen=1';\
         function done() { if (log.length === 6) document.title = log.join('|'); }\
         function go(url, init) {\
           return fetch(url, init).then(function (r) { return r.text().then(function (t) {\
             log.push(r.status + ':' + t + ':' + (r.headers.get('x-secret') || '-')); done(); }); },\
             function (e) { log.push(e.name); done(); });\
         }\
         go('/api');\
         go('https://api.test/open', { credentials: 'omit' });\
         go('https://api.test/json', { method: 'POST', body: '{}', headers: { 'Content-Type': 'application/json' } });\
         go('https://api.test/closed');\
         history.pushState(null, '', '/moved');\
         </script>",
    );
    n.add(
        "https://app.test/api",
        FakeResponse {
            headers: vec![("x-secret".into(), "same".into())],
            ..FakeResponse::file("text/plain", b"own", None)
        },
    );
    n.add(
        "https://api.test/open",
        FakeResponse {
            headers: vec![
                ("access-control-allow-origin".into(), "*".into()),
                ("x-secret".into(), "hidden".into()),
            ],
            ..FakeResponse::file("text/plain", b"open", None)
        },
    );
    n.add(
        "https://api.test/closed",
        FakeResponse::file("text/plain", b"closed", None),
    );
    n.set_document_cookies("https://app.test/", "sid=abc");
    go(&mut h, "https://app.test/");
    h.pump();
    // Same origin sees every header; a cross-origin response allowed with `*` hides the ones
    // it did not expose; a JSON POST needs a preflight (refused); no `Allow-Origin` blocks.
    // The refused POST fails at once, before the others answer.
    assert!(
        h.title()
            .starts_with("sid=abc||TypeError|200:own:same|200:open:-|TypeError"),
        "{} {:?}",
        h.title(),
        n.requests()
    );
    let reqs = n.requests();
    assert!(!reqs.iter().any(|(_, u, _)| u == "https://api.test/json"));
    let open = reqs.iter().find(|(_, u, _)| u == "https://api.test/open");
    assert!(
        open.is_some_and(|(_, _, hs)| hs
            .iter()
            .any(|(k, v)| k == "origin" && v == "https://app.test")),
        "{reqs:?}"
    );
    assert_eq!(
        n.cookies_set(),
        [("https://app.test/".to_owned(), "seen=1".to_owned())]
    );
    // `pushState` moved the tab without a load.
    assert_eq!(active(&h).url, "https://app.test/moved");
    // localStorage outlives the document: a reload sees the count.
    n.add_html(
        "https://app.test/moved",
        "<script>document.title = 'n=' + localStorage.getItem('n') + ' len=' + history.length;</script>",
    );
    h.command(Command::Reload);
    h.pump();
    assert!(h.title().starts_with("n=1 len=2"), "{}", h.title());
}

#[test]
fn color_scheme_reaches_renderers_and_system_fonts_stay_local() {
    use resincore_browser::{ShellEvent, Theme, WindowState};
    let (mut h, n) = harness();
    go(&mut h, "a.test");
    let rid = active(&h).renderer.expect("renderer");
    let is_scheme = |m: &ToRenderer| matches!(m, ToRenderer::ColorScheme { .. });
    // Renderers start light: nothing is sent while the system is light.
    assert!(!h.sent().iter().any(|(_, m)| is_scheme(m)));
    h.clear_log();
    let dark = WindowState {
        theme: Theme::Dark,
        ..WindowState::default()
    };
    h.event(ShellEvent::WindowState(dark));
    assert!(
        h.sent()
            .iter()
            .any(|(id, m)| *id == rid && *m == ToRenderer::ColorScheme { dark: true })
    );
    // The same state again sends nothing.
    h.clear_log();
    h.event(ShellEvent::WindowState(dark));
    assert!(!h.sent().iter().any(|(_, m)| is_scheme(m)));
    // A renderer started while the system is dark is told at once.
    go(&mut h, "b.test");
    let rid2 = active(&h).renderer.expect("renderer");
    assert_ne!(rid, rid2);
    assert!(
        h.sent()
            .iter()
            .any(|(id, m)| *id == rid2 && *m == ToRenderer::ColorScheme { dark: true })
    );
    // Back to light.
    h.clear_log();
    h.event(ShellEvent::WindowState(WindowState::default()));
    assert!(
        h.sent()
            .iter()
            .any(|(id, m)| *id == rid2 && *m == ToRenderer::ColorScheme { dark: false })
    );
    // A platform fallback font request is answered by the browser, never fetched; the test
    // environment serves no system fonts, so it fails.
    h.clear_log();
    let before = n.fetched().len();
    let req = resincore_ipc::types::ReqId(0x2000_0009);
    h.event(ShellEvent::Renderer(
        rid2,
        FromRenderer::RequestResource {
            req,
            url: resincore_ipc::codec::BoundedString::truncated("resincore-font:ja?65e5,672c"),
            kind: resincore_ipc::types::ResourceKind::SystemFont,
        },
    ));
    assert!(h.sent().iter().any(|(id, m)| *id == rid2
        && *m
            == ToRenderer::ResourceFailed {
                req,
                error: resincore_ipc::renderer::ResourceError::Blocked,
            }));
    assert_eq!(n.fetched().len(), before);
    assert!(h.browser().bad_messages().is_empty());
}

/// An embedder on a test environment (`render --scripts`) can still answer `SystemFont`
/// requests from the OS fonts; skipped when no Japanese font is installed.
#[test]
fn system_fonts_can_be_turned_on_for_a_test_environment() {
    use resincore_browser::ShellEvent;
    use resincore_text::font::fallback::{FallbackClass, load_fallback};
    let (mut h, n) = harness();
    assert!(!h.browser().system_fonts());
    h.browser_mut().set_system_fonts(true);
    assert!(h.browser().system_fonts());
    if load_fallback(FallbackClass::Japanese, &['日', '本']).is_none() {
        eprintln!("skipped: no Japanese system font installed");
        return;
    }
    go(&mut h, "a.test");
    let rid = active(&h).renderer.expect("renderer");
    h.clear_log();
    let before = n.fetched().len();
    let req = resincore_ipc::types::ReqId(0x2000_0001);
    h.event(ShellEvent::Renderer(
        rid,
        FromRenderer::RequestResource {
            req,
            url: resincore_ipc::codec::BoundedString::truncated("resincore-font:ja?65e5,672c"),
            kind: resincore_ipc::types::ResourceKind::SystemFont,
        },
    ));
    assert!(
        h.sent().iter().any(|(id, m)| *id == rid
            && matches!(m, ToRenderer::ResourceData { req: r, .. } if *r == req)),
        "no font answer"
    );
    assert_eq!(n.fetched().len(), before);
    assert!(h.browser().bad_messages().is_empty());
}
