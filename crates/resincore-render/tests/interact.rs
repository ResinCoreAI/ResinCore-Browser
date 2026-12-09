//! Acceptance tests of page interaction (phase-3 §20.3, WP-IX), all headless: events go
//! straight to `Page::handle_input`, nothing touches a window, the clipboard or the network.

use resincore_common::atoms;
use resincore_dom::{NodeId, NodeKind};
use resincore_encoding::WINDOWS_874;
use resincore_ipc::renderer::FindOptions;
use resincore_ipc::types::{CursorKind, Disposition, EditCommand, NavMethod};
use resincore_ipc::{BoundedString, InputEvent, IpcPoint, Key, Modifiers, MouseButton, NamedKey};
use resincore_layout::{FragmentKind, PX, Rect};
use resincore_paint::Item;
use resincore_render::{Page, PageOutput, Viewport};

const URL: &str = "https://example.test/dir/page.html";

fn load(html: &str) -> Page {
    let mut p = Page::load(html, Viewport::new(800, 600));
    p.set_url(URL);
    p
}

/// The element with `id`.
fn by_id(page: &Page, id: &str) -> NodeId {
    let doc = page.document();
    doc.get(doc.root())
        .expect("root")
        .descendants()
        .find(|n| n.attr(atoms::ID) == Some(id))
        .map(|n| n.id())
        .unwrap_or_else(|| panic!("no #{id}"))
}

/// The first text node containing `needle`.
fn text_node(page: &Page, needle: &str) -> NodeId {
    let doc = page.document();
    doc.get(doc.root())
        .expect("root")
        .descendants()
        .find(|n| n.kind() == NodeKind::Text && n.text().is_some_and(|t| t.contains(needle)))
        .map(|n| n.id())
        .unwrap_or_else(|| panic!("no text {needle:?}"))
}

/// Viewport point (1/64 px) a quarter into the cluster holding byte `offset` of text node
/// `node`, on its line.
fn point_in_text(page: &Page, node: NodeId, offset: u32) -> (i32, i32) {
    // The fragment of `node` that starts last at or before `offset`.
    let frag = page
        .fragments()
        .fragments
        .iter()
        .filter(|f| f.node == Some(node))
        .filter_map(|f| match &f.kind {
            FragmentKind::Text { run, origin, .. } => Some((run, *origin)),
            _ => None,
        })
        .filter(|(run, _)| run.clusters.first().is_some_and(|&c| c <= offset))
        .max_by_key(|(run, _)| run.clusters.first().copied());
    let Some((run, origin)) = frag else {
        panic!("offset {offset} of {node:?} not laid out");
    };
    let mut x = origin.x;
    for (i, &c) in run.clusters.iter().enumerate() {
        let adv = run.advances.get(i).copied().unwrap_or(0);
        let next = run.clusters[i..]
            .iter()
            .copied()
            .find(|&n| n != c)
            .unwrap_or(u32::MAX);
        if c <= offset && offset < next {
            return (x + adv / 4, origin.y - 4 * PX);
        }
        x += adv;
    }
    (x, origin.y - 4 * PX)
}

