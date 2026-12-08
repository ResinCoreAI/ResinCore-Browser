//! Web fonts of a page (`@font-face`, ADR 0027): which faces to load, their requests through
//! the page's resource loader, decoding and the page's font byte budget.
//!
//! Flow:
//! 1. While the page's style sheets are parsed, every `@font-face` rule is kept with the
//!    `href` of the sheet it came from (its `url()`s resolve against that sheet).
//! 2. [`Page::pending_resources`] (once per page) looks at the text of the styled document:
//!    for every (font-family list, weight, style) that has text, the faces of each named family
//!    are grouped by `unicode-range`; of every group whose range covers some of that text, the
//!    face CSS Fonts 4 §5.2 matching prefers for the weight and style is requested. Its first
//!    `url()` source in a format ResinCore decodes is asked for (`ResourceKind::Font`); a
//!    failed source moves on to the next one.
//! 3. [`Page::resource_arrived`] decodes the bytes (WOFF2, WOFF or plain TrueType/OpenType,
//!    `resincore_text::Font::from_web_font`) within [`MAX_PAGE_FONT_BYTES`], adds the face
//!    to the page's own font set and lays the page out again (all text is shaped again).
//!
//! `font-display` acts as `swap` for every value: text is drawn with the fallback font until
//! the face arrives, and a face that fails keeps the fallback. Nothing ever blocks rendering.
//! `local()` sources are skipped (no system fonts are looked up). The faces live in the page's
//! font set, so they are dropped with the page.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use resincore_css::fontface::{FontFaceRule, FontFaceSource, FontFaceStyle};
use resincore_css::{FontFamily, FontStyle};
use resincore_dom::NodeKind;
use resincore_ipc::renderer::ResourceError;
use resincore_ipc::types::{ReqId, ResourceKind};
use resincore_text::{FaceDescriptor, Font, FontLimits};
use resincore_url::Url;

use crate::output::PageOutput;
use crate::page::{Page, PxRect};

/// Most `@font-face` rules one page keeps.
pub const MAX_FACES: usize = 1024;
/// Most web font faces one page requests.
pub const MAX_FONT_REQUESTS: usize = 64;
/// Most bytes of decoded web fonts (sfnt data) one page keeps.
pub const MAX_PAGE_FONT_BYTES: usize = 32 << 20;
/// Largest font file accepted from the host (bytes).
pub const MAX_ENCODED_FONT_BYTES: usize = 16 << 20;
/// Distinct characters looked at per (family, weight, style) when matching `unicode-range`.
const MAX_CHARS_PER_STYLE: usize = 4096;
/// `@font-face` rules of one family looked at.
const MAX_FACES_PER_FAMILY: usize = 256;
/// Face checks of the matching (characters × faces), to bound hostile style sheets.
const MAX_MATCH_WORK: usize = 4 << 20;
/// Text nodes looked at.
const MAX_TEXT_NODES: usize = 1 << 20;
/// Longest URL requested (the IPC limit).
const MAX_URL: usize = resincore_ipc::renderer::MAX_URL;
/// Font request ids start here, apart from image request ids.
const REQ_BASE: u32 = 0x4000_0000;

/// One `@font-face` rule and the sheet it came from.
#[derive(Debug)]
struct Face {
    rule: FontFaceRule,
    /// `href` of the `<link>` sheet as written; `None` for `<style>`.
    sheet: Option<Box<str>>,
}

/// Where a requested face is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Pending,
    Requested,
    Loaded,
    Failed,
}

#[derive(Debug)]
struct Load {
    face: usize,
    /// Resolved `url()` sources in order.
    urls: Vec<String>,
    /// The source being tried.
    next: usize,
    req: ReqId,
    status: Status,
}

/// `@font-face` rules and web font loads of one page.
#[derive(Debug, Default)]
pub struct WebFontState {
    faces: Vec<Face>,
    scanned: bool,
    loads: Vec<Load>,
    next_req: u32,
    bytes: usize,
}

