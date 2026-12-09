//! [`FontSet`]: the faces layout may use, `font-family` matching, a fallback order per script and
//! the embedded faces as the last resort.
//!
//! # Face selection (phase-3 design §1, WP-FT)
//!
//! For each character, [`FontSet::select`] tries, in order:
//!
//! 1. the faces [`FontSet::match_families`] found for the computed `font-family` list, in list
//!    order: a named family is matched against each face's family name (`name` ID 16, else 1),
//!    ASCII case-insensitively, and contributes its best weight/style match; a generic family
//!    contributes the faces [`FontSet::set_generic`] gave it, by default the embedded faces
//!    (Noto Sans, then Noto Sans Thai — every generic maps to them: no serif or monospace face
//!    is embedded). Families that match no face are skipped;
//! 2. the per-character fallback ([`FontSet::font_for`]): the script's order, then the
//!    platform fallback faces ([`FontSet::add_fallback_face`], fonts of the OS that the
//!    browser hands over for characters nothing else maps; see [`super::fallback`]), then
//!    the last resort faces.
//!
//! The first face that maps the character wins. A web font face ([`FontSet::add_web_face`]) is
//! matched by its `@font-face` family name and descriptors instead of its own `name` table, and
//! only "maps" the characters of its `unicode-range` ([`FontSet::covers`]); all faces of a
//! family that tie on style and weight are tried (the unicode-range subsets Google Fonts
//! serves), the last defined first (CSS Fonts 4 §5.1, composite faces). If the requested weight or style is not
//! available, the returned [`FontId`] carries synthesis bits ([`FontId::SYNTHETIC_BOLD`],
//! [`FontId::SYNTHETIC_ITALIC`]) above the face index; [`FontSet::get`] ignores them, and the
//! rasterizer emboldens or shears the outline (`resincore-gfx` `glyph.rs`, through
//! `resincore-render`'s `FontGlyphs`).

use super::{Font, FontLimits, embedded_thai_font, embedded_ui_font};
use crate::shape::Script;

/// Index of a face in a [`FontSet`], plus synthesis bits. Layout stores it in text fragments;
/// paint and raster pass it back to look up outlines.
///
/// Bits 0–29 are the face index (below [`MAX_FONTS_IN_SET`]); bit 31 asks for synthetic bold
/// and bit 30 for synthetic italic (oblique). Two ids that differ only in these bits shape and
/// measure the same but draw differently, so caches keyed by the whole id stay correct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontId(pub u32);

impl FontId {
    /// Draw with synthetic bold (emboldened outline).
    pub const SYNTHETIC_BOLD: u32 = 1 << 31;
    /// Draw with synthetic italic (outline sheared by a fixed 1/4).
    pub const SYNTHETIC_ITALIC: u32 = 1 << 30;
    const INDEX_MASK: u32 = (1 << 30) - 1;

    /// The face, without synthesis bits.
    pub fn face(self) -> FontId {
        FontId(self.0 & Self::INDEX_MASK)
    }

    /// True if synthetic bold is requested.
    pub fn synthetic_bold(self) -> bool {
        self.0 & Self::SYNTHETIC_BOLD != 0
    }

    /// True if synthetic italic is requested.
    pub fn synthetic_italic(self) -> bool {
        self.0 & Self::SYNTHETIC_ITALIC != 0
    }

    /// The same face with exactly the given synthesis bits.
    pub fn with_synthesis(self, bold: bool, italic: bool) -> FontId {
        let mut v = self.0 & Self::INDEX_MASK;
        if bold {
            v |= Self::SYNTHETIC_BOLD;
        }
        if italic {
            v |= Self::SYNTHETIC_ITALIC;
        }
        FontId(v)
    }
}

/// Most faces in one set.
pub const MAX_FONTS_IN_SET: usize = 4096;
/// Most families of one `font-family` list that [`FontSet::match_families`] reads.
pub const MAX_FAMILIES_MATCHED: usize = 64;
/// Lowest `font-weight` that asks for bold: a face lighter than this is emboldened when the
/// requested weight is at least this (CSS Fonts 4 `font-synthesis-weight`).
pub const SYNTHETIC_BOLD_THRESHOLD: u16 = 600;

