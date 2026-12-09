//! Inline `<svg>` in HTML documents: an outermost `<svg>` element (its parent is not SVG) is a
//! replaced box whose drawing is its SVG subtree, rendered by `resincore_svg`.
//!
//! Flow:
//! 1. [`replaced_content`] answers layout's `ReplacedSource` for the element: natural size
//!    from absolute `width` / `height` attributes, ratio from `viewBox` (else the attributes).
//!    Layout then sizes the box like an image (CSS size first) and does not lay out its
//!    children.
//! 2. Before a paint, [`InlineSvgs::sync`] serializes each laid-out inline SVG back to SVG
//!    markup at its content-box size: attributes as written, plus the computed CSS values of
//!    the paint properties (`fill`, `stroke`, `stroke-width`, caps, joins, opacities, `color`
//!    for `currentColor`, `display`, `visibility`) so author CSS and inheritance from the
//!    HTML ancestors apply. Elements referenced from the subtree by `#id` (`<use href>`,
//!    `xlink:href`, `url(#id)` paints) but outside it — the usual sprite of `<symbol>`s
//!    elsewhere in the page — are copied into a `<defs>` with their own attributes, so they
//!    inherit from the `<use>` as in SVG. The markup is rendered at the box's pixel size and
//!    cached until the markup or the size changes.
//! 3. Paint draws the bitmap with `Item::Image` like an `<img>`; a 0 × 0 box draws nothing.
//!
//! Not drawn: what `resincore_svg` does not draw (text, filters, masks, ...), content in
//! other namespaces (`<foreignObject>`), and rules of `<style>` elements on elements copied
//! from elsewhere (the copies keep only their own attributes).

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use resincore_common::atoms;
use resincore_css::{
    ComputedStyle, Display, FillRule, Length, StrokeLinecap, StrokeLinejoin, Styles, SvgPaint,
    Visibility,
};
use resincore_dom::{Document, Namespace, NodeId, NodeRef};
use resincore_image::Bitmap;
use resincore_layout::{FragmentTree, PX, ReplacedContent};

/// Image keys of inline SVGs start here (keys below are `<img>` / background images).
pub(crate) const KEY_BASE: u32 = 1 << 30;
/// Inline SVG elements drawn per page.
const MAX_INLINE_SVGS: usize = 4096;
/// Longest markup serialized for one inline SVG (bytes); a larger one draws nothing.
const MAX_MARKUP: usize = 4 << 20;
/// Most elements copied in for `#id` references, per inline SVG.
const MAX_COPIES: usize = 512;
/// Deepest element nesting serialized.
const MAX_DEPTH: usize = 256;
/// Most decoded pixel bytes kept for inline SVGs per page.
const MAX_DECODED_BYTES: usize = 128 << 20;
/// Largest side rendered (px).
const MAX_SIDE: u32 = 4096;

/// `node` is an outermost `<svg>` element (in the SVG namespace, its parent is not).
pub(crate) fn is_svg_root(node: NodeRef<'_>) -> bool {
    node.namespace() == Namespace::Svg
        && node.name() == atoms::SVG
        && node
            .parent()
            .is_none_or(|p| p.namespace() != Namespace::Svg)
}

