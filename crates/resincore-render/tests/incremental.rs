//! Incremental layout through the page (phase-3 design §6.2, §20.3 L4): every relayout path
//! of [`Page`] (hover and focus restyle, a form control's value, an image's arrival, a width
//! change, a resize that restyles) gives the same fragments as a page with incremental layout
//! off, which builds and lays out everything again each time.
//!
//! Headless: events go straight to `Page::handle_input`; nothing touches a window, the
//! clipboard or the network.

use resincore_common::atoms;
use resincore_dom::NodeId;
use resincore_ipc::types::ReqId;
use resincore_ipc::{BoundedString, InputEvent, IpcPoint, Modifiers, MouseButton};
use resincore_layout::{FragmentKind, PX, Rect};
use resincore_render::{Page, PageOutput, Viewport};

/// The same page twice: incremental layout on and off.
struct Pair {
    on: Page,
    off: Page,
    reused: u64,
}

impl Pair {
    fn new(html: &str, w: u32, h: u32) -> Pair {
        let on = Page::load(html, Viewport::new(w, h));
        let mut off = Page::load(html, Viewport::new(w, h));
        off.set_incremental_layout(false);
        let pair = Pair { on, off, reused: 0 };
        pair.check("load");
        pair
    }

    fn check(&self, what: &str) {
        let (a, b) = (self.on.fragments(), self.off.fragments());
        if a == b {
            return;
        }
        let i = (0..a.fragments.len().min(b.fragments.len()))
            .find(|&i| a.fragments[i] != b.fragments[i]);
        panic!(
            "after {what}: incremental fragments differ from a full layout ({} vs {} fragments, \
             first difference at {i:?})\n  incremental: {:?}\n  full:        {:?}",
            a.fragments.len(),
            b.fragments.len(),
            i.and_then(|i| a.fragments.get(i)),
            i.and_then(|i| b.fragments.get(i)),
        );
    }

    /// Run `f` on both pages, bring replaced sizes up to date as painting would, compare.
    fn both(&mut self, what: &str, f: impl Fn(&mut Page)) {
        f(&mut self.on);
        f(&mut self.off);
        self.on.sync_replaced();
        self.off.sync_replaced();
        self.reused += self.on.incremental_stats().subtrees_reused;
        self.check(what);
    }
}

fn by_id(page: &Page, id: &str) -> NodeId {
    let doc = page.document();
    doc.get(doc.root())
        .expect("root")
        .descendants()
        .find(|n| n.attr(atoms::ID) == Some(id))
        .map(|n| n.id())
        .unwrap_or_else(|| panic!("no #{id}"))
}

fn box_of(page: &Page, id: &str) -> Rect {
    let node = by_id(page, id);
    page.fragments()
        .fragments
        .iter()
        .find_map(|f| match &f.kind {
            FragmentKind::Box { border_box, .. } if f.node == Some(node) => Some(*border_box),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no box for #{id}"))
}

fn centre(r: Rect) -> (i32, i32) {
    (r.x + r.width / 2, r.y + r.height / 2)
}

fn moved((x, y): (i32, i32)) -> InputEvent {
    InputEvent::PointerMove {
        pos: IpcPoint { x, y },
        buttons: 0,
        mods: Modifiers(0),
    }
}

fn click(page: &mut Page, (x, y): (i32, i32)) {
    let pos = IpcPoint { x, y };
    page.handle_input(
        &InputEvent::PointerDown {
            pos,
            button: MouseButton::Primary,
            click_count: 1,
            mods: Modifiers(0),
        },
        0,
    );
    page.handle_input(
        &InputEvent::PointerUp {
            pos,
            button: MouseButton::Primary,
            mods: Modifiers(0),
        },
        0,
    );
}

fn typed(s: &str) -> InputEvent {
    InputEvent::Text(BoundedString::new(s).expect("short text"))
}

#[test]
fn hover_and_focus_restyle_equal_a_full_layout() {
    let html = r#"<style>
        a:hover { font-size: 30px; display: block; padding: 4px }
        div:hover > p { margin-left: 40px }
        textarea:focus { width: 300px }
        </style><body style="margin:0;font-size:16px">
        <div id=float style="float:left;width:120px;height:80px">float</div>
        <p>Some text <a id=link href="/x">hover me</a> more text that wraps around the float
        and keeps going for a while so that there are lines beside it and below it.</p>
        <div id=d><p>Hovering this block moves its paragraph.</p></div>
        <ul><li>one<li>two<li>three</ul>
        <p>after the list</p>
        <textarea id=t cols=10 rows=2>abc</textarea>
        <p id=last>last paragraph</p></body>"#;
    let mut p = Pair::new(html, 600, 400);
    let before = box_of(&p.on, "link");
    p.both("hover over the link", |pg| {
        pg.handle_input(&moved(centre(before)), 0);
    });
    assert_ne!(box_of(&p.on, "link"), before, ":hover changes the layout");
    let last = box_of(&p.on, "last");
    let d = centre(box_of(&p.on, "d"));
    p.both("hover over the block", |pg| {
        pg.handle_input(&moved(d), 0);
    });
    p.both("hover off", |pg| {
        pg.handle_input(&moved((590 * PX, 390 * PX)), 0);
    });
    let t = centre(box_of(&p.on, "t"));
    p.both("focus the textarea", |pg| click(pg, t));
    p.both("type into the textarea", |pg| {
        pg.handle_input(&typed("hello world and more words"), 0);
    });
    p.both("type again", |pg| {
        pg.handle_input(&typed(" ทดสอบ"), 0);
    });
    assert_ne!(box_of(&p.on, "last"), last, "the page was laid out again");
    p.both("width change", |pg| pg.relayout(420));
    p.both("resize", |pg| pg.resize(Viewport::new(700, 300)));
    assert!(p.reused > 0, "no subtree was reused");
}

/// A 2×2 GIF.
fn gif_2x2() -> Vec<u8> {
    let mut g = b"GIF89a\x02\x00\x02\x00\x81\x00\x00".to_vec();
    g.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
    g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 2, 0, 2, 0, 0, 2]);
    let codes = [4u32, 0, 1, 2, 3, 5];
    let (mut acc, mut n, mut bytes) = (0u32, 0, Vec::new());
    for c in codes {
        acc |= c << n;
        n += 3;
        while n >= 8 {
            bytes.push(acc as u8);
            acc >>= 8;
            n -= 8;
        }
    }
    if n > 0 {
        bytes.push(acc as u8);
    }
    g.push(bytes.len() as u8);
    g.extend_from_slice(&bytes);
    g.extend_from_slice(&[0, 0x3B]);
    g
}

