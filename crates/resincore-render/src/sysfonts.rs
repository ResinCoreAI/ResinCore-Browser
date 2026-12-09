//! Platform fallback fonts of a page: characters that no face of the page's font set maps
//! (not the `font-family` list, not a web font, not the embedded faces) are asked of the
//! browser, which answers with a subset of an OS font that has them
//! (`resincore_text::font::fallback`).
//!
//! Flow:
//! 1. [`Page::pending_resources`] looks at the document's text (after the web font
//!    requests). Every character not seen before that no face covers is sorted into a
//!    [`FallbackClass`] (Han by the element's `lang`, else Japanese when the text has Kana,
//!    else Simplified Chinese) and asked for with a `SystemFont` request per class
//!    (`resincore-font:<class>?<code points>`).
//! 2. [`Page::resource_arrived`] parses the answer (a plain TrueType font) within
//!    [`MAX_PAGE_SYSTEM_FONT_BYTES`], adds it with `FontSet::add_fallback_face` and lays the
//!    page out again. A failed request keeps the fallback (`.notdef` boxes).
//!
//! Off by default ([`Page::set_system_fonts`]): gated tests and reftests draw only with the
//! embedded faces, so their output does not depend on the fonts installed.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use resincore_common::atoms;
use resincore_dom::NodeKind;
use resincore_ipc::renderer::ResourceError;
use resincore_ipc::types::{ReqId, ResourceKind};
use resincore_text::font::fallback::{self, FallbackClass, MAX_REQUEST_CHARS};
use resincore_text::{Font, FontLimits, Script};

use crate::output::PageOutput;
use crate::page::{Page, PxRect};

/// Most system font requests one page makes.
pub const MAX_SYSTEM_FONT_REQUESTS: usize = 32;
/// Most bytes of system fallback fonts one page keeps.
pub const MAX_PAGE_SYSTEM_FONT_BYTES: usize = 32 << 20;
/// Largest answer accepted (bytes).
pub const MAX_SYSTEM_FONT_BYTES: usize = 16 << 20;
/// Distinct characters looked at per page.
const MAX_SEEN_CHARS: usize = 1 << 16;
/// Text nodes looked at per scan.
const MAX_TEXT_NODES: usize = 1 << 20;
/// Request ids of system fonts start here, apart from image and web font ids.
const REQ_BASE: u32 = 0x2000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Requested,
    Loaded,
    Failed,
}

#[derive(Debug)]
struct Load {
    req: ReqId,
    url: String,
    status: Status,
}

/// System fallback font requests of one page.
#[derive(Debug, Default)]
pub struct SystemFontState {
    enabled: bool,
    /// Characters already handled (covered, asked for or without a class).
    seen: HashSet<u32>,
    loads: Vec<Load>,
    next_req: u32,
    bytes: usize,
}

impl SystemFontState {
    /// Faces added.
    pub fn loaded(&self) -> usize {
        self.loads
            .iter()
            .filter(|l| l.status == Status::Loaded)
            .count()
    }

    /// Requests made.
    pub fn requested(&self) -> usize {
        self.loads.len()
    }

    fn new_req(&mut self) -> ReqId {
        self.next_req = self.next_req.wrapping_add(1) % REQ_BASE;
        ReqId(REQ_BASE | self.next_req)
    }
}

impl Page {
    /// Ask the browser for platform fallback fonts for characters no face maps (off by
    /// default; see the module docs of [`crate::sysfonts`]).
    pub fn set_system_fonts(&mut self, on: bool) {
        self.sysfonts.enabled = on;
    }

    /// The page's system fallback font state.
    pub fn system_fonts(&self) -> &SystemFontState {
        &self.sysfonts
    }

