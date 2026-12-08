//! CSS animations and transitions (css-animations design): `@keyframes` in the cascade and
//! the runtime that samples them.

use resincore_css::anim::Animations;
use resincore_css::{
    ComputedStyle, CssLimits, ElementState, Length, Origin, PX, Rgba, StyleEngine, Styles,
    Viewport, parse_stylesheet,
};
use resincore_dom::{Document, NodeId};
use resincore_html::{ParseOptions, parse_str};

const MS: i64 = 1000;

fn setup(css: &str, html: &str) -> (Document, StyleEngine) {
    let d = parse_str(html, &ParseOptions::default()).document;
    let mut engine = StyleEngine::new(Viewport::from_px(1000, 500));
    let (sheet, _) = parse_stylesheet(css, Origin::Author, &CssLimits::default());
    engine.add_sheet(sheet);
    (d, engine)
}

fn by_id(d: &Document, id: &str) -> NodeId {
    let root = d.get(d.root()).expect("root");
    root.descendants()
        .find(|n| n.is_element() && n.attr(resincore_common::atoms::ID) == Some(id))
        .expect("element")
        .id()
}

fn at(anim: &mut Animations, d: &Document, base: &Styles, t_ms: i64, id: &str) -> ComputedStyle {
    let (s, _) = anim.sample(Some(t_ms * MS), d, base);
    s.get(by_id(d, id)).expect("style").clone()
}

const PAGE: &str = "<!DOCTYPE html><body><div id=a>text<span id=s>inner</span></div><p id=b>";

#[test]
fn keyframes_are_computed_per_element() {
    let css = "@keyframes fade { from { opacity: 0; width: 10em } 50% { width: 30px } }
        #a { font-size: 10px; width: 100px; animation: fade 1s linear }
        @media (max-width: 10px) { @keyframes fade { to { opacity: .5 } } }";
    let (d, mut engine) = setup(css, PAGE);
    let base = engine.style_document(&d);
    let a = by_id(&d, "a");
    // The base style is not animated.
    assert_eq!(base.get(a).unwrap().opacity, 255);
    let (node, kf) = &base.motion_nodes()[0];
    assert_eq!(*node, a);
    let kf = kf.as_ref().unwrap()[0].as_ref().expect("keyframes found");
    assert_eq!(kf.frames.len(), 2);
    // `em` is computed against the element: 10em = 100px.
    assert_eq!(kf.frames[0].style.width, Length::Px(100 * PX));
    assert_eq!(kf.frames[1].style.width, Length::Px(30 * PX));

    let mut anim = Animations::new();
    anim.update(&base, None);
    let s = at(&mut anim, &d, &base, 0, "a");
    assert_eq!(s.opacity, 0);
    // Opacity is declared only at 0%: 100% is the element's own value.
    let s = at(&mut anim, &d, &base, 500, "a");
    assert_eq!(s.opacity, 128);
    assert_eq!(s.width, Length::Px(30 * PX));
    let s = at(&mut anim, &d, &base, 750, "a");
    assert_eq!(s.width, Length::Px(65 * PX));
    assert!(anim.is_active());
    // After the end (fill none): the base style, and no more frames.
    let s = at(&mut anim, &d, &base, 1000, "a");
    assert_eq!(s.opacity, 255);
    assert!(!anim.is_active());
}

#[test]
fn unknown_keyframes_and_important() {
    let css = "@keyframes k { from { color: red !important; opacity: 0 } }
        #a { animation: k 1s, missing 2s; opacity: .5 !important }";
    let (d, mut engine) = setup(css, PAGE);
    let base = engine.style_document(&d);
    let kf = base.motion_nodes()[0].1.clone().unwrap();
    assert!(kf[0].is_some() && kf[1].is_none());
    let mut anim = Animations::new();
    anim.update(&base, None);
    let s = at(&mut anim, &d, &base, 100, "a");
    // `!important` in a keyframe is dropped; an `!important` element value wins.
    assert_eq!(s.opacity, 128);
    assert_eq!(s.color, base.get(by_id(&d, "a")).unwrap().color);
}

