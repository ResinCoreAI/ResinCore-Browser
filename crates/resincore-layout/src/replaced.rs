//! Replaced boxes (phase-3 design §6.3): layout knows only an intrinsic size and ratio, which
//! the page supplies through [`ReplacedSource`] — image sizes from WP-IM, form control sizes
//! from WP-IX. WP-L1 owns the layout of every replaced box: [`crate::LayoutState::new_with_replaced`]
//! asks the source while building the box tree and [`crate::LayoutState::set_replaced`] asks
//! again when an image arrives.
//!
//! Sizing (CSS 2.1 §10.3.2 and §10.6.2 with CSS Sizing 4 `aspect-ratio`): the specified size
//! is the CSS `width`/`height`, else the `width`/`height` attributes (phase-2 behaviour when
//! the styles do not map them, [`crate::StyleSource::maps_size_attributes`]; with the HTML
//! presentational hints the attributes are CSS `width`, `height` and `aspect-ratio: auto
//! w / h`, so an author `height: auto` wins over them); a missing side comes from the ratio
//! (the natural one, else the attributes' `w / h`, else `aspect-ratio`), then from the
//! natural size. The ratio gives the height from the used width, after `min-width` /
//! `max-width` (CSS 2.1 §10.4), so `max-width: 100%; height: auto` keeps the proportions.
//! With a definite width and a ratio (the attributes, or CSS sizes) the box has its final
//! size before the image arrives, so nothing moves when it does. A replaced box with nothing known (no source answer, no
//! attribute, no CSS size) keeps the phase-2 layout: its alt text is its content.

use resincore_dom::NodeId;

use crate::boxtree::{BoxKind, NONE, State};
use crate::flow::Engine;
use crate::geom::{MAX_COORD, PX, Rect, add, clamp};
use crate::measure::{content_from_spec, edges};

/// Intrinsic dimensions of a replaced element. Sizes are 1/64 px.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ReplacedContent {
    /// Natural width and height, if known.
    pub intrinsic: Option<(i32, i32)>,
    /// Natural aspect ratio (width, height), if known.
    pub ratio: Option<(u32, u32)>,
}

/// Answers "how big is this replaced element by itself?".
pub trait ReplacedSource {
    /// Intrinsic content of `node` (an `<img>`, form control, ...), or `None` if `node` is not
    /// replaced content this source knows about.
    fn replaced(&self, node: NodeId) -> Option<ReplacedContent>;
}

/// A source that knows no replaced content (phase-2 behaviour: sizes from attributes only).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoReplaced;

impl ReplacedSource for NoReplaced {
    fn replaced(&self, _node: NodeId) -> Option<ReplacedContent> {
        None
    }
}

/// Default object size (CSS Images 3 §5.2) when only part of the size is known.
const DEFAULT_W: i32 = 300 * PX;
const DEFAULT_H: i32 = 150 * PX;

/// Clean a source answer: sizes into `0..=MAX_COORD`, ratios with both terms positive.
fn sanitize(c: ReplacedContent) -> ReplacedContent {
    ReplacedContent {
        intrinsic: c
            .intrinsic
            .map(|(w, h)| (w.clamp(0, MAX_COORD), h.clamp(0, MAX_COORD))),
        ratio: c.ratio.filter(|&(a, b)| a > 0 && b > 0),
    }
}

/// Query `src` for every replaced box again; `true` if an answer changed.
pub(crate) fn refresh(st: &mut State, src: &dyn ReplacedSource) -> bool {
    let mut changed = false;
    for (i, b) in st.boxes.iter().enumerate() {
        if b.kind != BoxKind::Replaced {
            continue;
        }
        let Some(node) = b.node else { continue };
        let new = src.replaced(node).map(sanitize);
        let i = i as u32;
        if st.replaced.get(&i).copied() != new {
            changed = true;
            match new {
                Some(c) => st.replaced.insert(i, c),
                None => st.replaced.remove(&i),
            };
        }
    }
    changed
}

/// `a * num / den` in 1/64 px, saturating.
fn scale(a: i32, num: u32, den: u32) -> i32 {
    if den == 0 {
        return a;
    }
    clamp(i64::from(a) * i64::from(num) / i64::from(den))
}

/// The natural content, the specified sizes (CSS px lengths, then attributes) and the ratio
/// of replaced box `bx`.
struct Facts {
    content: Option<ReplacedContent>,
    spec_w: Option<i32>,
    spec_h: Option<i32>,
    ratio: Option<(u32, u32)>,
    /// CSS `width` is not `auto` (a percentage too): the used width is definite before the
    /// content is known, so a ratio gives the height.
    width_set: bool,
}

