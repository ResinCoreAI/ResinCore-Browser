//! Images of a page (phase-3 design §7, WP-IM): request `<img>` sources, decode them, answer
//! layout's `ReplacedSource` with intrinsic sizes, give the rasterizer the bitmaps.
//!
//! Flow:
//! 1. The host sets the document URL ([`Page::set_image_base_url`]); `<base href>` is applied
//!    on top of it. Without a URL only absolute `src` values are requested.
//! 2. [`Page::pending_resources`] walks the document once (tree order, iteratively, at most
//!    [`MAX_IMG_ELEMENTS`] `<img>` elements), picks each `<img>`'s source from `srcset` /
//!    `sizes` / `src` ([`select_source`]), and returns one `RequestResource` per distinct
//!    URL (at most [`MAX_IMAGES`]); `<img>` elements with the same URL share one image.
//! 3. [`Page::resource_arrived`] probes and decodes the bytes with the design §7 limits
//!    (`resincore_image::decode`) and asks for a repaint. A failed or over-limit image keeps no
//!    bitmap (the page shows the alt text / placeholder).
//! 4. Layout asks [`ImageState`] for intrinsic sizes through `resincore_layout::ReplacedSource`;
//!    paint emits `Item::Image { image: key, .. }` with [`ImageState::image_key`]; the
//!    rasterizer reads the pixels through `resincore_gfx::ImageSource`.
//!
//! Not done here yet (see the WP-IM report): decoding at display size and dropping bitmaps far
//! outside the viewport (design §7 "lazy") need the box positions WP-L1 provides; until then
//! images are decoded at their natural size on arrival, within [`MAX_PAGE_DECODED_BYTES`].

use std::collections::HashMap;

use resincore_common::atoms;
use resincore_css::Styles;
use resincore_css::decor::Gradient;
use resincore_dom::{Document, NodeId};
use resincore_image::{Bitmap, Limits};
use resincore_ipc::renderer::ResourceError;
use resincore_ipc::types::{ReqId, ResourceKind};
use resincore_layout::{FragmentKind, FragmentTree, PX, ReplacedContent, ReplacedSource};
use resincore_paint::{Item, Rect};
use resincore_url::Url;

use crate::output::PageOutput;
use crate::page::{Page, PxRect};

/// Distinct image URLs one page requests.
pub const MAX_IMAGES: usize = 1024;
/// `<img>` elements one page tracks.
pub const MAX_IMG_ELEMENTS: usize = 16_384;
/// Largest encoded image accepted from the host (bytes).
pub const MAX_ENCODED_BYTES: usize = 64 << 20;
/// Most decoded pixel bytes one page keeps. Until lazy decoding lands (design §7: 6 MB per
/// tab with viewport-based eviction) this is the only page-level budget.
pub const MAX_PAGE_DECODED_BYTES: usize = 256 << 20;
/// Elements whose computed style is looked at for `url()` backgrounds.
pub const MAX_STYLED_ELEMENTS: usize = 200_000;
/// Longest URL requested (the IPC limit, `resincore_ipc::renderer::MAX_URL`).
const MAX_URL: usize = resincore_ipc::renderer::MAX_URL;

/// Where an image is in its life.
#[derive(Debug)]
enum Status {
    /// Not yet handed to the host.
    Pending,
    /// Requested; waiting for `resource_arrived`.
    Requested,
    /// Decoded.
    Ready(Bitmap),
    /// The host failed to deliver it, or it could not be decoded or kept. `natural` may still
    /// be known (decoded headers, bitmap over the page budget).
    Failed,
}

#[derive(Debug)]
struct Entry {
    url: String,
    req: ReqId,
    status: Status,
    /// Displayed size in image pixels (after EXIF orientation), once the headers are read.
    natural: Option<(u32, u32)>,
}

/// Image requests and decoded bitmaps of one page.
#[derive(Debug, Default)]
pub struct ImageState {
    /// Document URL as the host set it.
    document_url: Option<Url>,
    /// The document has been walked for `<img>` with the current URL.
    scanned: bool,
    /// One entry per distinct URL; the index is the image key of `Item::Image`.
    entries: Vec<Entry>,
    by_url: HashMap<String, u32>,
    by_node: HashMap<NodeId, u32>,
    /// Pixel density of the source an `<img>` chose from its `srcset` (HTML §4.8.4.3), when
    /// not 1: its natural size is the image's size divided by it.
    densities: HashMap<NodeId, f64>,
    /// `url()` background layers: (element, layer index) → image key.
    by_background: HashMap<(NodeId, usize), u32>,
    by_req: HashMap<ReqId, u32>,
    next_req: u32,
    decoded_bytes: usize,
    /// Inline `<svg>` drawings (image keys from [`crate::inline_svg::KEY_BASE`]).
    pub(crate) inline: crate::inline_svg::InlineSvgs,
}