fn requests(out: &[PageOutput]) -> Vec<ReqId> {
    out.iter()
        .filter_map(|o| match o {
            PageOutput::RequestResource { req, .. } => Some(*req),
            _ => None,
        })
        .collect()
}

#[test]
fn image_arrival_equals_a_full_layout() {
    let html = r#"<body style="margin:0">
        <p>one</p>
        <p>before <img src="http://x.test/a.gif"> after</p>
        <div><img src="http://x.test/b.gif" style="float:right;width:50%"><p>beside</p></div>
        <img src="http://x.test/c.gif" width=40 height=30>
        <p>after the images</p></body>"#;
    let mut p = Pair::new(html, 500, 300);
    let (ra, rb) = (
        requests(&p.on.pending_resources()),
        requests(&p.off.pending_resources()),
    );
    assert_eq!(ra.len(), 3);
    assert_eq!(rb.len(), 3);
    for k in 0..3 {
        let gif = gif_2x2();
        p.on.resource_arrived(ra[k], Ok(&gif));
        p.off.resource_arrived(rb[k], Ok(&gif));
        p.both(&format!("image {k} arrived"), |_| {});
    }
    p.both("width change", |pg| pg.relayout(333));
    assert!(p.reused > 0, "no subtree was reused");
}

#[test]
fn viewport_dependent_resize_equals_a_full_layout() {
    let html = r#"<style>
        @media (max-width: 500px) { .side { display: none } p { font-size: 20px } }
        .box { width: 50vw }
        </style><body>
        <div class=side style="float:left;width:100px">side</div>
        <p>A paragraph of text that wraps differently at different widths of the page.</p>
        <div class=box>half the viewport</div><p>tail</p></body>"#;
    let mut p = Pair::new(html, 800, 300);
    for (w, h) in [(450, 300), (450, 500), (900, 500), (300, 200)] {
        p.both(&format!("resize to {w}x{h}"), |pg| {
            pg.resize(Viewport::new(w, h))
        });
    }
}

/// Scroll offsets are a layout input that marks no box dirty: they must still show in
/// reused geometry.
#[test]
fn element_scroll_then_edits_equal_a_full_layout() {
    let html = r#"<style>
        #s { overflow: auto; height: 120px; width: 300px }
        #s:hover .item { padding-left: 10px }
        .stick { position: sticky; top: 0; background: #eee }
        </style><body style="margin:0">
        <div id=s><div class=stick>header</div>
        <p class=item>one</p><p class=item>two</p><p class=item>three</p>
        <p class=item>four</p><p class=item>five</p><p class=item>six</p>
        <p class=item>seven</p><p class=item>eight</p></div>
        <p id=after>after the scroller</p></body>"#;
    let mut p = Pair::new(html, 500, 400);
    let s = by_id(&p.on, "s");
    p.both("scroll the container", |pg| pg.set_element_scroll(s, 0, 50));
    assert_eq!(p.on.element_scroll(s).map(|v| v.0), Some((0, 50)));
    let inside = centre(box_of(&p.on, "s"));
    p.both("hover restyle while scrolled", |pg| {
        pg.handle_input(&moved(inside), 0);
    });
    p.both("scroll again", |pg| pg.set_element_scroll(s, 0, 10));
    p.both("width change while scrolled", |pg| pg.relayout(450));
    assert_eq!(p.on.element_scroll(s).map(|v| v.0), Some((0, 10)));
    assert!(p.reused > 0, "no subtree was reused");
}