#[test]
fn inherited_values_reach_descendants() {
    let css = "@keyframes c { from { color: rgb(0, 0, 0) } to { color: rgb(200, 100, 0) } }
        #a { color: blue; animation: c 1s linear } #s { color: inherit } p { color: green }";
    let (d, mut engine) = setup(css, PAGE);
    let base = engine.style_document(&d);
    let mut anim = Animations::new();
    anim.update(&base, None);
    anim.sample(Some(0), &d, &base);
    let (s, stats) = anim.sample(Some(500 * MS), &d, &base);
    assert!(stats.changed && stats.animated == 1);
    let a = s.get(by_id(&d, "a")).unwrap().color;
    assert_eq!(a, Rgba::new(100, 50, 0, 255));
    // The text node of #a and the inheriting span follow.
    let text = d.get(by_id(&d, "a")).unwrap().first_child().unwrap().id();
    assert_eq!(s.get(text).unwrap().color, a);
    assert_eq!(s.get(by_id(&d, "s")).unwrap().color, a);
    assert_eq!(
        s.get(by_id(&d, "b")).unwrap().color,
        Rgba::new(0, 128, 0, 255)
    );
    // Sampling the same time again changes nothing.
    let (_, stats) = anim.sample(Some(500 * MS), &d, &base);
    assert!(!stats.changed);
}

#[test]
fn transitions_start_on_change_and_retarget() {
    let css = "#a { opacity: 1; width: 100px; transition: opacity 1s linear, width 2s linear 1s }
        #a:hover { opacity: 0; width: 300px }";
    let (d, mut engine) = setup(css, PAGE);
    let a = by_id(&d, "a");
    let base = engine.style_document(&d);
    let mut anim = Animations::new();
    anim.update(&base, None);
    let (mut shown, stats) = anim.sample(Some(0), &d, &base);
    assert!(!stats.active && anim.is_empty());

    // Hover at t = 100 ms.
    let mut state = ElementState::default();
    state.set_hover(&d, Some(a));
    let hovered = engine.style_document_with_state(&d, Some(&state));
    anim.update(&hovered, Some(&shown));
    let s = at(&mut anim, &d, &hovered, 100, "a");
    assert_eq!(s.opacity, 255);
    let s = at(&mut anim, &d, &hovered, 600, "a");
    assert_eq!(s.opacity, 128);
    // Width waits for its delay.
    assert_eq!(s.width, Length::Px(100 * PX));
    let s = at(&mut anim, &d, &hovered, 2100, "a");
    assert_eq!(s.width, Length::Px(200 * PX));
    assert!(anim.is_active());

    // Un-hover at 2.1 s: opacity (finished) goes back from 0, width reverses from 200px.
    shown = anim.sample(Some(2100 * MS), &d, &hovered).0;
    let plain = engine.style_document_with_state(&d, Some(&ElementState::default()));
    anim.update(&plain, Some(&shown));
    // Before the next frame, the transitions show their start values.
    let s = anim.sample(None, &d, &plain).0.get(a).unwrap().clone();
    assert_eq!((s.opacity, s.width), (0, Length::Px(200 * PX)));
    at(&mut anim, &d, &plain, 2100, "a");
    let s = at(&mut anim, &d, &plain, 2600, "a");
    assert_eq!(s.opacity, 128);
    assert_eq!(s.width, Length::Px(200 * PX));
    let s = at(&mut anim, &d, &plain, 4100, "a");
    assert_eq!(s.width, Length::Px(150 * PX));
    let s = at(&mut anim, &d, &plain, 10_000, "a");
    assert_eq!((s.opacity, s.width), (255, Length::Px(100 * PX)));
    assert!(!anim.is_active());
}