impl ImageState {
    /// The image key (`Item::Image::image`) of `<img>` element `node`, if it has a bitmap to
    /// draw.
    pub fn image_key(&self, node: NodeId) -> Option<u32> {
        let Some(&key) = self.by_node.get(&node) else {
            return self.inline.image_key(node);
        };
        match self.entries.get(key as usize)?.status {
            Status::Ready(_) => Some(key),
            _ => None,
        }
    }

    /// The image key and natural size of background layer `layer` of element `node`, once
    /// it can be drawn.
    pub fn background(&self, node: NodeId, layer: usize) -> Option<(u32, (u32, u32))> {
        let key = *self.by_background.get(&(node, layer))?;
        let e = self.entries.get(key as usize)?;
        match e.status {
            Status::Ready(_) => Some((key, e.natural?)),
            _ => None,
        }
    }

    /// Displayed size in image pixels of `<img>` element `node`, once its headers are known.
    pub fn intrinsic_size(&self, node: NodeId) -> Option<(u32, u32)> {
        let key = *self.by_node.get(&node)?;
        self.entries.get(key as usize)?.natural
    }

    /// Pixel density of the source `<img>` element `node` uses (1 unless chosen from a
    /// `srcset` with an `x` descriptor other than 1 or a `w` descriptor).
    pub fn density(&self, node: NodeId) -> f64 {
        self.densities.get(&node).copied().unwrap_or(1.0)
    }

    /// Decoded pixel bytes held.
    pub fn decoded_bytes(&self) -> usize {
        self.decoded_bytes
    }

    /// Drop every decoded bitmap (a frozen page, phase-3 design §16.1); returns the bytes freed.
    /// The natural sizes stay, so layout does not move, and each dropped image is asked for
    /// again by the next [`Page::pending_resources`].
    pub(crate) fn drop_decoded(&mut self) -> usize {
        for e in &mut self.entries {
            if matches!(e.status, Status::Ready(_)) {
                e.status = Status::Pending;
            }
        }
        std::mem::take(&mut self.decoded_bytes) + self.inline.drop_decoded()
    }