/// A generic font family (CSS Fonts 4 §4.1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GenericFamily {
    /// `serif` (and `ui-serif`).
    Serif,
    /// `sans-serif` (and `ui-sans-serif`, `ui-rounded`).
    SansSerif,
    /// `monospace` (and `ui-monospace`).
    Monospace,
    /// `cursive`.
    Cursive,
    /// `fantasy`.
    Fantasy,
    /// `system-ui`.
    SystemUi,
    /// Any other generic (`math`, `emoji`, `fangsong`, ...).
    Other,
}

/// One entry of a `font-family` list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    /// A family name as written (quotes removed).
    Named(Box<str>),
    /// A generic family.
    Generic(GenericFamily),
}

/// How an `@font-face` rule describes a web font face ([`FontSet::add_web_face`]).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FaceDescriptor {
    /// The `font-family` the face is registered under.
    pub family: Box<str>,
    /// `font-weight` range, `min <= max`.
    pub weight: (u16, u16),
    /// `font-style` is `italic` or `oblique`.
    pub italic: bool,
    /// `unicode-range` as inclusive ranges; empty means every code point.
    pub unicode_range: Vec<(u32, u32)>,
}

/// What [`FaceDescriptor`] says about a face, plus whether the face is a variable font.
#[derive(Clone, Debug)]
struct WebFace {
    weight: (u16, u16),
    italic: bool,
    ranges: Box<[(u32, u32)]>,
    variable: bool,
}

/// Faces plus a fallback order per script. Embedded faces are always tried last.
#[derive(Clone, Debug, Default)]
pub struct FontSet {
    fonts: Vec<Font>,
    /// Family name of each face, ASCII-lowercased (empty if the face has none). For a web
    /// face, its `@font-face` family.
    names: Vec<Box<str>>,
    /// `@font-face` descriptors of each face (`None` for local and embedded faces).
    web: Vec<Option<WebFace>>,
    order: Vec<(Script, Vec<FontId>)>,
    generic: Vec<(GenericFamily, Vec<FontId>)>,
    /// Platform fallback faces, in the order they were added.
    fallback: Vec<FontId>,
    last_resort: Vec<FontId>,
}

impl FontSet {
    /// An empty set (no last resort; [`FontSet::font_for`] returns `None` until faces are added).
    pub fn new() -> FontSet {
        FontSet::default()
    }

    /// A set holding the embedded faces (Noto Sans, then Noto Sans Thai) as last resort.
    pub fn with_embedded() -> FontSet {
        let mut set = FontSet::new();
        let limits = FontLimits::default();
        // The embedded bytes are checked by tests; a failure here would be a build defect, and
        // the set then simply has no last resort.
        if let Ok(f) = Font::parse_static(embedded_ui_font(), 0, &limits) {
            if let Some(id) = set.add(f) {
                set.last_resort.push(id);
            }
        }
        if let Ok(f) = Font::parse_static(embedded_thai_font(), 0, &limits) {
            if let Some(id) = set.add(f) {
                set.last_resort.push(id);
            }
        }
        set
    }

    /// Adds a face and returns its id (`None` when the set is full). The face can then be
    /// selected by its family name in `font-family` (test fonts such as Ahem are registered
    /// this way; see [`super::test_fonts`]).
    pub fn add(&mut self, font: Font) -> Option<FontId> {
        if self.fonts.len() >= MAX_FONTS_IN_SET {
            return None;
        }
        let name = font
            .family_name()
            .map(|n| n.trim().to_ascii_lowercase().into_boxed_str())
            .unwrap_or_default();
        self.fonts.push(font);
        self.names.push(name);
        self.web.push(None);
        Some(FontId(self.fonts.len() as u32 - 1))
    }

    /// Adds a web font face under its `@font-face` descriptors (the face's own family name,
    /// weight and style are not used for matching). Returns its id, `None` when the set is full.
    pub fn add_web_face(&mut self, font: Font, desc: &FaceDescriptor) -> Option<FontId> {
        if self.fonts.len() >= MAX_FONTS_IN_SET {
            return None;
        }
        let variable = font.is_variable();
        self.fonts.push(font);
        self.names
            .push(desc.family.trim().to_ascii_lowercase().into_boxed_str());
        let (a, b) = desc.weight;
        self.web.push(Some(WebFace {
            weight: (a.min(b), a.max(b)),
            italic: desc.italic,
            ranges: desc.unicode_range.clone().into_boxed_slice(),
            variable,
        }));
        Some(FontId(self.fonts.len() as u32 - 1))
    }