#[test]
fn animations_restart_only_when_the_name_changes() {
    let css = "@keyframes m { from { margin-left: 0 } to { margin-left: 100px } }
        #a { animation: m 1s linear infinite } #a:hover { animation: m 1s linear infinite paused; color: red }";
    let (d, mut engine) = setup(css, PAGE);
    let a = by_id(&d, "a");
    let base = engine.style_document(&d);
    let mut anim = Animations::new();
    anim.update(&base, None);
    // Starts at the first frame time.
    let s = at(&mut anim, &d, &base, 5000, "a");
    assert_eq!(s.margin.left, Length::Px(0));
    let s = at(&mut anim, &d, &base, 5250, "a");
    assert_eq!(s.margin.left, Length::Px(25 * PX));
    // A restyle that keeps the name keeps the timeline; `paused` holds it.
    let mut state = ElementState::default();
    state.set_hover(&d, Some(a));
    let hovered = engine.style_document_with_state(&d, Some(&state));
    let shown = anim.sample(Some(5250 * MS), &d, &base).0;
    anim.update(&hovered, Some(&shown));
    let s = at(&mut anim, &d, &hovered, 9000, "a");
    assert_eq!(s.margin.left, Length::Px(25 * PX));
    assert!(!anim.is_active());
    // Resumed: continues from where it was held.
    let shown = anim.sample(Some(9000 * MS), &d, &hovered).0;
    anim.update(&base, Some(&shown));
    let s = at(&mut anim, &d, &base, 9500, "a");
    assert_eq!(s.margin.left, Length::Px(75 * PX));
}

#[test]
fn keyframe_timing_functions_apply_per_interval() {
    let css = "@keyframes k { 0% { left: 0; animation-timing-function: steps(2) } 50% { left: 100px } 100% { left: 200px } }
        #a { position: relative; animation: k 1s linear }";
    let (d, mut engine) = setup(css, PAGE);
    let base = engine.style_document(&d);
    let mut anim = Animations::new();
    anim.update(&base, None);
    // First interval stepped, second linear.
    assert_eq!(at(&mut anim, &d, &base, 0, "a").inset.left, Length::Px(0));
    assert_eq!(at(&mut anim, &d, &base, 200, "a").inset.left, Length::Px(0));
    assert_eq!(
        at(&mut anim, &d, &base, 300, "a").inset.left,
        Length::Px(50 * PX)
    );
    assert_eq!(
        at(&mut anim, &d, &base, 750, "a").inset.left,
        Length::Px(150 * PX)
    );
}

#[test]
fn reduced_motion_media_feature() {
    let css = "#a { animation: k 1s } @keyframes k { from { opacity: 0 } }
        @media (prefers-reduced-motion: reduce) { #a { animation: none } }
        @media (prefers-reduced-motion) { #b { color: red } }";
    let (d, mut engine) = setup(css, PAGE);
    assert_eq!(engine.style_document(&d).motion_nodes().len(), 1);
    engine.set_reduced_motion(true);
    let s = engine.style_document(&d);
    assert!(s.motion_nodes().is_empty());
    assert_eq!(
        s.get(by_id(&d, "b")).unwrap().color,
        Rgba::new(255, 0, 0, 255)
    );
}

#[test]
fn transforms_interpolate() {
    let css =
        "@keyframes up { from { transform: translateY(20px) scale(.5) } to { transform: none } }
        #a { animation: up 1s linear both 1s }";
    let (d, mut engine) = setup(css, PAGE);
    let base = engine.style_document(&d);
    let mut anim = Animations::new();
    anim.update(&base, None);
    // Before the delay with fill both: the first keyframe.
    let s = at(&mut anim, &d, &base, 0, "a");
    assert_eq!(s.transforms[0].ty.px, 20 * PX as i64);
    let s = at(&mut anim, &d, &base, 1500, "a");
    assert_eq!(s.transforms[0].ty.px, 10 * PX as i64);
    assert_eq!(s.transforms[0].linear[0], 3 * 65536 / 4);
    let s = at(&mut anim, &d, &base, 3000, "a");
    assert!(s.transforms[0].is_identity());
}