    /// Requests not yet answered.
    pub fn outstanding(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, Status::Pending | Status::Requested))
            .count()
    }

    /// The base URL for `src`: the first `<base href>` resolved against the document URL.
    pub(crate) fn base(&self, doc: &Document) -> Option<Url> {
        let root = doc.get(doc.root())?;
        let href = root
            .descendants()
            .find(|n| n.is_html(atoms::BASE) && n.attr(atoms::HREF).is_some())
            .and_then(|n| n.attr(atoms::HREF))
            .map(str::trim);
        match (&self.document_url, href) {
            (Some(doc_url), Some(h)) => doc_url.join(h).ok().or_else(|| Some(doc_url.clone())),
            (None, Some(h)) => Url::parse(h).ok(),
            (Some(doc_url), None) => Some(doc_url.clone()),
            (None, None) => None,
        }
    }

    /// Walks `doc` for `<img src>` / `srcset` (chosen for a `viewport` of CSS px at a device
    /// pixel ratio of 1) and `url()` backgrounds (in `styles`) and creates entries for new
    /// URLs.
    fn scan(&mut self, doc: &Document, styles: &Styles, viewport: (f64, f64)) {
        if self.scanned {
            return;
        }
        self.scanned = true;
        let base = self.base(doc);
        let Some(root) = doc.get(doc.root()) else {
            return;
        };
        let mut seen = 0usize;
        // `descendants` walks the tree iteratively (no recursion over input depth).
        for node in root.descendants() {
            if !node.is_html(atoms::IMG) {
                continue;
            }
            seen += 1;
            if seen > MAX_IMG_ELEMENTS {
                break;
            }
            if self.by_node.contains_key(&node.id()) {
                continue;
            }
            let Some((src, density)) = select_source(
                node.attr(atoms::SRC),
                node.attr(atoms::SRCSET),
                node.attr(atoms::SIZES),
                viewport,
            ) else {
                continue;
            };
            let Some(key) = self.entry_for(base.as_ref(), src) else {
                continue;
            };
            self.by_node.insert(node.id(), key);
            if density != 1.0 {
                self.densities.insert(node.id(), density);
            }
        }
        // `url()` background layers of every element's computed style.
        let mut elements = 0usize;
        for node in root.descendants() {
            if node.kind() != resincore_dom::NodeKind::Element {
                continue;
            }
            elements += 1;
            if elements > MAX_STYLED_ELEMENTS {
                break;
            }
            let Some(cs) = styles.get(node.id()) else {
                continue;
            };
            for (layer, g) in cs.background_image.iter().enumerate() {
                let Some(Gradient::Image(bg)) = g else {
                    continue;
                };
                if self.by_background.contains_key(&(node.id(), layer)) {
                    continue;
                }
                if let Some(key) = self.entry_for(base.as_ref(), bg.url.trim_matches(is_html_space))
                {
                    self.by_background.insert((node.id(), layer), key);
                }
            }
        }
    }

    /// The entry for `src` resolved against `base` (created, pending, when new); `None` for
    /// an unusable URL or when [`MAX_IMAGES`] are already tracked.
    fn entry_for(&mut self, base: Option<&Url>, src: &str) -> Option<u32> {
        let url = match base {
            Some(b) => b.join(src),
            None => Url::parse(src),
        }
        .ok()?;
        if !matches!(url.scheme(), "http" | "https" | "file" | "data") {
            return None;
        }
        let url = url.as_str_without_fragment().to_owned();
        if url.len() > MAX_URL {
            return None;
        }
        if let Some(&k) = self.by_url.get(&url) {
            return Some(k);
        }
        if self.entries.len() >= MAX_IMAGES {
            return None;
        }
        let k = self.entries.len() as u32;
        self.next_req = self.next_req.wrapping_add(1);
        let req = ReqId(self.next_req);
        self.entries.push(Entry {
            url: url.clone(),
            req,
            status: Status::Pending,
            natural: None,
        });
        self.by_url.insert(url, k);
        self.by_req.insert(req, k);
        Some(k)
    }

    /// Decodes `bytes` as the image at `url` without a request (the body of an image document,
    /// already fetched as the navigation). `<img>` elements with this source share the entry.
    fn seed(&mut self, url: &str, bytes: &[u8]) {
        let Ok(url) = Url::parse(url) else {
            return;
        };
        let url = url.as_str_without_fragment().to_owned();
        if url.len() > MAX_URL || self.by_url.contains_key(&url) || self.entries.len() >= MAX_IMAGES
        {
            return;
        }
        let key = self.entries.len() as u32;
        self.next_req = self.next_req.wrapping_add(1);
        let req = ReqId(self.next_req);
        self.entries.push(Entry {
            url: url.clone(),
            req,
            status: Status::Requested,
            natural: None,
        });
        self.by_url.insert(url, key);
        self.by_req.insert(req, key);
        self.arrived(req, Ok(bytes));
    }

    /// `RequestResource` for every entry not yet requested.
    fn take_requests(&mut self) -> Vec<PageOutput> {
        let mut out = Vec::new();
        for e in &mut self.entries {
            if matches!(e.status, Status::Pending) {
                e.status = Status::Requested;
                out.push(PageOutput::RequestResource {
                    req: e.req,
                    url: e.url.clone(),
                    kind: ResourceKind::Image,
                });
            }
        }
        out
    }

    /// Handles a delivery; `true` if something visible changed.
    fn arrived(&mut self, req: ReqId, result: Result<&[u8], ResourceError>) -> bool {
        let Some(&key) = self.by_req.get(&req) else {
            return false;
        };
        let Some(entry) = self.entries.get_mut(key as usize) else {
            return false;
        };
        if !matches!(entry.status, Status::Requested) {
            // Duplicate or unsolicited answer: ignore.
            return false;
        }
        let bytes = match result {
            Ok(b) if b.len() <= MAX_ENCODED_BYTES => b,
            _ => {
                entry.status = Status::Failed;
                return false;
            }
        };
        if resincore_svg::sniff(bytes) {
            let (natural, bitmap) = decode_svg(bytes);
            entry.natural = natural;
            match bitmap {
                Some(b) if self.decoded_bytes + b.byte_len() <= MAX_PAGE_DECODED_BYTES => {
                    self.decoded_bytes += b.byte_len();
                    entry.status = Status::Ready(b);
                }
                _ => entry.status = Status::Failed,
            }
            return true;
        }
        entry.natural = resincore_image::probe(bytes)
            .ok()
            .map(|info| (info.width, info.height));
        match resincore_image::decode(bytes, None, &Limits::default()) {
            Ok(bitmap) if self.decoded_bytes + bitmap.byte_len() <= MAX_PAGE_DECODED_BYTES => {
                // The bitmap's size is the authority for what is drawn.
                entry.natural = Some((bitmap.width, bitmap.height));
                self.decoded_bytes += bitmap.byte_len();
                entry.status = Status::Ready(bitmap);
            }
            _ => entry.status = Status::Failed,
        }
        true
    }

    /// `Item::Image` for every `<img>` box of `tree` that has a bitmap, at the box's content
    /// edge (border box minus borders; padding is not known to the fragment tree), shifted up
    /// by `shift` (1/64 px) like `build_display_list`'s scroll.
    ///
    /// Test path until WP-L1 emits `Item::Image` in paint order from the replaced box: items
    /// appended after the page's display list draw on top of everything.
    pub fn display_items(&self, tree: &FragmentTree, shift: i32) -> Vec<Item> {
        let mut out = Vec::new();
        for f in &tree.fragments {
            let (
                Some(node),
                FragmentKind::Box {
                    border_box, border, ..
                },
            ) = (f.node, &f.kind)
            else {
                continue;
            };
            let Some(image) = self.image_key(node) else {
                continue;
            };
            let x = i64::from(border_box.x) + i64::from(border.left.max(0));
            let y = i64::from(border_box.y) + i64::from(border.top.max(0)) - i64::from(shift);
            let w = i64::from(border_box.width)
                - i64::from(border.left.max(0))
                - i64::from(border.right.max(0));
            let h = i64::from(border_box.height)
                - i64::from(border.top.max(0))
                - i64::from(border.bottom.max(0));
            let c = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            let dest = Rect::new(c(x), c(y), c(w), c(h));
            if !dest.is_empty() {
                out.push(Item::Image { image, dest });
            }
        }
        out
    }
}

