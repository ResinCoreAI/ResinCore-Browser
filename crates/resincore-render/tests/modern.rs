//! Modern CSS through the whole pipeline (modern-css design §6 and §7): transforms move the
//! box by their translation; text-transform and letter-spacing change the shaped text.

use resincore_common::atoms;
use resincore_dom::NodeId;
use resincore_layout::{FragmentKind, PX};
use resincore_render::{Page, Viewport};

fn page(html: &str) -> Page {
    Page::load(html, Viewport::new(800, 600))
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

/// Border box (px) of the first box fragment of `#id`.
fn bbox(page: &Page, id: &str) -> (i32, i32, i32, i32) {
    let node = by_id(page, id);
    page.fragments()
        .fragments
        .iter()
        .find_map(|f| match (&f.kind, f.node) {
            (FragmentKind::Box { border_box: r, .. }, Some(n)) if n == node => {
                Some((r.x / PX, r.y / PX, r.width / PX, r.height / PX))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no box for #{id}"))
}

#[test]
fn translate_moves_the_box_not_the_flow() {
    let p = page(
        "<body style='margin:0'><div style='position:relative;height:200px'>\
         <div id=c style='position:absolute;left:50%;top:50%;width:100px;height:40px;\
         transform:translate(-50%, -50%)'></div></div>\
         <div id=a style='height:10px;transform:translateY(5px) translateX(3px)'></div>\
         <div id=b style='height:10px;translate:10px'></div>\
         <div id=d style='height:10px;transform:rotate(45deg)'></div>",
    );
    assert_eq!(bbox(&p, "c"), (350, 80, 100, 40));
    assert_eq!(bbox(&p, "a"), (3, 205, 800, 10));
    // The flow does not see the shift.
    assert_eq!(bbox(&p, "b"), (10, 210, 800, 10));
    // About the center, a rotation alone moves nothing.
    assert_eq!(bbox(&p, "d"), (0, 220, 800, 10));
}

#[test]
fn invalid_transform_is_ignored() {
    let p = page(
        "<body style='margin:0'><div id=a style='height:10px;transform:translateX(7px);\
         transform:wobble(3)'></div>",
    );
    assert_eq!(bbox(&p, "a"), (7, 0, 800, 10));
}

#[test]
fn letter_spacing_widens_inline_content() {
    let base = page("<body style='margin:0'><span id=s style='font:16px monospace'>ABCD</span>");
    let spaced = page(
        "<body style='margin:0'><span id=s style='font:16px monospace;\
         letter-spacing:2px;text-transform:uppercase'>abcd</span>",
    );
    let w0 = bbox(&base, "s").2;
    let w1 = bbox(&spaced, "s").2;
    assert!(w1 >= w0 + 7 && w1 <= w0 + 9, "{w0} -> {w1}");
}