/// Layout's view of an outermost `<svg>` (see the module docs), `None` for other nodes.
pub(crate) fn replaced_content(doc: &Document, node: NodeId) -> Option<ReplacedContent> {
    let n = doc.get(node)?;
    if !is_svg_root(n) {
        return None;
    }
    let abs = |name| n.attr(name).and_then(svg_px);
    let vb = n.attr(atoms::VIEW_BOX).and_then(view_box_size);
    let (w, h) = (abs(atoms::WIDTH), abs(atoms::HEIGHT));
    let intrinsic = match (w, h, vb) {
        (Some(w), Some(h), _) => Some((w, h)),
        (Some(w), None, Some((vw, vh))) => Some((w, w * vh / vw)),
        (None, Some(h), Some((vw, vh))) => Some((h * vw / vh, h)),
        _ => None,
    };
    let ratio = vb
        .or(match (w, h) {
            (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
            _ => None,
        })
        .and_then(|(rw, rh)| {
            // Ratio terms as integers with three decimals kept.
            let t = |v: f64| (v * 1000.0).round().clamp(1.0, f64::from(u32::MAX / 2)) as u32;
            (rw > 0.0 && rh > 0.0).then(|| (t(rw), t(rh)))
        });
    let units = |v: f64| (v * f64::from(PX)).round().clamp(0.0, f64::from(i32::MAX)) as i32;
    Some(ReplacedContent {
        intrinsic: intrinsic.map(|(w, h)| (units(w), units(h))),
        ratio,
    })
}

/// A `width` / `height` attribute of `<svg>` in px: a non-negative number, optionally `px`.
fn svg_px(v: &str) -> Option<f64> {
    let v = v.trim();
    let n = v.strip_suffix("px").unwrap_or(v).trim_end();
    let x: f64 = n.parse().ok()?;
    (x.is_finite() && x >= 0.0).then_some(x)
}

/// Width and height of a valid `viewBox`.
fn view_box_size(v: &str) -> Option<(f64, f64)> {
    let nums: Vec<f64> = v
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .map(str::parse::<f64>)
        .collect::<Result<_, _>>()
        .ok()?;
    match nums.as_slice() {
        &[_, _, w, h] if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() => Some((w, h)),
        _ => None,
    }
}

#[derive(Debug)]
struct Entry {
    node: NodeId,
    hash: u64,
    size: (u32, u32),
    bitmap: Option<Bitmap>,
}

/// Rendered inline SVGs of one page.
#[derive(Debug, Default)]
pub(crate) struct InlineSvgs {
    /// Layout epoch of the last [`InlineSvgs::sync`].
    epoch: Option<u64>,
    entries: Vec<Entry>,
    by_node: HashMap<NodeId, u32>,
    bytes: usize,
}

impl InlineSvgs {
    /// The image key of inline SVG `node`, once it has pixels.
    pub(crate) fn image_key(&self, node: NodeId) -> Option<u32> {
        let i = *self.by_node.get(&node)?;
        self.entries.get(i as usize)?.bitmap.as_ref()?;
        Some(KEY_BASE + i)
    }

    /// The pixels of image key `key` (≥ [`KEY_BASE`]).
    pub(crate) fn bitmap(&self, key: u32) -> Option<&Bitmap> {
        let i = key.checked_sub(KEY_BASE)?;
        self.entries.get(i as usize)?.bitmap.as_ref()
    }

    /// Drop every bitmap (a frozen page); returns the bytes freed. The next sync renders
    /// again.
    pub(crate) fn drop_decoded(&mut self) -> usize {
        self.entries.clear();
        self.by_node.clear();
        self.epoch = None;
        std::mem::take(&mut self.bytes)
    }

    /// Render the inline SVGs of `tree` that changed since the last call (`epoch` is the
    /// layout generation: nothing is looked at while it stays the same).
    pub(crate) fn sync(
        &mut self,
        doc: &Document,
        styles: &Styles,
        tree: &FragmentTree,
        epoch: u64,
    ) {
        if self.epoch == Some(epoch) {
            return;
        }
        self.epoch = Some(epoch);
        let mut old: HashMap<NodeId, Entry> = self.entries.drain(..).map(|e| (e.node, e)).collect();
        self.by_node.clear();
        self.bytes = 0;
        let mut ids: Option<HashMap<&str, NodeId>> = None;
        for f in &tree.fragments {
            if self.entries.len() >= MAX_INLINE_SVGS {
                break;
            }
            let (Some(node), Some(rect)) = (f.node, f.paint.replaced) else {
                continue;
            };
            if self.by_node.contains_key(&node) || rect.width <= 0 || rect.height <= 0 {
                continue;
            }
            let Some(n) = doc.get(node).filter(|n| is_svg_root(*n)) else {
                continue;
            };
            let css = |v: i32| f64::from(v) / f64::from(PX);
            let (w, h) = (css(rect.width), css(rect.height));
            let px = |v: f64| (v.ceil().clamp(1.0, f64::from(MAX_SIDE))) as u32;
            let size = (px(w), px(h));
            let ids = ids.get_or_insert_with(|| svg_ids(doc));
            let Some(markup) = serialize(doc, styles, n, (w, h), ids) else {
                continue;
            };
            let mut hasher = DefaultHasher::new();
            markup.hash(&mut hasher);
            let hash = hasher.finish();
            let entry = match old.remove(&node) {
                Some(e) if e.hash == hash && e.size == size => e,
                _ => Entry {
                    node,
                    hash,
                    size,
                    bitmap: render(&markup, size),
                },
            };
            let len = entry.bitmap.as_ref().map_or(0, Bitmap::byte_len);
            if self.bytes + len > MAX_DECODED_BYTES {
                continue;
            }
            self.bytes += len;
            self.by_node.insert(node, self.entries.len() as u32);
            self.entries.push(entry);
        }
    }
}

/// Render `markup` at `size` pixels.
fn render(markup: &str, (w, h): (u32, u32)) -> Option<Bitmap> {
    let limits = resincore_svg::Limits::default();
    let svg = resincore_svg::Svg::parse(markup.as_bytes(), &limits).ok()?;
    let img = svg.render(w, h, &limits).ok()?;
    Some(Bitmap {
        width: img.width,
        height: img.height,
        rgba: img.rgba,
    })
}

/// SVG elements with an `id`, by id (the first in tree order wins).
fn svg_ids(doc: &Document) -> HashMap<&str, NodeId> {
    let mut ids = HashMap::new();
    let Some(root) = doc.get(doc.root()) else {
        return ids;
    };
    for n in root.descendants() {
        if n.namespace() != Namespace::Svg {
            continue;
        }
        if let Some(id) = n.attr(atoms::ID) {
            ids.entry(id).or_insert(n.id());
        }
    }
    ids
}

/// The SVG markup of inline SVG `root` drawn at `size` CSS px (see the module docs); `None`
/// when over [`MAX_MARKUP`].
fn serialize(
    doc: &Document,
    styles: &Styles,
    root: NodeRef<'_>,
    size: (f64, f64),
    ids: &HashMap<&str, NodeId>,
) -> Option<String> {
    let mut w = Writer {
        out: String::new(),
        refs: Vec::new(),
        defined: HashSet::new(),
    };
    w.element(styles, root, Mode::Root(size), 0);
    // Copy in what the subtree refers to but does not contain (and what those copies refer
    // to in turn).
    let mut copied = 0usize;
    let mut defs = String::new();
    let mut i = 0;
    while i < w.refs.len() && copied < MAX_COPIES && w.out.len() + defs.len() <= MAX_MARKUP {
        let id = std::mem::take(&mut w.refs[i]);
        i += 1;
        if w.defined.contains(&id) {
            continue;
        }
        let Some(target) = ids.get(id.as_str()).and_then(|&n| doc.get(n)) else {
            continue;
        };
        copied += 1;
        let saved = std::mem::take(&mut w.out);
        w.element(styles, target, Mode::Copy, 0);
        defs.push_str(&std::mem::replace(&mut w.out, saved));
    }
    // `out` ends with the root's end tag.
    let end = w.out.rfind("</svg>")?;
    if !defs.is_empty() {
        w.out.insert_str(end, &format!("<defs>{defs}</defs>"));
    }
    (w.out.len() <= MAX_MARKUP).then_some(w.out)
}

#[derive(Clone, Copy)]
enum Mode {
    /// The inline `<svg>` itself, drawn at this size.
    Root((f64, f64)),
    /// Inside the inline SVG: computed values written.
    Styled,
    /// Copied for a reference: attributes only.
    Copy,
}

struct Writer {
    out: String,
    /// Ids referred to (`#id`), in order found.
    refs: Vec<String>,
    /// Ids of elements written.
    defined: HashSet<String>,
}

impl Writer {
    fn element(&mut self, styles: &Styles, n: NodeRef<'_>, mode: Mode, depth: usize) {
        if depth > MAX_DEPTH || self.out.len() > MAX_MARKUP || n.namespace() != Namespace::Svg {
            return;
        }
        let name = n.local_name();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return;
        }
        self.out.push('<');
        self.out.push_str(name);
        let root = matches!(mode, Mode::Root(_));
        let mut style_attr = None;
        for a in n.attrs() {
            let attr_name = match (a.ns, a.name_str) {
                (Namespace::None, "style") => {
                    style_attr = Some(a.value);
                    continue;
                }
                // The size is the CSS box; position is layout's.
                (Namespace::None, "width" | "height" | "x" | "y") if root => continue,
                (Namespace::None, n) => n,
                (Namespace::XLink, "href") => "xlink:href",
                _ => continue,
            };
            if attr_name.is_empty()
                || !attr_name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
            {
                continue;
            }
            if attr_name == "id" {
                self.defined.insert(a.value.to_owned());
            }
            if attr_name.ends_with("href") {
                if let Some(id) = a.value.trim().strip_prefix('#') {
                    self.refs.push(id.to_owned());
                }
            }
            if matches!(attr_name, "fill" | "stroke") {
                self.url_ref(a.value);
            }
            let _ = write!(self.out, " {attr_name}=\"{}\"", escape(a.value));
        }
        if let Mode::Root((w, h)) = mode {
            let _ = write!(self.out, " width=\"{w}\" height=\"{h}\"");
        }
        let mut style = String::new();
        if let Some(s) = style_attr {
            style.push_str(s);
            style.push(';');
        }
        if !matches!(mode, Mode::Copy) {
            if let Some(cs) = styles.get(n.id()) {
                self.computed(cs, root, &mut style);
            }
        }
        if !style.is_empty() {
            let _ = write!(self.out, " style=\"{}\"", escape(&style));
        }
        self.out.push('>');
        let child_mode = match mode {
            Mode::Copy => Mode::Copy,
            _ => Mode::Styled,
        };
        for c in n.children() {
            if c.namespace() == Namespace::Svg {
                self.element(styles, c, child_mode, depth + 1);
            }
        }
        let _ = write!(self.out, "</{name}>");
    }

    /// Note the id of a `url(#id)` paint.
    fn url_ref(&mut self, v: &str) {
        if let Some(rest) = v.trim().strip_prefix("url(") {
            if let Some(close) = rest.find(')') {
                let inner = rest[..close].trim().trim_matches(|c| c == '"' || c == '\'');
                if let Some(id) = inner.strip_prefix('#') {
                    self.refs.push(id.to_owned());
                }
            }
        }
    }

    /// The computed paint properties of an element in the inline SVG as declarations.
    fn computed(&mut self, cs: &ComputedStyle, root: bool, out: &mut String) {
        let s = &cs.svg;
        let c = cs.color;
        let _ = write!(
            out,
            "color:rgba({},{},{},{});",
            c.r,
            c.g,
            c.b,
            f32::from(c.a) / 255.0
        );
        for (prop, p) in [("fill", &s.fill), ("stroke", &s.stroke)] {
            out.push_str(prop);
            out.push(':');
            match p {
                SvgPaint::None => out.push_str("none"),
                SvgPaint::CurrentColor => out.push_str("currentColor"),
                SvgPaint::Color(c) => {
                    let _ = write!(
                        out,
                        "rgba({},{},{},{})",
                        c.r,
                        c.g,
                        c.b,
                        f32::from(c.a) / 255.0
                    );
                }
                SvgPaint::Url(id) => {
                    let _ = write!(out, "url(#{id})");
                    self.refs.push(id.to_string());
                }
            }
            out.push(';');
        }
        let px = |v: i32| f64::from(v) / f64::from(PX);
        let width = match s.stroke_width {
            Length::Percent(p) => format!("{}%", px(p)),
            Length::Px(v) | Length::Calc(v, _) => format!("{}", px(v)),
            Length::Auto => "1".to_owned(),
        };
        let _ = write!(
            out,
            "stroke-width:{width};fill-opacity:{};stroke-opacity:{};fill-rule:{};\
             stroke-linecap:{};stroke-linejoin:{};stroke-miterlimit:{};",
            f32::from(s.fill_opacity) / 255.0,
            f32::from(s.stroke_opacity) / 255.0,
            match s.fill_rule {
                FillRule::NonZero => "nonzero",
                FillRule::EvenOdd => "evenodd",
            },
            match s.stroke_linecap {
                StrokeLinecap::Butt => "butt",
                StrokeLinecap::Round => "round",
                StrokeLinecap::Square => "square",
            },
            match s.stroke_linejoin {
                StrokeLinejoin::Miter => "miter",
                StrokeLinejoin::Round => "round",
                StrokeLinejoin::Bevel => "bevel",
            },
            f64::from(s.stroke_miterlimit) / f64::from(resincore_css::NUMBER_SCALE),
        );
        if cs.visibility != Visibility::Visible {
            out.push_str("visibility:hidden;");
        }
        // The root's own display and opacity are the HTML box's.
        if !root {
            if cs.display == Display::None {
                out.push_str("display:none;");
            }
            if cs.opacity != 255 {
                let _ = write!(out, "opacity:{};", f32::from(cs.opacity) / 255.0);
            }
        }
    }
}

/// `v` escaped for a double-quoted XML attribute.
fn escape(v: &str) -> String {
    let mut s = String::with_capacity(v.len());
    for ch in v.chars() {
        match ch {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' => s.push_str("&quot;"),
            c => s.push(c),
        }
    }
    s
}