/// An SVG image: its size in CSS pixels (rounded) and its pixels at that size, scaled down to
/// the SVG limits when larger (layout keeps the CSS size; the bitmap is stretched to it).
fn decode_svg(bytes: &[u8]) -> (Option<(u32, u32)>, Option<Bitmap>) {
    let limits = resincore_svg::Limits::default();
    let Ok(svg) = resincore_svg::Svg::parse(bytes, &limits) else {
        return (None, None);
    };
    let (w, h) = svg.size();
    let round = |v: f64| v.round().clamp(1.0, f64::from(i32::MAX / PX)) as u32;
    let natural = (round(w), round(h));
    let (pw, ph) = svg.pixel_size(&limits);
    let bitmap = svg.render(pw, ph, &limits).ok().map(|img| Bitmap {
        width: img.width,
        height: img.height,
        rgba: img.rgba,
    });
    (Some(natural), bitmap)
}

/// Most `srcset` candidates looked at.
const MAX_SRCSET_CANDIDATES: usize = 64;

/// The source an `<img>` shows and its pixel density (HTML §4.8.4.3 "select an image
/// source", device pixel ratio 1): of the `srcset` candidates (plus `src` as `1x` when no
/// candidate is `1x` and none has a `w` descriptor), the one with the smallest density of at
/// least 1, else the densest. A `w` descriptor gives the density `w / sizes`, `sizes` being
/// the first entry of the `sizes` attribute whose media condition matches `viewport` (CSS
/// px), `100vw` without one. `None` when there is no usable source.
pub(crate) fn select_source<'a>(
    src: Option<&'a str>,
    srcset: Option<&'a str>,
    sizes: Option<&str>,
    viewport: (f64, f64),
) -> Option<(&'a str, f64)> {
    let src = src
        .map(|s| s.trim_matches(is_html_space))
        .filter(|s| !s.is_empty());
    let mut cands: Vec<(&str, f64)> = Vec::new();
    let mut has_w = false;
    if let Some(set) = srcset {
        let mut size = None;
        for (url, desc) in parse_srcset(set).into_iter().take(MAX_SRCSET_CANDIDATES) {
            let density = match desc {
                Descriptor::X(x) => x,
                Descriptor::W(w) => {
                    has_w = true;
                    let s = *size.get_or_insert_with(|| source_size(sizes, viewport));
                    if s <= 0.0 {
                        continue;
                    }
                    w / s
                }
            };
            if density.is_finite() && density > 0.0 {
                cands.push((url, density));
            }
        }
    }
    if let Some(s) = src {
        if !has_w && !cands.iter().any(|&(_, d)| d == 1.0) {
            cands.push((s, 1.0));
        }
    }
    let at_least_1 = cands
        .iter()
        .filter(|&&(_, d)| d >= 1.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .copied();
    at_least_1
        .or_else(|| cands.iter().max_by(|a, b| a.1.total_cmp(&b.1)).copied())
        .or(src.map(|s| (s, 1.0)))
}

/// A `srcset` candidate's descriptor.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Descriptor {
    /// `<n>x` (also the default `1x`).
    X(f64),
    /// `<n>w`.
    W(f64),
}