    /// Adds a platform fallback face (a font of the OS, usually a subset holding the glyphs
    /// of a few characters; [`super::fallback`]). It has no family name, so `font-family`
    /// never selects it; [`FontSet::font_for`] tries it after the script's order and before
    /// the last resort faces. Returns its id, `None` when the set is full.
    pub fn add_fallback_face(&mut self, font: Font) -> Option<FontId> {
        if self.fonts.len() >= MAX_FONTS_IN_SET {
            return None;
        }
        self.fonts.push(font);
        self.names.push(Box::from(""));
        self.web.push(None);
        let id = FontId(self.fonts.len() as u32 - 1);
        self.fallback.push(id);
        Some(id)
    }

    /// The platform fallback faces, in the order they are tried.
    pub fn fallback_faces(&self) -> &[FontId] {
        &self.fallback
    }

    /// Whether any face of the set can draw `ch` ([`FontSet::covers`]).
    pub fn any_covers(&self, ch: char) -> bool {
        (0..self.fonts.len()).any(|i| self.covers(FontId(i as u32), ch))
    }

    /// Whether face `id` can draw `ch`: its `cmap` maps it and, for a web face, `ch` is in its
    /// `unicode-range`.
    pub fn covers(&self, id: FontId, ch: char) -> bool {
        let i = id.face().0 as usize;
        let in_range = match self.web.get(i) {
            Some(Some(w)) if !w.ranges.is_empty() => {
                let cp = ch as u32;
                w.ranges.iter().any(|&(a, b)| a <= cp && cp <= b)
            }
            _ => true,
        };
        in_range && self.fonts.get(i).is_some_and(|f| f.has_glyph(ch))
    }

    /// Weight and italic of face `i` for matching a request of `want`: the descriptor of a web
    /// face (the requested weight clamped into its range), else the face's own.
    fn face_style(&self, i: usize, want: u16) -> (u16, bool) {
        match (self.web.get(i), self.fonts.get(i)) {
            (Some(Some(w)), _) => (want.clamp(w.weight.0, w.weight.1), w.italic),
            (_, Some(f)) => (f.weight(), f.is_italic()),
            _ => (400, false),
        }
    }

    /// The face for `id` (synthesis bits are ignored).
    pub fn get(&self, id: FontId) -> Option<&Font> {
        self.fonts.get(id.face().0 as usize)
    }

    /// Number of faces.
    pub fn len(&self) -> usize {
        self.fonts.len()
    }