impl WebFontState {
    /// Keeps the `@font-face` rules of a style sheet (`sheet`: its `href` as written).
    pub(crate) fn add_faces(&mut self, sheet: Option<&str>, rules: &[FontFaceRule]) {
        for rule in rules {
            if self.faces.len() >= MAX_FACES {
                return;
            }
            self.faces.push(Face {
                rule: rule.clone(),
                sheet: sheet.map(Box::from),
            });
        }
    }

    /// `@font-face` rules kept.
    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    /// Faces decoded and added to the page's font set.
    pub fn loaded(&self) -> usize {
        self.loads
            .iter()
            .filter(|l| l.status == Status::Loaded)
            .count()
    }

    /// Requests not yet answered.
    pub fn outstanding(&self) -> usize {
        self.loads
            .iter()
            .filter(|l| matches!(l.status, Status::Pending | Status::Requested))
            .count()
    }

    /// Decoded web font bytes held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn new_req(&mut self) -> ReqId {
        self.next_req = self.next_req.wrapping_add(1) % REQ_BASE;
        ReqId(REQ_BASE | self.next_req)
    }

    fn take_requests(&mut self) -> Vec<PageOutput> {
        let mut out = Vec::new();
        for l in &mut self.loads {
            if l.status == Status::Pending {
                l.status = Status::Requested;
                out.push(PageOutput::RequestResource {
                    req: l.req,
                    url: l.urls[l.next].clone(),
                    kind: ResourceKind::Font,
                });
            }
        }
        out
    }
}

/// (family list, weight, italic) of styled text.
type StyleKey = (usize, u16, bool);

/// Text seen with one font style.
struct Used {
    families: Arc<[FontFamily]>,
    weight: u16,
    italic: bool,
    chars: HashSet<u32>,
}

/// How far a face's weight range is from the wanted weight (CSS Fonts 4 §5.2 step 4,
/// `font-weight`); smaller is better.
fn weight_score(want: u16, (lo, hi): (u16, u16)) -> (u8, u16) {
    if (lo..=hi).contains(&want) {
        (0, 0)
    } else if want < 400 {
        if hi < want {
            (1, want - hi)
        } else {
            (2, lo - want)
        }
    } else if want > 500 {
        if lo > want {
            (1, lo - want)
        } else {
            (2, want - hi)
        }
    } else if lo > want && lo <= 500 {
        (1, lo - want)
    } else if hi < want {
        (2, want - hi)
    } else {
        (3, lo - want)
    }
}

/// How well a face's style fits (CSS Fonts 4 §5.2, `font-style`); smaller is better.
fn style_score(italic: bool, style: FontFaceStyle) -> u8 {
    match (italic, style) {
        (true, FontFaceStyle::Italic) | (false, FontFaceStyle::Normal) => 0,
        (_, FontFaceStyle::Oblique) => 1,
        _ => 2,
    }
}

impl Page {
    /// The page's `@font-face` state.
    pub fn web_fonts(&self) -> &WebFontState {
        &self.webfonts
    }