    /// New `SystemFont` requests for characters of the document no face covers.
    pub(crate) fn system_font_requests(&mut self) -> Vec<PageOutput> {
        if !self.sysfonts.enabled || self.sysfonts.loads.len() >= MAX_SYSTEM_FONT_REQUESTS {
            return Vec::new();
        }
        let mut wanted: BTreeMap<FallbackClass, Vec<char>> = BTreeMap::new();
        let Some(root) = self.doc.get(self.doc.root()) else {
            return Vec::new();
        };
        let fonts = &self.fonts;
        let st = &mut self.sysfonts;
        for (n, node) in root.descendants().enumerate() {
            if n > MAX_TEXT_NODES || st.seen.len() >= MAX_SEEN_CHARS {
                break;
            }
            if node.kind() != NodeKind::Text {
                continue;
            }
            let Some(text) = node.text() else {
                continue;
            };
            let mut new: Vec<char> = Vec::new();
            for c in text.chars() {
                if c.is_whitespace() || c.is_control() || !st.seen.insert(u32::from(c)) {
                    continue;
                }
                // Covered when the per-character fallback (script order, fallback faces,
                // embedded faces) has a face that maps it.
                let covered = fonts
                    .font_for(Script::of_char(c), c)
                    .is_some_and(|id| fonts.covers(id, c));
                if !covered && fallback::char_group(c).is_some() {
                    new.push(c);
                }
            }
            if new.is_empty() {
                continue;
            }
            // The language of the text: the nearest `lang` attribute.
            let mut lang = None;
            let mut at = node.parent();
            while let Some(e) = at {
                if let Some(l) = e.attr(atoms::LANG) {
                    lang = Some(l);
                    break;
                }
                at = e.parent();
            }
            let kana = text
                .chars()
                .any(|c| matches!(fallback::char_group(c), Some(fallback::CharGroup::Kana)));
            for c in new {
                if let Some(class) = FallbackClass::for_char(c, lang, kana) {
                    wanted.entry(class).or_default().push(c);
                }
            }
        }
        let mut out = Vec::new();
        for (class, chars) in wanted {
            for chunk in chars.chunks(MAX_REQUEST_CHARS) {
                if st.loads.len() >= MAX_SYSTEM_FONT_REQUESTS {
                    break;
                }
                let req = st.new_req();
                let url = fallback::request_url(class, chunk);
                st.loads.push(Load {
                    req,
                    url: url.clone(),
                    status: Status::Requested,
                });
                out.push(PageOutput::RequestResource {
                    req,
                    url,
                    kind: ResourceKind::SystemFont,
                });
            }
        }
        out
    }

    /// Handles a system font answer: `None` if `req` is not a system font request.
    pub(crate) fn system_font_arrived(
        &mut self,
        req: ReqId,
        result: Result<&[u8], ResourceError>,
    ) -> Option<Vec<PageOutput>> {
        let li = self.sysfonts.loads.iter().position(|l| l.req == req)?;
        if self.sysfonts.loads[li].status != Status::Requested {
            return Some(Vec::new());
        }
        let room = MAX_PAGE_SYSTEM_FONT_BYTES.saturating_sub(self.sysfonts.bytes);
        let font = match result {
            Ok(b) if b.len() <= MAX_SYSTEM_FONT_BYTES && b.len() <= room => {
                let limits = FontLimits {
                    max_file_bytes: room.min(FontLimits::default().max_file_bytes),
                    ..FontLimits::default()
                };
                Font::parse(Arc::from(b), 0, &limits).ok()
            }
            _ => None,
        };
        // A face that maps none of the asked characters is of no use.
        let asked = fallback::parse_request(&self.sysfonts.loads[li].url)
            .map(|(_, c)| c)
            .unwrap_or_default();
        let Some(font) = font.filter(|f| asked.iter().any(|&c| f.has_glyph(c))) else {
            self.sysfonts.loads[li].status = Status::Failed;
            return Some(Vec::new());
        };
        let size = font.byte_len();
        if Arc::make_mut(&mut self.fonts)
            .add_fallback_face(font)
            .is_none()
        {
            self.sysfonts.loads[li].status = Status::Failed;
            return Some(Vec::new());
        }
        self.sysfonts.bytes += size;
        self.sysfonts.loads[li].status = Status::Loaded;
        // Shape all text again with the new face (as for a web font).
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