    /// True if the set has no faces.
    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty()
    }

    /// Sets the preferred faces for `script`, best first (ids not in the set are ignored).
    pub fn set_fallback(&mut self, script: Script, order: &[FontId]) {
        let ids = self.valid_ids(order);
        match self.order.iter_mut().find(|(s, _)| *s == script) {
            Some((_, v)) => *v = ids,
            None => self.order.push((script, ids)),
        }
    }

    /// Sets the faces a generic family maps to, best first (ids not in the set are ignored).
    /// Without this, every generic maps to the last resort faces.
    pub fn set_generic(&mut self, generic: GenericFamily, faces: &[FontId]) {
        let ids = self.valid_ids(faces);
        match self.generic.iter_mut().find(|(g, _)| *g == generic) {
            Some((_, v)) => *v = ids,
            None => self.generic.push((generic, ids)),
        }
    }

    fn valid_ids(&self, ids: &[FontId]) -> Vec<FontId> {
        ids.iter()
            .map(|id| id.face())
            .filter(|id| (id.0 as usize) < self.fonts.len())
            .collect()
    }

    /// The faces tried last, in order.
    pub fn last_resort(&self) -> &[FontId] {
        &self.last_resort
    }

    /// The faces `generic` maps to.
    pub fn generic_faces(&self, generic: GenericFamily) -> &[FontId] {
        self.generic
            .iter()
            .find(|(g, _)| *g == generic)
            .map_or(&self.last_resort[..], |(_, v)| v.as_slice())
    }

    /// First face that maps `ch`: the script's order, then the platform fallback faces, then
    /// the last resort faces. If none maps it, the first face of the script's order (or of the
    /// last resort) so the caller still gets a `.notdef` glyph; `None` only for an empty set.
    /// Never sets synthesis bits.
    pub fn font_for(&self, script: Script, ch: char) -> Option<FontId> {
        let order: &[FontId] = self
            .order
            .iter()
            .find(|(s, _)| *s == script)
            .map(|(_, v)| v.as_slice())
            .unwrap_or(&[]);
        let covers = |id: &&FontId| self.get(**id).is_some_and(|f| f.has_glyph(ch));
        order
            .iter()
            .find(covers)
            .or_else(|| self.fallback.iter().find(covers))
            .or_else(|| self.last_resort.iter().find(covers))
            .or_else(|| order.first())
            .or_else(|| self.last_resort.first())
            .copied()
            .or_else(|| (!self.fonts.is_empty()).then_some(FontId(0)))
    }

    /// Replaces `out` with the faces `families` names, in list order (see the module docs):
    /// the best weight/style match of each named family that exists, and the faces of each
    /// generic. Duplicates are dropped; at most [`MAX_FAMILIES_MATCHED`] families are read.
    /// The ids carry no synthesis bits.
    pub fn match_families(
        &self,
        families: &[Family],
        weight: u16,
        italic: bool,
        out: &mut Vec<FontId>,
    ) {
        out.clear();
        let push = |id: FontId, out: &mut Vec<FontId>| {
            if !out.contains(&id) {
                out.push(id);
            }
        };
        for fam in families.iter().take(MAX_FAMILIES_MATCHED) {
            match fam {
                Family::Named(name) => {
                    let before = out.len();
                    self.best_named(name, weight, italic, out);
                    // `best_named` may add a face another family already added.
                    let mut i = before;
                    while i < out.len() {
                        if out[..before].contains(&out[i]) || out[before..i].contains(&out[i]) {
                            out.remove(i);
                        } else {
                            i += 1;
                        }
                    }
                }
                Family::Generic(g) => {
                    for &id in self.generic_faces(*g) {
                        push(id, out);
                    }
                }
            }
        }
    }

    /// Appends the faces of family `name` that best match `weight`/`italic` (CSS Fonts 4 §5.2:
    /// style first, then weight): one face for local fonts; for web faces every face that ties
    /// (unicode-range subsets of one weight), the last added first. Nothing if no face has that
    /// family name.
    fn best_named(&self, name: &str, weight: u16, italic: bool, out: &mut Vec<FontId>) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let mut best: Option<(bool, u32)> = None;
        for (i, n) in self.names.iter().enumerate() {
            if !n.eq_ignore_ascii_case(name) {
                continue;
            }
            let (w, it) = self.face_style(i, weight);
            let key = (it != italic, weight_rank(weight, w));
            if best.is_none_or(|k| key < k) {
                best = Some(key);
            }
        }
        let Some(best) = best else {
            return;
        };
        let mut local_done = false;
        for i in (0..self.names.len()).rev() {
            if !self.names[i].eq_ignore_ascii_case(name) {
                continue;
            }
            let (w, it) = self.face_style(i, weight);
            if (it != italic, weight_rank(weight, w)) != best {
                continue;
            }
            let web = matches!(self.web.get(i), Some(Some(_)));
            if !web {
                // Local faces: the first one added wins, as before.
                local_done = true;
                continue;
            }
            out.push(FontId(i as u32));
        }
        if local_done {
            if let Some(i) = (0..self.names.len()).find(|&i| {
                self.names[i].eq_ignore_ascii_case(name)
                    && !matches!(self.web.get(i), Some(Some(_)))
                    && {
                        let (w, it) = self.face_style(i, weight);
                        (it != italic, weight_rank(weight, w)) == best
                    }
            }) {
                out.push(FontId(i as u32));
            }
        }
    }

    /// `id` with the synthesis bits that drawing it at `weight`/`italic` needs: bold when
    /// `weight >=` [`SYNTHETIC_BOLD_THRESHOLD`] and the face is lighter than that, italic when
    /// italic is asked for and the face is not italic.
    pub fn synthesize(&self, id: FontId, weight: u16, italic: bool) -> FontId {
        let Some(f) = self.get(id) else {
            return id.face();
        };
        let i = id.face().0 as usize;
        // A web face is drawn as its descriptors say, except a variable font, which is drawn as
        // its default instance (variations are not applied): its own weight decides.
        let (have_weight, have_italic) = match self.web.get(i) {
            Some(Some(w)) if w.variable => (f.weight(), w.italic || f.is_italic()),
            Some(Some(_)) => self.face_style(i, weight),
            _ => (f.weight(), f.is_italic()),
        };
        let bold = weight >= SYNTHETIC_BOLD_THRESHOLD && have_weight < SYNTHETIC_BOLD_THRESHOLD;
        id.with_synthesis(bold, italic && !have_italic)
    }

    /// Face for `ch` (script `script`) given the faces of the `font-family` list (`matched`,
    /// from [`FontSet::match_families`]): the first of them that maps `ch`, else
    /// [`FontSet::font_for`]. Synthesis bits are set for `weight`/`italic`.
    pub fn select(
        &self,
        matched: &[FontId],
        weight: u16,
        italic: bool,
        script: Script,
        ch: char,
    ) -> Option<FontId> {
        let base = matched
            .iter()
            .copied()
            .find(|id| self.covers(*id, ch))
            .or_else(|| self.font_for(script, ch))?;
        Some(self.synthesize(base, weight, italic))
    }

    /// The "first available font" of a `font-family` list (it sets the strut and line
    /// metrics): the first matched face that maps U+0020, else the first matched face, else
    /// the phase-2 choice for Latin `x`. Synthesis bits are set for `weight`/`italic`.
    pub fn primary(&self, matched: &[FontId], weight: u16, italic: bool) -> Option<FontId> {
        let base = matched
            .iter()
            .copied()
            .find(|id| self.covers(*id, ' '))
            .or_else(|| matched.first().copied())
            .or_else(|| self.font_for(Script::Latin, 'x'))?;
        Some(self.synthesize(base, weight, italic))
    }
}

