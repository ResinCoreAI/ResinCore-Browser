//! Hit testing on the fragment tree (design §8): the topmost fragment under a point in paint
//! order, respecting `overflow` clips, through the band index of `index.rs`; text positions
//! inside text fragments on layout cluster boundaries.

use resincore_common::atoms;
use resincore_dom::{NodeId, NodeKind};
use resincore_ipc::types::CursorKind;
use resincore_layout::{FragmentKind, PX};

use super::index::{LayoutIndex, TextFrag, contains};
use crate::output::HitResult;
use crate::page::Page;

/// What is under a document point.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Hit {
    /// DOM node: the text node of a text fragment, else the element of the box (or of its
    /// nearest ancestor box with a node).
    pub node: Option<NodeId>,
    /// Text position when the point is over text.
    pub text: Option<(NodeId, u32)>,
}

/// Allowed caret / selection positions in `text`: grapheme cluster boundaries, except that
/// inside Thai runs only Thai Character Cluster boundaries count (the clusters layout shapes
/// as one unit), so a position never separates a vowel or tone mark from its consonant.
/// Sorted, starting with 0 and ending with `text.len()`.
pub(crate) fn cluster_bounds(text: &str) -> Vec<u32> {
    let mut g = Vec::new();
    resincore_text::grapheme_boundaries(text, &mut g);
    let mut t = Vec::new();
    resincore_text::thai_clusters(text, &mut t);
    let mut out = Vec::with_capacity(g.len() + 1);
    out.push(0);
    if t.is_empty() {
        out.extend(g);
        return out;
    }
    // Thai runs: [start, end) pairs recovered from the run boundaries in `t` (a run's start
    // and end are both listed; a boundary inside a run is a cluster boundary).
    let inside_thai = |b: u32| -> bool {
        let c = text.get(..b as usize).and_then(|s| s.chars().next_back());
        let d = text.get(b as usize..).and_then(|s| s.chars().next());
        // Thai SA characters, the characters of `thai_clusters` runs.
        let thai = |c: Option<char>| {
            c.is_some_and(|c| matches!(c, '\u{0E01}'..='\u{0E3A}' | '\u{0E40}'..='\u{0E4E}'))
        };
        thai(c) && thai(d)
    };
    for b in g {
        if !inside_thai(b) || t.binary_search(&b).is_ok() {
            out.push(b);
        }
    }
    out.dedup();
    out
}

/// Caret stops of a text fragment: `(DOM offset, x)` pairs in increasing order, on allowed
/// positions only. `text` is the node's data.
pub(crate) fn stops(page: &Page, tf: &TextFrag, text: &str) -> Vec<(u32, i32)> {
    stops_with(page, tf, text, &cluster_bounds(text))
}

/// [`stops`] with the node's [`cluster_bounds`] already computed.
pub(crate) fn stops_with(
    page: &Page,
    tf: &TextFrag,
    text: &str,
    bounds: &[u32],
) -> Vec<(u32, i32)> {
    let Some(f) = page.tree.tree().fragments.get(tf.frag as usize) else {
        return Vec::new();
    };
    let FragmentKind::Text { run, .. } = &f.kind else {
        return Vec::new();
    };
    let next_bound = |after: u32| -> u32 {
        let i = bounds.partition_point(|&b| b <= after);
        bounds.get(i).copied().unwrap_or(text.len() as u32)
    };
    // Glyph clusters: (start offset, x0, x1).
    let mut clusters: Vec<(u32, i32, i32)> = Vec::new();
    let mut x = i64::from(tf.x);
    for (i, &c) in run.clusters.iter().enumerate() {
        let adv = i64::from(run.advances.get(i).copied().unwrap_or(0));
        let x0 = x as i32;
        x += adv;
        let x1 = x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        match clusters.last_mut() {
            Some(last) if last.0 == c => last.2 = x1,
            _ => clusters.push((c, x0, x1)),
        }
    }
    let mut out = Vec::new();
    for (k, &(c, x0, x1)) in clusters.iter().enumerate() {
        let end = match clusters.get(k + 1) {
            Some(n) if n.0 > c => n.0,
            _ => next_bound(c),
        };
        let lo = bounds.partition_point(|&b| b < c);
        let hi = bounds.partition_point(|&b| b < end);
        let inner: Vec<u32> = bounds
            .get(lo..hi)
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(|&b| b > c)
            .collect();
        // A glyph cluster that starts inside a grapheme or Thai cluster gives no stop.
        if bounds.binary_search(&c).is_ok() {
            out.push((c, x0));
        }
        let m = inner.len() as i64 + 1;
        for (j, &b) in inner.iter().enumerate() {
            let xi = i64::from(x0) + (i64::from(x1) - i64::from(x0)) * (j as i64 + 1) / m;
            out.push((b, xi as i32));
        }
        if k + 1 == clusters.len() {
            out.push((end, x1));
        }
    }
    out.dedup_by_key(|s| s.0);
    out
}

/// The stop nearest to `x`.
pub(crate) fn offset_at_x(stops: &[(u32, i32)], x: i32) -> Option<u32> {
    stops
        .iter()
        .min_by_key(|&&(_, sx)| (i64::from(sx) - i64::from(x)).abs())
        .map(|s| s.0)
}