/// HTML "parse a srcset attribute" (§4.8.4.3.2), keeping the URL and its density or width
/// descriptor; candidates with invalid or conflicting descriptors are dropped.
fn parse_srcset(set: &str) -> Vec<(&str, Descriptor)> {
    let b = set.as_bytes();
    let is_space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | 0x0c | b'\r');
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < b.len() && (is_space(b[i]) || b[i] == b',') {
            i += 1;
        }
        if i >= b.len() || out.len() >= MAX_SRCSET_CANDIDATES {
            return out;
        }
        let start = i;
        while i < b.len() && !is_space(b[i]) {
            i += 1;
        }
        let mut url = &set[start..i];
        let mut descs: Vec<&str> = Vec::new();
        if url.ends_with(',') {
            url = url.trim_end_matches(',');
        } else {
            // Descriptors up to a comma outside parentheses.
            let mut depth = 0u32;
            let mut d0 = None;
            while i < b.len() {
                let c = b[i];
                match c {
                    b'(' => depth += 1,
                    b')' => depth = depth.saturating_sub(1),
                    b',' if depth == 0 => {
                        i += 1;
                        break;
                    }
                    _ => {}
                }
                if is_space(c) && depth == 0 {
                    if let Some(s) = d0.take() {
                        descs.push(&set[s..i]);
                    }
                } else if d0.is_none() {
                    d0 = Some(i);
                }
                i += 1;
            }
            if let Some(s) = d0 {
                let end = if i > 0 && b.get(i - 1) == Some(&b',') {
                    i - 1
                } else {
                    i
                };
                if s < end {
                    descs.push(&set[s..end]);
                }
            }
        }
        if url.is_empty() {
            continue;
        }
        let mut desc = None;
        let mut ok = true;
        for d in descs {
            let (num, unit) = d.split_at(d.len() - 1);
            let v: Option<f64> = num.parse().ok().filter(|v: &f64| v.is_finite());
            match (unit, v, desc) {
                ("w", Some(v), None) if v > 0.0 && v.fract() == 0.0 && !num.contains('.') => {
                    desc = Some(Descriptor::W(v))
                }
                ("x", Some(v), None) if v >= 0.0 => desc = Some(Descriptor::X(v)),
                ("h", _, _) => {}
                _ => ok = false,
            }
        }
        if ok {
            out.push((url, desc.unwrap_or(Descriptor::X(1.0))));
        }
    }
}

/// The source size of `sizes` in CSS px for a `viewport` (HTML "parse a sizes attribute"):
/// the length of the first entry whose media condition matches, `100vw` otherwise.
fn source_size(sizes: Option<&str>, viewport: (f64, f64)) -> f64 {
    let (vw, vh) = viewport;
    for entry in sizes.unwrap_or("").split(',').take(MAX_SRCSET_CANDIDATES) {
        let entry = entry.trim_matches(is_html_space);
        if entry.is_empty() {
            continue;
        }
        // The length is the last component; what is before it is the media condition.
        let (cond, len) = match entry.rfind(|c: char| is_html_space(c) || c == ')') {
            Some(k) => {
                let k = k + entry[k..].chars().next().map_or(1, char::len_utf8);
                (entry[..k].trim_matches(is_html_space), &entry[k..])
            }
            None => ("", entry),
        };
        let Some(px) = size_length(len.trim_matches(is_html_space), vw, vh) else {
            continue;
        };
        if cond.is_empty()
            || resincore_css::media_matches(cond, vw, vh, resincore_css::MediaPrefs::default())
        {
            return px;
        }
    }
    vw
}

/// A `sizes` length in CSS px: `px`, `vw`, `vh`, `vmin`, `vmax`, `em`/`rem` (16 px), or `0`.
fn size_length(t: &str, vw: f64, vh: f64) -> Option<f64> {
    if t == "0" {
        return Some(0.0);
    }
    let split = t.find(|c: char| c.is_ascii_alphabetic())?;
    let (num, unit) = t.split_at(split);
    let v: f64 = num
        .parse()
        .ok()
        .filter(|v: &f64| v.is_finite() && *v >= 0.0)?;
    let k = match unit.to_ascii_lowercase().as_str() {
        "px" => 1.0,
        "vw" => vw / 100.0,
        "vh" => vh / 100.0,
        "vmin" => vw.min(vh) / 100.0,
        "vmax" => vw.max(vh) / 100.0,
        "em" | "rem" => 16.0,
        _ => return None,
    };
    Some(v * k)
}

/// HTML's ASCII whitespace.
fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{c}' | '\r')
}

impl resincore_gfx::ImageSource for ImageState {
    fn image(&self, image: u32) -> Option<resincore_gfx::ImagePixels<'_>> {
        if image >= crate::inline_svg::KEY_BASE {
            let b = self.inline.bitmap(image)?;
            return Some(resincore_gfx::ImagePixels {
                width: b.width,
                height: b.height,
                rgba: &b.rgba,
            });
        }
        match &self.entries.get(image as usize)?.status {
            Status::Ready(b) => Some(resincore_gfx::ImagePixels {
                width: b.width,
                height: b.height,
                rgba: &b.rgba,
            }),
            _ => None,
        }
    }
}

impl ReplacedSource for ImageState {
    /// Intrinsic size (1/64 px, one image pixel = one CSS px) and ratio of a decoded `<img>`;
    /// `None` while unknown, so layout uses the `width`/`height` attributes or the alt text.
    /// A source chosen from `srcset` at density `d` is `1 / d` CSS px per image pixel.
    fn replaced(&self, node: NodeId) -> Option<ReplacedContent> {
        let (w, h) = self.intrinsic_size(node)?;
        let d = self.density(node);
        let px = |v: u32| {
            let v = (f64::from(v) * f64::from(PX) / d).round();
            v.clamp(0.0, f64::from(i32::MAX)) as i32
        };
        Some(ReplacedContent {
            intrinsic: Some((px(w), px(h))),
            ratio: Some((w, h)),
        })
    }
}