/// Rank of a face of weight `have` for a requested weight `want` (lower is better), following
/// the weight steps of CSS Fonts 4 §5.2: for 400–500, heavier faces up to 500 first, then
/// lighter ones from heaviest down, then heavier than 500; below 400, lighter first; above
/// 500, heavier first.
fn weight_rank(want: u16, have: u16) -> u32 {
    let (w, h) = (u32::from(want), u32::from(have));
    if h == w {
        return 0;
    }
    // Bands keep each group strictly after the previous one (weights are below 2^16).
    const BAND: u32 = 1 << 16;
    if (400..=500).contains(&w) {
        if h > w && h <= 500 {
            h - w
        } else if h < w {
            BAND + (w - h)
        } else {
            2 * BAND + (h - w)
        }
    } else if w < 400 {
        if h < w { w - h } else { BAND + (h - w) }
    } else if h > w {
        h - w
    } else {
        BAND + (w - h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fallback_covers_latin_and_thai() {
        let set = FontSet::with_embedded();
        assert_eq!(set.len(), 2);
        let latin = set.font_for(Script::Latin, 'A').unwrap();
        let thai = set.font_for(Script::Thai, 'ก').unwrap();
        assert_ne!(latin, thai);
        assert!(set.get(thai).unwrap().has_glyph('ก'));
        // Unknown character: still a face (for .notdef).
        assert!(set.font_for(Script::Common, '\u{10FFFD}').is_some());
        assert_eq!(FontSet::new().font_for(Script::Latin, 'A'), None);
    }

    #[test]
    fn script_order_comes_first() {
        let mut set = FontSet::with_embedded();
        let thai = set.font_for(Script::Thai, 'ก').unwrap();
        set.set_fallback(Script::Latin, &[thai, FontId(99)]);
        // The Thai face has no 'A', so Latin falls through to the last resort.
        let a = set.font_for(Script::Latin, 'A').unwrap();
        assert_ne!(a, thai);
        // But it has U+0E01 and is first in the Latin order.
        assert_eq!(set.font_for(Script::Latin, 'ก'), Some(thai));
    }

    #[test]
    fn synthesis_bits_round_trip() {
        let id = FontId(5).with_synthesis(true, false);
        assert!(id.synthetic_bold() && !id.synthetic_italic());
        assert_eq!(id.face(), FontId(5));
        let id = id.with_synthesis(false, true);
        assert!(!id.synthetic_bold() && id.synthetic_italic());
        assert_eq!(FontId(7).with_synthesis(true, true).face(), FontId(7));
        let set = FontSet::with_embedded();
        // `get` ignores the bits.
        assert!(set.get(FontId(0).with_synthesis(true, true)).is_some());
        assert!((MAX_FONTS_IN_SET as u32) < FontId::SYNTHETIC_ITALIC);
    }

    #[test]
    fn families_match_by_name_and_generics_map_to_embedded() {
        let set = FontSet::with_embedded();
        let (ui, thai) = (FontId(0), FontId(1));
        let mut m = Vec::new();
        let named = |s: &str| Family::Named(s.into());
        set.match_families(
            &[
                named("Arial"),
                named("noto sans thai"),
                Family::Generic(GenericFamily::Serif),
            ],
            400,
            false,
            &mut m,
        );
        assert_eq!(m, vec![thai, ui]);
        for g in [
            GenericFamily::Serif,
            GenericFamily::SansSerif,
            GenericFamily::Monospace,
            GenericFamily::Cursive,
            GenericFamily::Fantasy,
            GenericFamily::SystemUi,
            GenericFamily::Other,
        ] {
            set.match_families(&[Family::Generic(g)], 400, false, &mut m);
            assert_eq!(m, vec![ui, thai], "{g:?}");
        }
        set.match_families(&[named("Nope"), named("")], 400, false, &mut m);
        assert!(m.is_empty());
        // Selection: the Thai face first for Thai, Latin falls through to the fallback.
        set.match_families(&[named("Noto Sans Thai")], 400, false, &mut m);
        assert_eq!(set.select(&m, 400, false, Script::Thai, 'ก'), Some(thai));
        assert_eq!(set.select(&m, 400, false, Script::Latin, 'A'), Some(ui));
        assert_eq!(set.primary(&m, 400, false), Some(thai));
        // An empty list keeps the phase-2 choice.
        assert_eq!(set.primary(&[], 400, false), Some(ui));
        // A generic remapped.
        let mut set = set;
        set.set_generic(GenericFamily::Monospace, &[thai]);
        set.match_families(
            &[Family::Generic(GenericFamily::Monospace)],
            400,
            false,
            &mut m,
        );
        assert_eq!(m, vec![thai]);
    }

    #[test]
    fn synthesis_follows_weight_and_style() {
        let set = FontSet::with_embedded();
        let ui = FontId(0);
        assert_eq!(set.get(ui).unwrap().weight(), 400);
        assert_eq!(set.synthesize(ui, 400, false), ui);
        assert_eq!(set.synthesize(ui, 599, false), ui);
        assert_eq!(
            set.synthesize(ui, 600, false),
            ui.with_synthesis(true, false)
        );
        assert_eq!(set.synthesize(ui, 900, true), ui.with_synthesis(true, true));
        assert_eq!(
            set.synthesize(ui, 100, true),
            ui.with_synthesis(false, true)
        );
        assert_eq!(
            set.select(&[], 700, false, Script::Thai, 'ก'),
            Some(FontId(1).with_synthesis(true, false))
        );
    }

    #[test]
    fn weight_rank_follows_css_order() {
        let order = |want: u16| {
            let mut w: Vec<u16> = (1..=9).map(|i| i * 100).collect();
            w.sort_by_key(|&h| weight_rank(want, h));
            w
        };
        assert_eq!(
            order(400),
            vec![400, 500, 300, 200, 100, 600, 700, 800, 900]
        );
        assert_eq!(
            order(500),
            vec![500, 400, 300, 200, 100, 600, 700, 800, 900]
        );
        assert_eq!(
            order(300),
            vec![300, 200, 100, 400, 500, 600, 700, 800, 900]
        );
        assert_eq!(
            order(700),
            vec![700, 800, 900, 600, 500, 400, 300, 200, 100]
        );
    }

    #[test]
    fn fallback_faces_come_before_the_last_resort() {
        let limits = FontLimits::default();
        let thai = Font::parse_static(embedded_thai_font(), 0, &limits).unwrap();
        // A set whose only regular face is Latin: Thai has no face.
        let mut set = FontSet::new();
        let ui = set
            .add(Font::parse_static(embedded_ui_font(), 0, &limits).unwrap())
            .unwrap();
        set.last_resort.push(ui);
        assert!(!set.any_covers('ก'));
        assert_eq!(set.font_for(Script::Thai, 'ก'), Some(ui));
        // The browser's answer: a subset holding only the asked characters.
        let bytes = crate::font::fallback::subset_font(
            &thai,
            &['ก', 'ไ'],
            crate::font::fallback::MAX_SUBSET_BYTES,
        )
        .unwrap();
        let sub = Font::parse(std::sync::Arc::from(bytes), 0, &limits).unwrap();
        let fb = set.add_fallback_face(sub).unwrap();
        assert_eq!(set.fallback_faces(), &[fb]);
        assert!(set.any_covers('ก') && !set.any_covers('ข'));
        assert_eq!(set.font_for(Script::Thai, 'ก'), Some(fb));
        assert_eq!(set.font_for(Script::Thai, 'ไ'), Some(fb));
        // Latin still comes from the last resort, and a character the subset lacks too.
        assert_eq!(set.font_for(Script::Latin, 'A'), Some(ui));
        assert_eq!(set.font_for(Script::Thai, 'ข'), Some(ui));
        // Selection through a `font-family` list falls back to it as well; its family name
        // does not select it.
        let mut m = Vec::new();
        set.match_families(
            &[Family::Named("Noto Sans Thai".into())],
            400,
            false,
            &mut m,
        );
        assert!(m.is_empty());
        set.match_families(&[Family::Named("noto sans".into())], 400, false, &mut m);
        assert_eq!(m, vec![ui]);
        assert_eq!(set.select(&m, 400, false, Script::Thai, 'ก'), Some(fb));
        assert_eq!(
            set.select(&m, 700, false, Script::Thai, 'ก'),
            Some(fb.with_synthesis(true, false))
        );
    }

    fn web(family: &str, weight: (u16, u16), ranges: &[(u32, u32)]) -> FaceDescriptor {
        FaceDescriptor {
            family: family.into(),
            weight,
            italic: false,
            unicode_range: ranges.to_vec(),
        }
    }

    #[test]
    fn web_faces_match_by_descriptor_and_unicode_range() {
        let ahem = crate::font::test_fonts::ahem().expect("Ahem");
        let mut set = FontSet::with_embedded();
        let upper = set
            .add_web_face(ahem.clone(), &web("Web Face", (400, 400), &[(0x41, 0x5A)]))
            .unwrap();
        let lower = set
            .add_web_face(ahem.clone(), &web("web face", (400, 400), &[(0x61, 0x7A)]))
            .unwrap();
        let bold = set
            .add_web_face(ahem.clone(), &web("Web Face", (600, 900), &[]))
            .unwrap();
        let mut m = Vec::new();
        let fam = [Family::Named("WEB FACE".into())];
        set.match_families(&fam, 400, false, &mut m);
        // Both subsets of the 400 face, the last defined first; not the 600–900 face.
        assert_eq!(m, vec![lower, upper]);
        assert_eq!(set.select(&m, 400, false, Script::Latin, 'A'), Some(upper));
        assert_eq!(set.select(&m, 400, false, Script::Latin, 'a'), Some(lower));
        // Outside both ranges: the fallback, even though Ahem has the glyph.
        assert!(set.get(upper).unwrap().has_glyph('1'));
        assert_eq!(
            set.select(&m, 400, false, Script::Latin, '1'),
            Some(FontId(0))
        );
        assert!(!set.covers(upper, 'a') && set.covers(lower, 'a'));
        // The name in the font itself ("Ahem") does not select a web face.
        set.match_families(&[Family::Named("Ahem".into())], 400, false, &mut m);
        assert!(m.is_empty());
        // 700 is inside the bold face's range: no synthetic bold although Ahem's own weight is
        // 400 (the descriptor decides for static fonts).
        set.match_families(&fam, 700, false, &mut m);
        assert_eq!(m, vec![bold]);
        assert_eq!(set.select(&m, 700, false, Script::Latin, '1'), Some(bold));
        // 500 is between the faces: CSS picks the heavier one up to 500 first, then lighter.
        set.match_families(&fam, 500, false, &mut m);
        assert_eq!(m, vec![lower, upper]);
        // `primary` needs a face that covers U+0020: none of the subsets does.
        set.match_families(&fam, 400, false, &mut m);
        assert_eq!(set.primary(&m, 400, false), Some(lower));
    }
}