/// x of DOM offset `off` (the last stop at or before it).
pub(crate) fn x_at_offset(stops: &[(u32, i32)], off: u32) -> Option<i32> {
    let i = stops.partition_point(|s| s.0 <= off);
    stops.get(i.checked_sub(1)?).map(|s| s.1)
}

impl Page {
    /// Run `f` with an index of the current layout (the cached one when fresh).
    pub(crate) fn with_index<R>(&self, f: impl FnOnce(&LayoutIndex) -> R) -> R {
        if self.interact.layout.key == Some(self.layout_key()) {
            f(&self.interact.layout)
        } else {
            let idx =
                LayoutIndex::build(self.tree.tree(), &self.fonts, &self.doc, self.layout_key());
            f(&idx)
        }
    }

    /// Topmost fragment at document point (`x`, `y`), 1/64 px.
    pub(crate) fn hit_at(&self, x: i32, y: i32) -> Hit {
        self.with_index(|idx| {
            let tree = self.tree.tree();
            let mut best: Option<(u32, u32)> = None; // (rank, fragment)
            for &i in idx.band(y) {
                let Some(r) = idx.rect_of(tree, i) else {
                    continue;
                };
                if !contains(&r, x, y) {
                    continue;
                }
                if let Some(Some(c)) = idx.clip.get(i as usize) {
                    if !contains(c, x, y) {
                        continue;
                    }
                }
                let rank = idx.order.get(i as usize).copied().unwrap_or(0);
                if rank != u32::MAX && best.is_none_or(|b| rank > b.0) {
                    best = Some((rank, i));
                }
            }
            let Some((_, frag)) = best else {
                return Hit::default();
            };
            let mut hit = Hit::default();
            if let Some(&k) = idx.frag_text.get(&frag) {
                if let Some(tf) = idx.text(k) {
                    hit.node = Some(tf.node);
                    let data = self.doc.get(tf.node).and_then(|n| n.text()).unwrap_or("");
                    let st = stops(self, tf, data);
                    hit.text = offset_at_x(&st, x).map(|o| (tf.node, o));
                    return hit;
                }
            }
            // A box: its node, or the nearest ancestor fragment's.
            let mut cur = frag;
            for _ in 0..4096 {
                if let Some(n) = tree.fragments.get(cur as usize).and_then(|f| f.node) {
                    hit.node = Some(n);
                    break;
                }
                match idx.parent.get(cur as usize) {
                    Some(&p) if p != u32::MAX => cur = p,
                    _ => break,
                }
            }
            hit
        })
    }

    /// The text position nearest to document point (`x`, `y`) (for drag selection): the
    /// text fragment closest vertically, then horizontally.
    pub(crate) fn text_position_near(&self, x: i32, y: i32) -> Option<(NodeId, u32)> {
        self.with_index(|idx| {
            let score = |t: &TextFrag| {
                let dv = if y < t.top {
                    i64::from(t.top) - i64::from(y)
                } else if y >= t.bottom {
                    i64::from(y) - i64::from(t.bottom) + 1
                } else {
                    0
                };
                let right = i64::from(t.x) + i64::from(t.width);
                let dh = if i64::from(x) < i64::from(t.x) {
                    i64::from(t.x) - i64::from(x)
                } else if i64::from(x) > right {
                    i64::from(x) - right
                } else {
                    0
                };
                (dv, dh)
            };
            let tf = idx.texts.iter().min_by_key(|t| score(t))?;
            let data = self.doc.get(tf.node).and_then(|n| n.text()).unwrap_or("");
            let st = stops(self, tf, data);
            offset_at_x(&st, x).map(|o| (tf.node, o))
        })
    }

    /// The link (`<a href>` / `<area href>`) at or above `node`: the element and its resolved
    /// URL.
    pub(crate) fn link_of(&self, node: NodeId) -> Option<(NodeId, String)> {
        super::ancestors(&self.doc, node).find_map(|n| {
            let is_link =
                n.kind() == NodeKind::Element && (n.is_html(atoms::A) || n.is_html(atoms::AREA));
            let href = n.attr(atoms::HREF).filter(|_| is_link)?;
            Some((n.id(), self.resolve_url(href)?))
        })
    }

    /// Cursor for a hit.
    pub(crate) fn cursor_for(&self, hit: &Hit, link: bool) -> CursorKind {
        if link {
            return CursorKind::Pointer;
        }
        if hit.text.is_some() {
            return CursorKind::Text;
        }
        match hit.node {
            Some(n) if super::forms::is_text_control(&self.doc, n) => CursorKind::Text,
            _ => CursorKind::Default,
        }
    }

    /// What is under viewport point (`x`, `y`) in CSS px at root scroll `scroll_y`.
    pub fn hit_test(&self, x: i32, y: i32, scroll_y: i32) -> HitResult {
        let dx = x.saturating_mul(PX);
        let dy = y.saturating_add(scroll_y).saturating_mul(PX);
        let hit = self.hit_at(dx, dy);
        let link = hit.node.and_then(|n| self.link_of(n));
        HitResult {
            node: hit.node.map(|n| n.index()),
            text_offset: hit.text.map(|t| t.1 as usize),
            cursor: self.cursor_for(&hit, link.is_some()),
            link: link.map(|l| l.1),
        }
    }
}