impl Page {
    /// Sets the URL `<img src>` is resolved against (the document's final URL, after
    /// redirects). Call before [`Page::pending_resources`]; calling it again re-walks the
    /// document for sources that could not be resolved before.
    pub fn set_image_base_url(&mut self, url: &str) {
        self.images.document_url = Url::parse(url).ok();
        self.images.scanned = false;
    }

    /// Gives the page the image at `url` it would otherwise request (an image document's own
    /// body). Call before [`Page::pending_resources`]. A decode failure leaves the image
    /// failed (the page shows its placeholder), exactly as a fetched `<img>` would; if the
    /// bitmap is dropped later (a frozen page) it is requested again like any other image.
    pub fn provide_image(&mut self, url: &str, bytes: &[u8]) {
        self.images.seed(url, bytes);
    }

    /// The page's images (for layout's `ReplacedSource` and the rasterizer's `ImageSource`).
    pub fn images(&self) -> &ImageState {
        &self.images
    }

    /// Requests for every subresource the page still needs (images, then `@font-face` web
    /// fonts, see [`crate::webfonts`]; style sheets move here when the shell's loader moves behind the browser). Each request is returned
    /// once.
    pub fn pending_resources(&mut self) -> Vec<PageOutput> {
        let viewport = (
            f64::from(self.viewport.width),
            f64::from(self.viewport.height),
        );
        self.images.scan(&self.doc, &self.styles, viewport);
        let mut out = self.images.take_requests();
        out.extend(self.web_font_requests());
        out.extend(self.system_font_requests());
        out
    }

    /// A requested resource arrived (`Ok(bytes)`) or failed. Unknown, duplicate and
    /// unsolicited answers are ignored. Asks for a repaint when an image became drawable or
    /// its size became known.
    pub fn resource_arrived(
        &mut self,
        req: ReqId,
        result: Result<&[u8], ResourceError>,
    ) -> Vec<PageOutput> {
        if let Some(out) = self.web_font_arrived(req, result) {
            return out;
        }
        if let Some(out) = self.system_font_arrived(req, result) {
            return out;
        }
        if self.images.arrived(req, result) {
            vec![PageOutput::Redraw(PxRect::new(
                0,
                0,
                self.viewport.width,
                self.viewport.height,
            ))]
        } else {
            Vec::new()
        }
    }

    /// `Item::Image` for the page's decoded `<img>` boxes, for the display list of
    /// [`Page::display_list`] with the same `scroll_y` and `top` (see
    /// [`ImageState::display_items`]).
    pub fn image_items(&self, scroll_y: i32, top: i32) -> Vec<Item> {
        let shift = (i64::from(scroll_y) - i64::from(top)) * i64::from(PX);
        let shift = shift.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        self.images.display_items(self.tree.tree(), shift)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Viewport;
    use resincore_gfx::{Canvas, ImageSource, Rasterizer};

    /// A 2×2 GIF: red, green / blue, white.
    fn gif_2x2() -> Vec<u8> {
        let mut g = b"GIF89a\x02\x00\x02\x00\x81\x00\x00".to_vec();
        g.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
        g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 2, 0, 2, 0, 0, 2]);
        // LZW (min code 2) of indices 0 1 2 3: clear(4) 0 1 2 3 end(5), 3-bit codes.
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