/// Border box of element `node`.
fn box_of(page: &Page, node: NodeId) -> Rect {
    page.fragments()
        .fragments
        .iter()
        .find_map(|f| match &f.kind {
            FragmentKind::Box { border_box, .. } if f.node == Some(node) => Some(*border_box),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no box for {node:?}"))
}

fn centre(r: Rect) -> (i32, i32) {
    (r.x + r.width / 2, r.y + r.height / 2)
}

fn down(x: i32, y: i32, button: MouseButton, clicks: u8, mods: u8) -> InputEvent {
    InputEvent::PointerDown {
        pos: IpcPoint { x, y },
        button,
        click_count: clicks,
        mods: Modifiers(mods),
    }
}

fn up(x: i32, y: i32, button: MouseButton, mods: u8) -> InputEvent {
    InputEvent::PointerUp {
        pos: IpcPoint { x, y },
        button,
        mods: Modifiers(mods),
    }
}

fn moved(x: i32, y: i32, buttons: u8) -> InputEvent {
    InputEvent::PointerMove {
        pos: IpcPoint { x, y },
        buttons,
        mods: Modifiers(0),
    }
}

fn key(k: NamedKey, mods: u8) -> InputEvent {
    InputEvent::KeyDown {
        key: Key::Named(k),
        repeat: false,
        mods: Modifiers(mods),
    }
}

fn text(s: &str) -> InputEvent {
    InputEvent::Text(BoundedString::new(s).expect("short text"))
}

/// Click at (x, y) with `clicks` and return everything the page answered.
fn click(page: &mut Page, (x, y): (i32, i32), clicks: u8, mods: u8) -> Vec<PageOutput> {
    let mut out = page.handle_input(&down(x, y, MouseButton::Primary, clicks, mods), 0);
    out.extend(page.handle_input(&up(x, y, MouseButton::Primary, mods), 0));
    out
}

/// A navigation: URL, method, body, disposition, user gesture.
type Nav = (String, NavMethod, Option<Vec<u8>>, Disposition, bool);

fn navigations(out: &[PageOutput]) -> Vec<Nav> {
    out.iter()
        .filter_map(|o| match o {
            PageOutput::Navigate {
                url,
                method,
                body,
                disposition,
                user_gesture,
            } => Some((
                url.clone(),
                *method,
                body.clone(),
                *disposition,
                *user_gesture,
            )),
            _ => None,
        })
        .collect()
}

// --- 1. Link click -> navigation -------------------------------------------------------

const LINKS: &str = r#"<body style="margin:0;font-size:20px">
<p><a id=a href="../next?x=1#top">Go there now</a></p>
<p><a id=b href="https://other.test/" target=_blank>Blank target</a></p>
<p>Plain words here</p></body>"#;

#[test]
fn link_click_navigates_with_user_gesture() {
    let mut page = load(LINKS);
    let t = text_node(&page, "Go there");
    let at = point_in_text(&page, t, 3);
    let navs = navigations(&click(&mut page, at, 1, 0));
    assert_eq!(
        navs,
        vec![(
            "https://example.test/next?x=1#top".to_owned(),
            NavMethod::Get,
            None,
            Disposition::CurrentTab,
            true
        )]
    );
    // Middle click and Ctrl+click open a new tab; so does target=_blank.
    let mut out = page.handle_input(&down(at.0, at.1, MouseButton::Middle, 1, 0), 0);
    out.extend(page.handle_input(&up(at.0, at.1, MouseButton::Middle, 0), 0));
    assert_eq!(navigations(&out)[0].3, Disposition::NewTab);
    assert_eq!(
        navigations(&click(&mut page, at, 1, Modifiers::CTRL))[0].3,
        Disposition::NewTab
    );
    let b = point_in_text(&page, text_node(&page, "Blank"), 2);
    let navs = navigations(&click(&mut page, b, 1, 0));
    assert_eq!(navs[0].0, "https://other.test/");
    assert_eq!(navs[0].3, Disposition::NewTab);
    // Clicking plain text navigates nowhere.
    let p = point_in_text(&page, text_node(&page, "Plain"), 2);
    assert!(navigations(&click(&mut page, p, 1, 0)).is_empty());
}

#[test]
fn dragging_off_a_link_does_not_navigate() {
    let mut page = load(LINKS);
    let (x, y) = point_in_text(&page, text_node(&page, "Go there"), 1);
    let mut out = page.handle_input(&down(x, y, MouseButton::Primary, 1, 0), 0);
    out.extend(page.handle_input(&moved(x + 40 * PX, y + 60 * PX, 1), 0));
    out.extend(page.handle_input(&up(x + 40 * PX, y + 60 * PX, MouseButton::Primary, 0), 0));
    assert!(navigations(&out).is_empty());
    // A drag that comes back onto the same link is still a drag.
    let mut out = page.handle_input(&down(x, y, MouseButton::Primary, 1, 0), 0);
    out.extend(page.handle_input(&moved(x + 30 * PX, y, 1), 0));
    out.extend(page.handle_input(&moved(x, y, 1), 0));
    out.extend(page.handle_input(&up(x, y, MouseButton::Primary, 0), 0));
    assert!(navigations(&out).is_empty());
}

#[test]
fn hover_cursor_and_hit_test() {
    let mut page = load(LINKS);
    let (x, y) = point_in_text(&page, text_node(&page, "Go there"), 1);
    let out = page.handle_input(&moved(x, y, 0), 0);
    assert!(
        out.contains(&PageOutput::Cursor(CursorKind::Pointer)),
        "{out:?}"
    );
    let (px, py) = point_in_text(&page, text_node(&page, "Plain"), 1);
    let out = page.handle_input(&moved(px, py, 0), 0);
    assert!(
        out.contains(&PageOutput::Cursor(CursorKind::Text)),
        "{out:?}"
    );
    // Same cursor again: no output.
    assert!(page.handle_input(&moved(px + PX, py, 0), 0).is_empty());
    let hit = page.hit_test(x / PX, y / PX, 0);
    assert_eq!(
        hit.link.as_deref(),
        Some("https://example.test/next?x=1#top")
    );
    assert_eq!(hit.cursor, CursorKind::Pointer);
    assert!(hit.text_offset.is_some());
    // Below the content: nothing.
    assert_eq!(page.hit_test(10, 590, 0).link, None);
}

#[test]
fn hover_restyles_through_hover_pseudo_class() {
    let html = r#"<style>a:hover{background:#ff0000}</style><body style="margin:0;font-size:20px">
        <p><a href="/x">Hover me</a></p></body>"#;
    let mut page = load(html);
    let (x, y) = point_in_text(&page, text_node(&page, "Hover"), 1);
    let red = |p: &Page| {
        p.display_list(0, 0)
            .items
            .iter()
            .any(|i| matches!(i, Item::FillRect { color, .. } if color.r == 255 && color.g == 0 && color.b == 0))
    };
    assert!(!red(&page));
    page.handle_input(&moved(x, y, 0), 0);
    assert!(red(&page), "hovered link gets its :hover background");
    page.handle_input(&moved(x, 500 * PX, 0), 0);
    assert!(!red(&page));
}

// --- 2. Thai drag selection never splits a cluster ----------------------------------------

/// Whether `b` is an allowed selection boundary of `s`: a grapheme boundary that is also a
/// Thai cluster boundary when it falls between two Thai characters.
fn allowed_boundary(s: &str, b: usize) -> bool {
    let mut g = Vec::new();
    resincore_text::grapheme_boundaries(s, &mut g);
    if b != 0 && !g.contains(&(b as u32)) {
        return false;
    }
    let thai = |c: Option<char>| {
        c.is_some_and(|c| matches!(c, '\u{0E01}'..='\u{0E3A}' | '\u{0E40}'..='\u{0E4E}'))
    };
    let before = s.get(..b).and_then(|p| p.chars().next_back());
    let after = s.get(b..).and_then(|p| p.chars().next());
    if thai(before) && thai(after) {
        let mut t = Vec::new();
        resincore_text::thai_clusters(s, &mut t);
        return t.contains(&(b as u32));
    }
    true
}

#[test]
fn thai_drag_selection_never_splits_a_cluster() {
    const THAI: &str = "น้ำใจที่ดีกว่าภาษาไทยกิ๋วเกี่ยวข้อง";
    let html = format!(r#"<body style="margin:0;font-size:24px"><p id=p>{THAI}</p></body>"#);
    let mut page = load(&html);
    let node = text_node(&page, "น้ำ");
    let (x0, y) = point_in_text(&page, node, 0);
    let start = x0 - PX; // just left of the first glyph
    page.handle_input(&down(start, y, MouseButton::Primary, 1, 0), 0);
    let mut lengths = std::collections::BTreeSet::new();
    // Sweep right one pixel at a time across the whole line.
    for step in 0..900 {
        let x = start + step * PX;
        page.handle_input(&moved(x, y, 1), 0);
        let sel = page.selection_text();
        assert!(THAI.starts_with(&sel), "selection {sel:?} is not a prefix");
        assert!(
            allowed_boundary(THAI, sel.len()),
            "selection end {} at x={} splits a cluster: {sel:?}",
            sel.len(),
            x / PX
        );
        lengths.insert(sel.len());
    }
    page.handle_input(&up(start + 899 * PX, y, MouseButton::Primary, 0), 0);
    assert!(
        lengths.len() > 10,
        "the sweep selected progressively: {lengths:?}"
    );
    assert!(lengths.contains(&THAI.len()), "the sweep reached the end");
    // The selection is drawn under the text.
    assert!(
        page.display_list(0, 0)
            .items
            .iter()
            .any(|i| matches!(i, Item::SelectionHighlight { .. }))
    );
}

// --- 3. Double click on Thai selects a word; triple click a block --------------------------

#[test]
fn double_click_selects_a_thai_dictionary_word() {
    let html = r#"<body style="margin:0;font-size:24px"><p>ภาษาไทย hello world</p><p>Second block</p></body>"#;
    let mut page = load(html);
    let node = text_node(&page, "ภาษา");
    let s = "ภาษาไทย hello world";
    let thai_at = s.find("ไทย").expect("ไทย") as u32;
    let at = point_in_text(&page, node, thai_at + 3);
    click(&mut page, at, 2, 0);
    assert_eq!(page.selection_text(), "ไทย");
    let at = point_in_text(&page, node, 3);
    click(&mut page, at, 2, 0);
    assert_eq!(page.selection_text(), "ภาษา");
    let world = s.find("world").expect("world") as u32;
    let at = point_in_text(&page, node, world + 1);
    click(&mut page, at, 2, 0);
    assert_eq!(page.selection_text(), "world");
    // Triple click: the whole paragraph, not the next one.
    let at = point_in_text(&page, node, world + 1);
    click(&mut page, at, 3, 0);
    assert_eq!(page.selection_text(), s);
}

// --- 4. Copy gives block-structured text ---------------------------------------------------

#[test]
fn copy_gives_block_structured_text() {
    let html = r#"<body><h1>Title</h1><p>One   <b>two</b>
        three</p><ul><li>apple</li><li>pear</li></ul>
        <table><tr><td>x1</td><td>y1</td></tr><tr><td>x2</td><td>y2</td></tr></table>
        <p hidden>secret</p><div style="display:none">gone</div><p>end<br>line</p>
        <script>var no = 1;</script></body>"#;
    let mut page = load(html);
    let out = page.edit(&EditCommand::SelectAll);
    assert!(out.iter().any(|o| matches!(o, PageOutput::Redraw(_))));
    assert!(page.edit(&EditCommand::Copy).is_empty());
    let copied = page.selection_text();
    assert_eq!(
        copied,
        "Title\nOne two three\napple\npear\nx1\ty1\nx2\ty2\nend\nline"
    );
}

// --- 5. Find returns every match ------------------------------------------------------------

#[test]
fn find_returns_every_match() {
    let html = r#"<body><p>Cat cat CAT</p><p>concatenate</p><p>ภาษาไทย ไทย คนไทย</p></body>"#;
    let mut page = load(html);
    let result = |out: &[PageOutput]| {
        out.iter().find_map(|o| match o {
            PageOutput::FindResult { matches, current } => Some((*matches, *current)),
            _ => None,
        })
    };
    let any_case = FindOptions::default();
    assert_eq!(result(&page.find("cat", any_case)), Some((4, 1)));
    // Searching again moves to the next match, and backwards to the previous one.
    assert_eq!(result(&page.find("cat", any_case)), Some((4, 2)));
    let back = FindOptions {
        backwards: true,
        ..any_case
    };
    assert_eq!(result(&page.find("cat", back)), Some((4, 1)));
    let exact = FindOptions {
        match_case: true,
        ..any_case
    };
    assert_eq!(result(&page.find("cat", exact)), Some((2, 1)));
    assert_eq!(result(&page.find("ไทย", any_case)), Some((3, 1)));
    // Matches are highlighted, the current one differently.
    let colors: Vec<_> = page
        .display_list(0, 0)
        .items
        .iter()
        .filter_map(|i| match i {
            Item::SelectionHighlight { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(colors.len(), 3, "{colors:?}");
    assert_eq!(colors.iter().filter(|c| **c == colors[0]).count(), 1);
    assert_eq!(result(&page.find("zebra", any_case)), Some((0, 0)));
    assert_eq!(result(&page.find("", any_case)), Some((0, 0)));
}

// --- 6. Form fill and submit: UTF-8 and windows-874 ------------------------------------------

const FORM: &str = r#"<body style="margin:0">
<form id=f action="/search?old=1#frag" method=get>
<input id=q name=q style="width:200px;height:24px">
<input id=c type=checkbox name=c value=on style="width:16px;height:16px">
<input type=hidden name=h value="x y">
<input id=pw type=password name=pw style="width:200px;height:24px">
<textarea id=t name=t style="width:200px;height:60px"></textarea>
<input id=go type=submit name=go value=Go style="width:60px;height:24px">
</form></body>"#;

/// Fill the form by keyboard: Tab to the text field, type, Tab to the checkbox, Space, Tab
/// to the password, type, Tab to the textarea, type two lines.
fn fill(page: &mut Page) {
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    page.handle_input(&text("ก é&"), 0);
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    page.handle_input(&key(NamedKey::Space, 0), 0);
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    page.handle_input(&text("hunter2"), 0);
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    page.handle_input(&text("a"), 0);
    page.handle_input(&key(NamedKey::Enter, 0), 0);
    page.handle_input(&text("b"), 0);
}

#[test]
fn form_submission_utf8_get() {
    let mut page = load(FORM);
    fill(&mut page);
    let q = by_id(&page, "q");
    assert_eq!(page.control_value(q).as_deref(), Some("ก é&"));
    assert_eq!(page.control_checked(by_id(&page, "c")), Some(true));
    // Enter in the text field submits through the submit button.
    let at = centre(box_of(&page, q));
    click(&mut page, at, 1, 0);
    let navs = navigations(&page.handle_input(&key(NamedKey::Enter, 0), 0));
    assert_eq!(
        navs,
        vec![(
            "https://example.test/search?q=%E0%B8%81+%C3%A9%26&c=on&h=x+y&pw=hunter2&t=a%0D%0Ab&go=Go#frag"
                .to_owned(),
            NavMethod::Get,
            None,
            Disposition::CurrentTab,
            true
        )]
    );
}

#[test]
fn form_submission_windows_874_post_by_clicking_submit() {
    let html = FORM.replace("method=get", "method=post");
    let mut page = Page::load_bytes(
        html.as_bytes(),
        Some("windows-874"),
        Viewport::new(800, 600),
    );
    page.set_url(URL);
    fill(&mut page);
    let go = by_id(&page, "go");
    let at = centre(box_of(&page, go));
    let navs = navigations(&click(&mut page, at, 1, 0));
    assert_eq!(navs.len(), 1, "{navs:?}");
    let (url, method, body, disposition, gesture) = navs[0].clone();
    assert_eq!(url, "https://example.test/search?old=1#frag");
    assert_eq!(method, NavMethod::PostUrlEncoded);
    assert_eq!(disposition, Disposition::CurrentTab);
    assert!(gesture);
    // ก is 0xA1 in windows-874; é is not encodable and becomes &#233;.
    assert_eq!(
        String::from_utf8(body.expect("body")).expect("ascii"),
        "q=%A1+%26%23233%3B%26&c=on&h=x+y&pw=hunter2&t=a%0D%0Ab&go=Go"
    );
    assert_eq!(WINDOWS_874.name(), "windows-874");
}

#[test]
fn form_submission_utf8_post_body() {
    let html = FORM.replace("method=get", "method=post");
    let mut page = load(&html);
    fill(&mut page);
    let go = by_id(&page, "go");
    let at = centre(box_of(&page, go));
    let navs = navigations(&click(&mut page, at, 1, 0));
    assert_eq!(navs.len(), 1, "{navs:?}");
    assert_eq!(navs[0].0, "https://example.test/search?old=1#frag");
    assert_eq!(navs[0].1, NavMethod::PostUrlEncoded);
    assert_eq!(
        String::from_utf8(navs[0].2.clone().expect("body")).expect("ascii"),
        "q=%E0%B8%81+%C3%A9%26&c=on&h=x+y&pw=hunter2&t=a%0D%0Ab&go=Go"
    );
}

#[test]
fn form_submission_windows_874_get() {
    let mut page = Page::load_bytes(
        FORM.as_bytes(),
        Some("windows-874"),
        Viewport::new(800, 600),
    );
    page.set_url(URL);
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    page.handle_input(&text("ไทย"), 0);
    let navs = navigations(&page.handle_input(&key(NamedKey::Enter, 0), 0));
    assert_eq!(
        navs[0].0,
        "https://example.test/search?q=%E4%B7%C2&h=x+y&pw=&t=&go=Go#frag"
    );
}

#[test]
fn reset_and_labels_and_editing_keys() {
    let html = r#"<body style="margin:0"><form id=f action="/r">
        <input id=q name=q value="abc" style="width:200px;height:24px">
        <label id=l for=c>Tick</label><input id=c type=checkbox name=c style="width:16px;height:16px">
        <input id=r type=reset style="width:60px;height:24px"></form></body>"#;
    let mut page = load(html);
    let q = by_id(&page, "q");
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    assert_eq!(page.focused(), Some(q));
    // Tab selects the whole value; End, Backspace, Left, typing.
    page.handle_input(&key(NamedKey::End, 0), 0);
    page.handle_input(&key(NamedKey::Backspace, 0), 0);
    page.handle_input(&key(NamedKey::ArrowLeft, 0), 0);
    page.handle_input(&text("X"), 0);
    assert_eq!(page.control_value(q).as_deref(), Some("aXb"));
    // Shift+Home selects to the start; cut keeps it for the clipboard.
    page.handle_input(&key(NamedKey::Home, Modifiers::SHIFT), 0);
    page.edit(&EditCommand::Cut);
    assert_eq!(page.selection_text(), "aX");
    assert_eq!(page.control_value(q).as_deref(), Some("b"));
    page.edit(&EditCommand::Undo);
    assert_eq!(page.control_value(q).as_deref(), Some("aXb"));
    page.edit(&EditCommand::Redo);
    assert_eq!(page.control_value(q).as_deref(), Some("b"));
    page.edit(&EditCommand::Paste(
        BoundedString::new("zz").expect("short"),
    ));
    assert_eq!(page.control_value(q).as_deref(), Some("zzb"));
    // Clicking the label toggles its checkbox.
    let c = by_id(&page, "c");
    let label = text_node(&page, "Tick");
    let at = point_in_text(&page, label, 1);
    click(&mut page, at, 1, 0);
    assert_eq!(page.control_checked(c), Some(true));
    // Reset restores the defaults.
    let r = by_id(&page, "r");
    let at = centre(box_of(&page, r));
    click(&mut page, at, 1, 0);
    assert_eq!(page.control_value(q).as_deref(), Some("abc"));
    assert_eq!(page.control_checked(c), Some(false));
}

// --- 7. Password never in FormState --------------------------------------------------------

#[test]
fn password_never_appears_in_form_state() {
    let html = FORM.replace(
        r#"<input id=pw type=password name=pw"#,
        r#"<input id=pw type=password name=pw value="markupsecret""#,
    );
    let mut page = load(&html);
    fill(&mut page);
    let pw = by_id(&page, "pw");
    // Tab selected the markup value, so typing replaced it.
    assert_eq!(page.control_value(pw).as_deref(), Some("hunter2"));
    let state = page.form_state();
    let has = |needle: &[u8]| state.windows(needle.len()).any(|w| w == needle);
    assert!(!has(b"hunter2"));
    assert!(!has(b"markupsecret"));
    assert!(has("ก é&".as_bytes()), "the text field is in the state");
    // Selecting and copying from a password field gives nothing.
    let at = centre(box_of(&page, pw));
    click(&mut page, at, 3, 0);
    assert_eq!(page.focused(), Some(pw));
    page.edit(&EditCommand::SelectAll);
    assert_eq!(page.selection_text(), "");
    assert!(page.edit(&EditCommand::Cut).is_empty());
    assert_eq!(page.control_value(pw).as_deref(), Some("hunter2"));
    // Restoring into a fresh page brings back everything except the password.
    let mut fresh = load(&html);
    fresh.restore_form_state(&state);
    assert_eq!(
        fresh.control_value(by_id(&fresh, "q")).as_deref(),
        Some("ก é&")
    );
    assert_eq!(fresh.control_checked(by_id(&fresh, "c")), Some(true));
    assert_eq!(
        fresh.control_value(by_id(&fresh, "t")).as_deref(),
        Some("a\nb")
    );
    assert_eq!(
        fresh.control_value(by_id(&fresh, "pw")).as_deref(),
        Some("markupsecret")
    );
}

#[test]
fn untouched_markup_password_is_not_in_form_state() {
    let html = FORM.replace(
        r#"<input id=pw type=password name=pw"#,
        r#"<input id=pw type=password name=pw value="markupsecret""#,
    );
    let mut page = load(&html);
    let q = by_id(&page, "q");
    // Touch the controls (scan them) without editing the password.
    assert_eq!(page.control_value(q).as_deref(), Some(""));
    let pw = by_id(&page, "pw");
    assert_eq!(page.control_value(pw).as_deref(), Some("markupsecret"));
    let state = page.form_state();
    assert!(state.len() > 4, "the other controls are recorded");
    assert!(!state.windows(12).any(|w| w == b"markupsecret"));
}

#[test]
fn restore_form_state_ignores_garbage() {
    let mut page = load(FORM);
    let q = by_id(&page, "q");
    let pw = by_id(&page, "pw");
    // After any input: the password is untouched and the state is a fixed point.
    let check = |page: &mut Page, data: &[u8]| {
        page.restore_form_state(data);
        assert_eq!(page.control_value(pw).as_deref(), Some(""));
        let s1 = page.form_state();
        page.restore_form_state(&s1);
        assert_eq!(page.form_state(), s1);
    };
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for len in 0..200usize {
        let mut junk = Vec::with_capacity(len);
        for _ in 0..len {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            junk.push(seed as u8);
        }
        if len > 4 && len % 2 == 0 {
            junk[..4].copy_from_slice(b"PFS1");
        }
        check(&mut page, &junk);
    }
    // Truncations and single-byte corruptions of a real state.
    let mut filled = load(FORM);
    fill(&mut filled);
    let state = filled.form_state();
    for n in 0..state.len() {
        check(&mut page, &state[..n]);
        let mut bad = state.clone();
        bad[n] ^= 0xA5;
        check(&mut page, &bad);
    }
    assert!(page.control_value(q).is_some());
}

// --- IME, caret and control drawing ----------------------------------------------------------

#[test]
fn ime_composition_commit_and_caret() {
    let mut page = load(FORM);
    let q = by_id(&page, "q");
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    let out = page.ime_set_composition("にほ", Some((0, 3)));
    let caret = out.iter().find_map(|o| match o {
        PageOutput::ImeCaret(r) => Some(*r),
        _ => None,
    });
    let rect = caret.flatten().expect("caret rect while composing");
    let field = box_of(&page, q);
    assert!(
        rect.x >= field.x / PX && rect.x <= (field.x + field.width) / PX,
        "{rect:?}"
    );
    assert_eq!(page.ime_composition().as_deref(), Some("にほ"));
    assert_eq!(
        page.control_value(q).as_deref(),
        Some(""),
        "preedit is not the value"
    );
    assert!(!out.contains(&PageOutput::FormStateChanged));
    let out = page.ime_commit("日本");
    assert!(out.contains(&PageOutput::FormStateChanged));
    assert_eq!(page.control_value(q).as_deref(), Some("日本"));
    assert_eq!(page.ime_composition(), None);
    // The focused field draws its value and a caret.
    let list = page.display_list(0, 0);
    assert!(list.items.iter().any(|i| matches!(i, Item::Caret { .. })));
    assert!(
        list.items
            .iter()
            .any(|i| matches!(i, Item::PushClip { .. }))
    );
}

#[test]
fn page_keys_scroll() {
    let html = format!("<body>{}</body>", "<p>line</p>".repeat(200));
    let mut page = load(&html);
    let out = page.handle_input(&key(NamedKey::PageDown, 0), 0);
    assert!(matches!(out.as_slice(), [PageOutput::ScrollTo(y)] if *y > 0));
    let out = page.handle_input(&key(NamedKey::End, 0), 0);
    let max = page.content_height() as i32 - 600;
    assert_eq!(out, vec![PageOutput::ScrollTo(max)]);
    assert!(
        page.handle_input(&key(NamedKey::Home, 0), 0).is_empty(),
        "already at the top"
    );
}

#[test]
fn scrolled_hit_testing_and_clicks() {
    let html = format!(
        r#"<body style="margin:0;font-size:20px">{}<p><a href="/far">Far link</a></p></body>"#,
        "<p>filler</p>".repeat(60)
    );
    let mut page = load(&html);
    let (x, y) = point_in_text(&page, text_node(&page, "Far"), 1);
    let scroll = (y / PX) - 100;
    let vy = y - scroll * PX;
    let mut out = page.handle_input(&down(x, vy, MouseButton::Primary, 1, 0), scroll);
    out.extend(page.handle_input(&up(x, vy, MouseButton::Primary, 0), scroll));
    assert_eq!(navigations(&out)[0].0, "https://example.test/far");
    assert!(page.hit_test(x / PX, vy / PX, scroll).link.is_some());
}

#[test]
fn hostile_input_never_panics() {
    let mut page = load(FORM);
    let extremes = [i32::MIN, -1, 0, 1, i32::MAX];
    for &x in &extremes {
        for &y in &extremes {
            for ev in [
                moved(x, y, 0xFF),
                down(x, y, MouseButton::Primary, 255, 0xFF),
                moved(x, y, 1),
                up(x, y, MouseButton::Primary, 0xFF),
                down(x, y, MouseButton::Back, 0, 0),
            ] {
                page.handle_input(&ev, i32::MAX);
                page.handle_input(&ev, i32::MIN);
            }
            let _ = page.hit_test(x, y, i32::MAX);
        }
    }
    for k in [
        NamedKey::Tab,
        NamedKey::Enter,
        NamedKey::Backspace,
        NamedKey::Delete,
        NamedKey::ArrowLeft,
        NamedKey::ArrowDown,
        NamedKey::Space,
        NamedKey::End,
    ] {
        for _ in 0..20 {
            page.handle_input(&key(k, 0xFF), 0);
        }
    }
    let _ = page.ime_set_composition("\u{0E31}\u{0E48}", Some((u32::MAX, 0)));
    let _ = page.ime_commit("\r\n\u{0}");
    let _ = page.display_list(0, 0);
}

#[test]
fn controls_draw_their_values_on_first_paint() {
    let html = r#"<body style="margin:0"><input value="abc" style="width:200px;height:24px">
        <input type=password value="secret" style="width:200px;height:24px">
        <input type=checkbox checked style="width:16px;height:16px"></body>"#;
    let mut page = load(html);
    let _ = page.render_viewport(0, 640, 100);
    let list = page.display_list(0, 0);
    // Each text field: a clip, its glyphs, the end of the clip.
    let runs: Vec<u32> = list
        .items
        .windows(3)
        .filter_map(|w| match w {
            [
                Item::PushClip { .. },
                Item::Glyphs { range, .. },
                Item::PopClip,
            ] => Some(range.end - range.start),
            _ => None,
        })
        .collect();
    // "abc", then one bullet per character of "secret" (never the characters).
    assert_eq!(runs, vec![3, 6]);
}

#[test]
fn control_intrinsic_sizes() {
    use resincore_layout::ReplacedSource;
    // The UA rules give controls a 13.33 px font: set 16 px.
    let html = r#"<body><input id=t size=10 style="font-size:16px"><input id=c type=checkbox>
        <textarea id=a cols=4 rows=3 style="font-size:16px"></textarea><input id=h type=hidden>
        <div id=d></div></body>"#;
    let page = load(html);
    let src = resincore_render::interact::ControlSource::new(page.document(), page.styles());
    let size = |id: &str| src.replaced(by_id(&page, id)).and_then(|r| r.intrinsic);
    // 16 px font: 0.5 em per character, 1.25 em per line.
    assert_eq!(size("t"), Some((80 * PX, 20 * PX)));
    assert_eq!(size("c"), Some((13 * PX, 13 * PX)));
    assert_eq!(size("a"), Some((32 * PX, 60 * PX)));
    assert_eq!(size("h"), Some((0, 0)));
    assert_eq!(size("d"), None);
}

#[test]
fn many_matches_in_one_long_text_node_stay_fast() {
    // One text node of about 200 KB that wraps over thousands of lines.
    let body = "ab ".repeat(70_000);
    let html = format!("<body><p>{body}</p></body>");
    let mut page = load(&html);
    let t = std::time::Instant::now();
    let out = page.find("a", FindOptions::default());
    let find_ms = t.elapsed().as_millis();
    assert!(out.contains(&PageOutput::FindResult {
        matches: 70_000,
        current: 1
    }));
    let t = std::time::Instant::now();
    let list = page.display_list(0, 0);
    let paint_ms = t.elapsed().as_millis();
    let highlights = list
        .items
        .iter()
        .filter(|i| matches!(i, Item::SelectionHighlight { .. }))
        .count();
    assert_eq!(highlights, 70_000);
    // Clear the find, then measure the plain list and a select-all over the same text.
    let _ = page.find("", FindOptions::default());
    let t = std::time::Instant::now();
    let plain = page.display_list(0, 0);
    let plain_ms = t.elapsed().as_millis();
    assert!(
        !plain
            .items
            .iter()
            .any(|i| matches!(i, Item::SelectionHighlight { .. }))
    );
    page.select_all();
    let t = std::time::Instant::now();
    let _ = page.display_list(0, 0);
    let select_ms = t.elapsed().as_millis();
    let t = std::time::Instant::now();
    for i in 0..20 {
        let _ = page.hit_test(10 + i * 30, 100, 0);
    }
    let hit_ms = t.elapsed().as_millis() / 20;
    eprintln!(
        "find {find_ms} ms, find highlights {paint_ms} ms, plain list {plain_ms} ms, \
         select-all highlights {select_ms} ms, one hit test {hit_ms} ms"
    );
    // Generous bounds (debug builds): the point is linear, not quadratic, work.
    assert!(find_ms < 5_000 && paint_ms < 5_000 && select_ms < 5_000 && hit_ms < 1_000);
}

#[test]
fn control_characters_in_typed_text_never_act_twice() {
    let html = r#"<body><form action="/s"><input id=q name=q maxlength=5>
        <textarea id=t name=t></textarea></form></body>"#;
    let mut page = load(html);
    let (q, t) = (by_id(&page, "q"), by_id(&page, "t"));
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    page.handle_input(&text("abc"), 0);
    page.handle_input(&key(NamedKey::Home, Modifiers::SHIFT), 0);
    // A stray "\r" (or "\t", "\u{8}") as text neither replaces the selection nor submits.
    for s in ["\r", "\t", "\u{8}", "\n"] {
        assert!(page.handle_input(&text(s), 0).is_empty());
    }
    assert_eq!(page.control_value(q).as_deref(), Some("abc"));
    // maxlength cuts a long paste on a cluster, counting UTF-16 units.
    page.handle_input(&key(NamedKey::End, 0), 0);
    let paste = "กี่".repeat(100_000);
    page.edit(&EditCommand::Paste(
        BoundedString::new(paste).expect("1 MiB"),
    ));
    assert_eq!(
        page.control_value(q).as_deref(),
        Some("abc"),
        "กี่ is 3 units, 2 left"
    );
    page.edit(&EditCommand::Paste(
        BoundedString::new("xyz").expect("short"),
    ));
    assert_eq!(page.control_value(q).as_deref(), Some("abcxy"));
    // In a textarea, Enter is the only newline.
    page.handle_input(&key(NamedKey::Tab, 0), 0);
    page.handle_input(&text("a"), 0);
    page.handle_input(&key(NamedKey::Enter, 0), 0);
    page.handle_input(&text("\r"), 0);
    page.handle_input(&text("b"), 0);
    assert_eq!(page.control_value(t).as_deref(), Some("a\nb"));
}

/// Baseline (1/64 px) of the first glyph painted inside border box `r`.
fn label_baseline(list: &resincore_paint::DisplayList, r: Rect) -> i32 {
    list.glyphs
        .iter()
        .find(|g| g.x >= r.x && g.x < r.x + r.width && g.y > r.y && g.y <= r.y + r.height)
        .map(|g| g.y)
        .unwrap_or_else(|| panic!("no label glyph in {r:?}"))
}

#[test]
fn button_labels_are_centred_in_tall_buttons() {
    // HTML §15.5.3: the content of a button taller than it is centred in the block
    // direction, for `<button>` and `<input type=submit>` alike; a flex button keeps its own
    // alignment (content at the top).
    let html = r#"<body style="margin:0">
        <button id=b style="height:60px;width:100px">Go</button>
        <input id=i type=submit value=Go style="height:60px;width:100px">
        <button id=f style="display:inline-flex;height:60px;width:100px">Go</button></body>"#;
    let mut page = load(html);
    let _ = page.render_viewport(0, 800, 200);
    let list = page.display_list(0, 0);
    let rb = box_of(&page, by_id(&page, "b"));
    let ri = box_of(&page, by_id(&page, "i"));
    let rf = box_of(&page, by_id(&page, "f"));
    assert_eq!(rb.height, 60 * PX);
    assert_eq!(ri.height, 60 * PX);
    let b = label_baseline(&list, rb) - rb.y;
    let i = label_baseline(&list, ri) - ri.y;
    let f = label_baseline(&list, rf) - rf.y;
    // A 13.33 px label: its baseline sits near the middle, not near the top.
    assert!(b > 30 * PX && b < 40 * PX, "button baseline {b}");
    assert!(i > 30 * PX && i < 40 * PX, "submit baseline {i}");
    assert!((b - i).abs() <= 2 * PX, "button {b} vs submit {i}");
    assert!(f < 20 * PX, "flex button baseline {f}");
}