fn facts(st: &State, bx: u32, cb_w: i32) -> Option<Facts> {
    let b = st.bx(bx)?;
    if b.kind != BoxKind::Replaced {
        return None;
    }
    let s = st.style(bx);
    let e = edges(s, cb_w);
    let pbh = add(e.padding.horizontal(), e.border.horizontal());
    let pbv = add(e.padding.vertical(), e.border.vertical());
    let content = st.replaced.get(&bx).copied().map(sanitize);
    let css_w = match s.width {
        crate::Length::Px(v) => Some(content_from_spec(s, v, pbh)),
        _ => None,
    };
    let css_h = match s.height {
        crate::Length::Px(v) => Some(content_from_spec(s, v, pbv)),
        _ => None,
    };
    let attr_ratio = match b.attr_size {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w as u32, h as u32)),
        _ => None,
    };
    let css_ratio = s.aspect_ratio.ratio.filter(|&(a, b)| a > 0 && b > 0);
    let natural = content.and_then(|c| c.ratio).or_else(|| {
        content
            .and_then(|c| c.intrinsic)
            .filter(|&(w, h)| w > 0 && h > 0)
            .map(|(w, h)| (w as u32, h as u32))
    });
    let ratio = if !s.aspect_ratio.auto && css_ratio.is_some() {
        css_ratio
    } else {
        natural.or(attr_ratio).or(css_ratio)
    };
    Some(Facts {
        content,
        spec_w: css_w.or(if s.width.is_auto() {
            b.attr_size.0
        } else {
            None
        }),
        spec_h: css_h.or(if s.height.is_auto() {
            b.attr_size.1
        } else {
            None
        }),
        ratio,
        width_set: !s.width.is_auto(),
    })
}

/// Used content width of replaced box `bx` whose CSS `width` is `auto`; `None` keeps the
/// phase-2 width (attributes or alt text). `avail` is the space it may fill (unused for now:
/// a ratio-only box takes the default width).
pub(crate) fn used_width(st: &State, bx: u32, avail: i32) -> Option<i32> {
    let f = facts(st, bx, avail.max(0))?;
    if let Some(w) = f.spec_w {
        return Some(w);
    }
    let nat = f.content.and_then(|c| c.intrinsic);
    let w = match (f.spec_h, f.ratio, nat) {
        (Some(h), Some((rw, rh)), _) => scale(h, rw, rh),
        (_, _, Some((w, _))) => w,
        _ if f.content.is_some() => DEFAULT_W,
        _ => return None,
    };
    Some(w.max(0))
}

/// Natural size (width, height in 1/64 px) and preferred aspect ratio (width, height) of a
/// replaced box; either may be unknown.
pub(crate) type NaturalAndRatio = (Option<(i32, i32)>, Option<(u32, u32)>);

/// Natural size (1/64 px, either side may be missing) and preferred aspect ratio of replaced
/// box `bx`, when its content is known (flex sizing of replaced items, WP-L2). `None` for a
/// box whose content the source did not describe (it keeps its phase-2 layout).
pub(crate) fn natural_and_ratio(st: &State, bx: u32) -> Option<NaturalAndRatio> {
    let f = facts(st, bx, 0)?;
    let c = f.content?;
    Some((c.intrinsic, f.ratio))
}

/// Used content height of replaced box `bx` whose CSS `height` is `auto` and whose content
/// width is `w`; `None` keeps the phase-2 height (the alt text).
pub(crate) fn used_height(st: &State, bx: u32, w: i32) -> Option<i32> {
    let f = facts(st, bx, 0)?;
    if let Some(h) = f.spec_h {
        return Some(h);
    }
    let nat = f.content.and_then(|c| c.intrinsic);
    let h = match (f.ratio, nat) {
        (Some((rw, rh)), _) if f.content.is_some() || f.spec_w.is_some() || f.width_set => {
            scale(w, rh, rw)
        }
        (_, Some((_, h))) => h,
        _ if f.content.is_some() => DEFAULT_H,
        _ => return None,
    };
    Some(h.max(0))
}

/// Called when the size of the box in frame `fi` is final: a replaced box with known
/// content records its content box (for `Item::Image`) and hides its alt text.
pub(crate) fn finish(engine: &mut Engine<'_>, fi: usize) {
    let st = engine.st;
    let f = &engine.frames[fi];
    let Some(b) = st.bx(f.bx) else { return };
    if b.kind != BoxKind::Replaced {
        return;
    }
    // Content known, or a size from CSS or attributes: the box is sized as replaced, so its
    // content box is the same before and after the content arrives.
    let known = st.replaced.contains_key(&f.bx);
    if !known && used_width(st, f.bx, f.cb_w).is_none() {
        return;
    }
    let rect = Rect::new(
        add(f.border.left, f.padding.left),
        add(f.border.top, f.padding.top),
        f.w.max(0),
        f.content_h.max(0),
    );
    let frag = f.frag;
    engine.ext.replaced.insert(frag, (rect, known));
}

/// The fragment `fid` is a replaced box showing its content: its children (alt text) are not
/// emitted.
pub(crate) fn hides_children(engine: &Engine<'_>, fid: u32) -> bool {
    fid != NONE
        && engine
            .ext
            .replaced
            .get(&fid)
            .is_some_and(|(_, known)| *known)
}