    fn requests(out: &[PageOutput]) -> Vec<(ReqId, String)> {
        out.iter()
            .filter_map(|o| match o {
                PageOutput::RequestResource { req, url, kind } => {
                    assert_eq!(*kind, ResourceKind::Image);
                    Some((*req, url.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn img_node(page: &Page, nth: usize) -> NodeId {
        let root = page.doc.get(page.doc.root()).unwrap();
        root.descendants()
            .filter(|n| n.is_html(atoms::IMG))
            .nth(nth)
            .unwrap()
            .id()
    }

    #[test]
    fn requests_resolved_deduplicated_once() {
        let html = r#"<base href="/static/"><p>
            <img src="a.gif"> <img src=" a.gif "> <img src="../b.png#frag">
            <img src="https://cdn.example/c.webp"> <img src=""> <img>
            <img src="javascript:alert(1)">"#;
        let mut page = Page::load(html, Viewport::new(200, 100));
        page.set_image_base_url("https://example.org/dir/page.html");
        let out = page.pending_resources();
        let reqs = requests(&out);
        let urls: Vec<&str> = reqs.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://example.org/static/a.gif",
                "https://example.org/b.png",
                "https://cdn.example/c.webp",
            ]
        );
        // Distinct request ids; nothing is requested twice.
        assert_ne!(reqs[0].0, reqs[1].0);
        assert!(page.pending_resources().is_empty());
        assert_eq!(page.images().outstanding(), 3);
    }

    #[test]
    fn svg_images_render_at_their_css_size() {
        let mut page = Page::load(
            r#"<img src="a.svg"><img src="big.svg"><img src="bad.svg">"#,
            Viewport::new(100, 100),
        );
        page.set_image_base_url("http://x.test/");
        let reqs = requests(&page.pending_resources());
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 1" width="4">
            <rect width="1" height="1" fill="red"/></svg>"#;
        page.resource_arrived(reqs[0].0, Ok(svg));
        page.resource_arrived(reqs[1].0, Ok(b"<svg width='100000' height='10'/>"));
        page.resource_arrived(reqs[2].0, Ok(b"<svg><rect"));
        let (n0, n1) = (img_node(&page, 0), img_node(&page, 1));
        assert_eq!(page.images().intrinsic_size(n0), Some((4, 2)));
        let key = page.images().image_key(n0).expect("drawn");
        let px = resincore_gfx::ImageSource::image(page.images(), key).expect("pixels");
        assert_eq!((px.width, px.height), (4, 2));
        assert_eq!(&px.rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&px.rgba[8..12], &[0, 0, 0, 0]);
        // Over the side limit: the CSS size stays, the bitmap is smaller.
        assert_eq!(page.images().intrinsic_size(n1), Some((100_000, 10)));
        let key = page.images().image_key(n1).expect("drawn");
        let px = resincore_gfx::ImageSource::image(page.images(), key).expect("pixels");
        assert_eq!(px.width, 8192);
        // An unclosed document still has a root: it draws (nothing).
        assert!(page.images().image_key(img_node(&page, 2)).is_some());
    }

    #[test]
    fn css_background_images_are_placed_sized_and_tiled() {
        let html = r#"<body style="margin:0">
            <div style="width:30px;height:20px;background:url(a.svg) no-repeat right 2px bottom / 10px 10px"></div>
            <div style="width:12px;height:5px;background-image:url('a.svg');background-size:5px"></div>
            <div style="width:12px;height:5px;background-image:url(a.svg);background-size:5px;background-repeat:no-repeat;background-position:center"></div>"#;
        let mut page = Page::load(html, Viewport::new(40, 40));
        page.set_image_base_url("http://x.test/");
        let reqs = requests(&page.pending_resources());
        assert_eq!(reqs.len(), 1, "one URL, shared by the layers");
        assert_eq!(reqs[0].1, "http://x.test/a.svg");
        let svg = br#"<svg viewBox="0 0 1 1" width="4" height="4"><rect width="1" height="1" fill="red"/></svg>"#;
        page.resource_arrived(reqs[0].0, Ok(svg));
        let mut canvas = Canvas::new(40, 40).unwrap();
        canvas.fill(resincore_gfx::Rgba::WHITE);
        page.paint(0, PxRect::new(0, 0, 40, 40), &mut canvas);
        let red = Some(0xFFFF_0000);
        // First box: one 10×10 tile at x 18..28, y 10..20.
        assert_eq!(canvas.pixel(20, 15), red);
        assert_eq!(canvas.pixel(27, 19), red);
        assert_ne!(canvas.pixel(17, 15), red);
        assert_ne!(canvas.pixel(29, 15), red);
        assert_ne!(canvas.pixel(20, 9), red);
        // Second box (y 20..25): tiles at 0, 5, 10, clipped at 12.
        assert_eq!(canvas.pixel(0, 22), red);
        assert_eq!(canvas.pixel(11, 22), red);
        assert_ne!(canvas.pixel(12, 22), red);
        // Third box (y 25..30): one 5×5 tile centred at x 3.5..8.5.
        assert_ne!(canvas.pixel(1, 27), red);
        assert_eq!(canvas.pixel(5, 27), red);
        assert_ne!(canvas.pixel(10, 27), red);
    }

    #[test]
    fn relative_src_needs_a_base() {
        let mut page = Page::load(
            r#"<img src="a.png"><img src="http://x.test/b.png">"#,
            Viewport::new(100, 100),
        );
        let urls: Vec<String> = requests(&page.pending_resources())
            .into_iter()
            .map(|r| r.1)
            .collect();
        assert_eq!(urls, ["http://x.test/b.png"]);
        page.set_image_base_url("http://x.test/dir/");
        let urls: Vec<String> = requests(&page.pending_resources())
            .into_iter()
            .map(|r| r.1)
            .collect();
        assert_eq!(urls, ["http://x.test/dir/a.png"]);
    }

    #[test]
    fn arrival_decodes_and_feeds_layout_and_raster() {
        let mut page = Page::load(
            r#"<img src="a.gif"><img src="a.gif"><img src="bad.png">"#,
            Viewport::new(100, 100),
        );
        page.set_image_base_url("http://x.test/");
        let reqs = requests(&page.pending_resources());
        assert_eq!(reqs.len(), 2);
        let (n0, n1, n2) = (img_node(&page, 0), img_node(&page, 1), img_node(&page, 2));
        assert_eq!(page.images().replaced(n0), None);

        let out = page.resource_arrived(reqs[0].0, Ok(&gif_2x2()));
        assert_eq!(out, vec![PageOutput::Redraw(PxRect::new(0, 0, 100, 100))]);
        // Both elements share the image.
        let want = ReplacedContent {
            intrinsic: Some((2 * PX, 2 * PX)),
            ratio: Some((2, 2)),
        };
        assert_eq!(page.images().replaced(n0), Some(want));
        assert_eq!(page.images().replaced(n1), Some(want));
        let key = page.images().image_key(n0).unwrap();
        assert_eq!(page.images().image_key(n1), Some(key));
        let px = page.images().image(key).unwrap();
        assert_eq!((px.width, px.height), (2, 2));
        assert_eq!(&px.rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(page.images().decoded_bytes(), 16);

        // Corrupt bytes: no bitmap, no size; the answer is not taken twice.
        let out = page.resource_arrived(reqs[1].0, Ok(b"\x89PNG\r\n\x1a\nnot really"));
        assert!(matches!(out.as_slice(), [PageOutput::Redraw(_)]));
        assert_eq!(page.images().replaced(n2), None);
        assert_eq!(page.images().image_key(n2), None);
        assert!(page.resource_arrived(reqs[1].0, Ok(&gif_2x2())).is_empty());
        // Unknown request ids and failures are ignored.
        assert!(page.resource_arrived(ReqId(999), Ok(&gif_2x2())).is_empty());
        assert_eq!(page.images().outstanding(), 0);
    }

    #[test]
    fn failure_leaves_placeholder() {
        let mut page = Page::load(r#"<img src="http://x.test/a.gif">"#, Viewport::new(50, 50));
        let reqs = requests(&page.pending_resources());
        assert!(
            page.resource_arrived(reqs[0].0, Err(ResourceError::Network))
                .is_empty()
        );
        let n = img_node(&page, 0);
        assert_eq!(page.images().replaced(n), None);
        assert!(page.images().image(0).is_none());
    }

    #[test]
    fn paints_image_items_into_img_boxes() {
        // Until WP-L1 sizes replaced boxes from `ReplacedSource`, the box takes its size from
        // the width/height attributes; the bitmap is scaled into its content box.
        let html = r#"<body style="margin:0"><img src="http://x.test/a.gif" width="20" height="10" style="display:block">"#;
        let mut page = Page::load(html, Viewport::new(40, 30));
        let reqs = requests(&page.pending_resources());
        page.resource_arrived(reqs[0].0, Ok(&gif_2x2()));
        let items = page.image_items(0, 0);
        let [Item::Image { image, dest }] = items.as_slice() else {
            panic!("expected one image item, got {items:?}");
        };
        assert_eq!(Some(*image), page.images().image_key(img_node(&page, 0)));
        assert_eq!(*dest, Rect::new(0, 0, 20 * PX, 10 * PX));
        // Raster the page's list plus the image items.
        let mut list = page.display_list(0, 0);
        list.items.extend(items);
        let mut canvas = Canvas::new(40, 30).unwrap();
        canvas.fill(resincore_gfx::Rgba::WHITE);
        Rasterizer::new().raster_with_images(
            &list,
            &crate::fonts::FontGlyphs(page.fonts()),
            page.images(),
            &mut canvas,
            Rect::new(0, 0, 40 * PX, 30 * PX),
        );
        // Corners of the 20×10 box show the four colours; outside is white.
        assert_eq!(canvas.pixel(0, 0), Some(0xFFFF_0000));
        assert_eq!(canvas.pixel(19, 0), Some(0xFF00_FF00));
        assert_eq!(canvas.pixel(0, 9), Some(0xFF00_00FF));
        assert_eq!(canvas.pixel(19, 9), Some(0xFFFF_FFFF));
        assert_eq!(canvas.pixel(25, 5), Some(0xFFFF_FFFF));
        assert_eq!(canvas.pixel(5, 15), Some(0xFFFF_FFFF));
        // Scrolled by 4 px the image moves up.
        let items = page.image_items(4, 0);
        let [Item::Image { dest, .. }] = items.as_slice() else {
            panic!();
        };
        assert_eq!(dest.y, -4 * PX);
    }

    #[test]
    fn counts_are_bounded() {
        let mut html = String::new();
        for i in 0..(MAX_IMAGES + 10) {
            html.push_str(&format!("<img src=\"http://x.test/{i}.png\">"));
        }
        let mut page = Page::load(&html, Viewport::new(10, 10));
        assert_eq!(page.pending_resources().len(), MAX_IMAGES);
    }
}