    /// Finds the faces the document's text needs and creates their loads (once).
    fn scan_web_fonts(&mut self) {
        if self.webfonts.scanned {
            return;
        }
        self.webfonts.scanned = true;
        if self.webfonts.faces.is_empty() {
            return;
        }
        let families: HashSet<String> = self
            .webfonts
            .faces
            .iter()
            .map(|f| f.rule.family.to_ascii_lowercase())
            .collect();
        // Text per font style.
        let mut used: HashMap<StyleKey, Used> = HashMap::new();
        let Some(root) = self.doc.get(self.doc.root()) else {
            return;
        };
        let mut seen = 0usize;
        for node in root.descendants() {
            if node.kind() != NodeKind::Text {
                continue;
            }
            seen += 1;
            if seen > MAX_TEXT_NODES {
                break;
            }
            let Some(text) = node.text() else {
                continue;
            };
            if text.trim().is_empty() {
                continue;
            }
            let Some(style) = self.styles.get(node.id()) else {
                continue;
            };
            if !style.font_family.iter().any(
                |f| matches!(f, FontFamily::Named(n) if families.contains(&n.to_ascii_lowercase())),
            ) {
                continue;
            }
            let italic = style.font_style != FontStyle::Normal;
            let key = (
                Arc::as_ptr(&style.font_family).cast::<u8>() as usize,
                style.font_weight,
                italic,
            );
            let u = used.entry(key).or_insert_with(|| Used {
                families: style.font_family.clone(),
                weight: style.font_weight,
                italic,
                chars: HashSet::new(),
            });
            for c in text.chars() {
                if u.chars.len() >= MAX_CHARS_PER_STYLE {
                    break;
                }
                if !c.is_whitespace() {
                    u.chars.insert(u32::from(c));
                }
            }
        }
        let base = self.images.base(&self.doc);
        let mut wanted: Vec<usize> = Vec::new();
        let mut work = 0usize;
        for u in used.values() {
            // The faces of each named family of the list, in list order.
            let lists: Vec<Vec<usize>> = u
                .families
                .iter()
                .filter_map(|f| match f {
                    FontFamily::Named(name) => Some(
                        (0..self.webfonts.faces.len())
                            .filter(|&i| {
                                self.webfonts.faces[i]
                                    .rule
                                    .family
                                    .eq_ignore_ascii_case(name)
                            })
                            .take(MAX_FACES_PER_FAMILY)
                            .collect::<Vec<usize>>(),
                    ),
                    _ => None,
                })
                .filter(|l| !l.is_empty())
                .collect();
            let score = |j: usize| {
                let r = &self.webfonts.faces[j].rule;
                (
                    style_score(u.italic, r.style),
                    weight_score(u.weight, r.weight),
                )
            };
            // CSS Fonts 4 §5.2 per character: the first family with a face whose
            // `unicode-range` covers it; of those faces the best style, then the best weight;
            // later rules win ties.
            for &c in &u.chars {
                for faces in &lists {
                    if work > MAX_MATCH_WORK {
                        break;
                    }
                    work += faces.len();
                    let best = faces
                        .iter()
                        .copied()
                        .filter(|&i| self.webfonts.faces[i].rule.covers(c))
                        .min_by(|&a, &b| score(a).cmp(&score(b)).then(b.cmp(&a)));
                    if let Some(i) = best {
                        if !wanted.contains(&i) {
                            wanted.push(i);
                        }
                        break;
                    }
                }
            }
        }
        // Deterministic request order: style sheet order.
        wanted.sort_unstable();
        for i in wanted {
            if self.webfonts.loads.len() >= MAX_FONT_REQUESTS {
                break;
            }
            let face = &self.webfonts.faces[i];
            let sheet_base = match (&face.sheet, &base) {
                (Some(h), Some(b)) => b.join(h).ok(),
                (Some(h), None) => Url::parse(h).ok(),
                (None, b) => b.clone(),
            };
            let urls: Vec<String> = face
                .rule
                .sources
                .iter()
                .filter_map(|s| match s {
                    FontFaceSource::Url { url, format }
                        if FontFaceRule::format_supported(format.as_deref()) =>
                    {
                        let u = match &sheet_base {
                            Some(b) => b.join(url),
                            None => Url::parse(url),
                        }
                        .ok()?;
                        let u = u.as_str_without_fragment().to_owned();
                        (matches!(
                            u.split(':').next(),
                            Some("http" | "https" | "file" | "data")
                        ) && u.len() <= MAX_URL)
                            .then_some(u)
                    }
                    _ => None,
                })
                .collect();
            if urls.is_empty() {
                continue;
            }
            let req = self.webfonts.new_req();
            self.webfonts.loads.push(Load {
                face: i,
                urls,
                next: 0,
                req,
                status: Status::Pending,
            });
        }
    }

    /// Font requests not yet handed out (for [`Page::pending_resources`]).
    pub(crate) fn web_font_requests(&mut self) -> Vec<PageOutput> {
        self.scan_web_fonts();
        self.webfonts.take_requests()
    }

    /// Handles a font delivery: `None` if `req` is not a font request of this page.
    pub(crate) fn web_font_arrived(
        &mut self,
        req: ReqId,
        result: Result<&[u8], ResourceError>,
    ) -> Option<Vec<PageOutput>> {
        let li = self.webfonts.loads.iter().position(|l| l.req == req)?;
        if self.webfonts.loads[li].status != Status::Requested {
            return Some(Vec::new());
        }
        let face = self.webfonts.loads[li].face;
        let room = MAX_PAGE_FONT_BYTES.saturating_sub(self.webfonts.bytes);
        let font = match result {
            Ok(b) if b.len() <= MAX_ENCODED_FONT_BYTES => {
                let limits = FontLimits {
                    max_file_bytes: room.min(FontLimits::default().max_file_bytes),
                    ..FontLimits::default()
                };
                Font::from_web_font(b, &limits).ok()
            }
            _ => None,
        };
        let Some(font) = font else {
            // Try the next source, if any.
            let l = &self.webfonts.loads[li];
            if l.next + 1 < l.urls.len() {
                let req = self.webfonts.new_req();
                let l = &mut self.webfonts.loads[li];
                l.next += 1;
                l.status = Status::Pending;
                l.req = req;
                return Some(self.webfonts.take_requests());
            }
            self.webfonts.loads[li].status = Status::Failed;
            return Some(Vec::new());
        };
        let size = font.byte_len();
        let rule = &self.webfonts.faces[face].rule;
        let desc = FaceDescriptor {
            family: rule.family.clone(),
            weight: rule.weight,
            italic: rule.style != FontFaceStyle::Normal,
            unicode_range: rule.unicode_range.clone(),
        };
        if size > room
            || Arc::make_mut(&mut self.fonts)
                .add_web_face(font, &desc)
                .is_none()
        {
            self.webfonts.loads[li].status = Status::Failed;
            return Some(Vec::new());
        }
        self.webfonts.bytes += size;
        self.webfonts.loads[li].status = Status::Loaded;
        // The new face changes shaping everywhere its family is used: shape all text again
        // and lay the page out from scratch (geometry reuse would keep old widths).
        self.shapes.clear();
        let reuse = self.reuse;
        self.reuse = false;
        self.rebuild_layout();
        self.set_incremental_layout(reuse);
        Some(vec![PageOutput::Redraw(PxRect::new(
            0,
            0,
            self.viewport.width,
            self.viewport.height,
        ))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weight_matching_follows_css_fonts() {
        // Wanted 400: 400 in range, then 500, then lighter, then heavier.
        let mut faces = [(700, 700), (300, 300), (500, 500), (400, 400)];
        faces.sort_by_key(|&f| weight_score(400, f));
        assert_eq!(faces, [(400, 400), (500, 500), (300, 300), (700, 700)]);
        // Wanted 700: heavier first, then lighter.
        let mut faces = [(300, 300), (900, 900), (600, 600)];
        faces.sort_by_key(|&f| weight_score(700, f));
        assert_eq!(faces, [(900, 900), (600, 600), (300, 300)]);
        // Wanted 300: lighter first, then heavier.
        let mut faces = [(400, 400), (100, 100), (200, 200)];
        faces.sort_by_key(|&f| weight_score(300, f));
        assert_eq!(faces, [(200, 200), (100, 100), (400, 400)]);
        // Ranges (variable fonts) match anything inside.
        assert_eq!(weight_score(650, (100, 900)), (0, 0));
    }

    #[test]
    fn style_matching() {
        assert!(
            style_score(true, FontFaceStyle::Italic) < style_score(true, FontFaceStyle::Oblique)
        );
        assert!(
            style_score(true, FontFaceStyle::Oblique) < style_score(true, FontFaceStyle::Normal)
        );
        assert!(
            style_score(false, FontFaceStyle::Normal) < style_score(false, FontFaceStyle::Oblique)
        );
        assert!(
            style_score(false, FontFaceStyle::Oblique) < style_score(false, FontFaceStyle::Italic)
        );
    }
}
