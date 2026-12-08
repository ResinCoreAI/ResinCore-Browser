//! Author stylesheets: `parse_stylesheet`, limits, errors and the rule index.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::fontface::{FontFaceRule, MAX_FONT_FACES, parse_font_face};
use crate::media::parse_media_list;
use crate::props;
use crate::selector::{IndexKey, SelectorParser, index_key};
use crate::sheet::{KeyframesRule, R32, Rule, SheetData, SheetView};
use crate::syntax::{self, Item, Node};

/// Cascade origin of a stylesheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// User-agent sheet.
    UserAgent,
    /// Author sheet (`<style>`, `<link rel=stylesheet>`, `style=""`).
    Author,
}

/// Limits of CSS parsing and styling (phase-2 design §13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CssLimits {
    /// Bytes of one stylesheet; longer input is cut at this length (on a char boundary) and
    /// a [`CssErrorKind::LimitExceeded`] error is reported. Default 16 MiB.
    pub max_stylesheet_bytes: usize,
    /// Style rules kept per stylesheet. Default 200,000.
    pub max_rules: usize,
    /// Nesting of `:is()`/`:where()`/`:not()` in selectors. Default 32; values above 64 act
    /// as 64.
    pub max_selector_nesting: u32,
    /// Nesting of `var()` substitution (references and fallbacks). Default 64.
    pub max_var_depth: u32,
    /// Size of the result of one `var()` substitution, in bytes of token text
    /// (approximate). Default 1 MiB.
    pub max_var_result_bytes: usize,
    /// Errors kept in the error list (all later ones are dropped). Default 1,000.
    pub max_errors: usize,
    /// Nesting of conditional group rules (`@media` inside `@media`); deeper rules are
    /// dropped with [`CssErrorKind::LimitExceeded`]. Default 32.
    pub max_rule_nesting: u32,
}

/// Hard cap on selector nesting (the recursion depth of selector parsing and matching).
const MAX_SELECTOR_NESTING: u32 = 64;

impl Default for CssLimits {
    fn default() -> Self {
        Self {
            max_stylesheet_bytes: 16 << 20,
            max_rules: 200_000,
            max_selector_nesting: 32,
            max_var_depth: 64,
            max_var_result_bytes: 1 << 20,
            max_errors: 1000,
            max_rule_nesting: 32,
        }
    }
}

/// Kind of a [`CssError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CssErrorKind {
    /// A rule could not be parsed (e.g. a qualified rule without a block).
    InvalidRule,
    /// A selector list is invalid; the rule was dropped.
    InvalidSelector,
    /// A declaration could not be parsed or has an invalid value; it was dropped.
    InvalidDeclaration,
    /// An unknown property; the declaration was dropped.
    UnknownProperty,
    /// An at-rule that is ignored (`@import`, `@supports`, …).
    UnsupportedAtRule,
    /// A tokenizer error (bad string, bad url, EOF in a string/url/comment, bad escape).
    Syntax,
    /// A limit of [`CssLimits`] was hit; the rest was dropped.
    LimitExceeded,
}

/// A parse error. Errors never stop parsing (CSS error recovery).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CssError {
    /// What went wrong.
    pub kind: CssErrorKind,
    /// Byte offset in the preprocessed source, when known (else 0).
    pub offset: u32,
}

static PARSE_COUNT: AtomicU64 = AtomicU64::new(0);

/// How many times [`parse_stylesheet`] has run in this process. Used by the
/// `style.ua_parse_at_startup` gate: creating a [`crate::StyleEngine`] and styling a
/// document must not change it (the UA sheet is compiled, not parsed).
pub fn stylesheet_parse_count() -> u64 {
    PARSE_COUNT.load(Ordering::Relaxed)
}

/// Entry of the rule index: (selector index, rule index).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub selector: u32,
    pub rule: u32,
}

/// Selectors bucketed by the key of their rightmost compound (ASCII-lowercased keys; the
/// exact comparison happens when matching).
#[derive(Clone, Debug, Default)]
pub(crate) struct RuleIndex {
    pub by_id: HashMap<Box<str>, Vec<Entry>>,
    pub by_class: HashMap<Box<str>, Vec<Entry>>,
    pub by_tag: HashMap<Box<str>, Vec<Entry>>,
    pub other: Vec<Entry>,
}

impl RuleIndex {
    pub fn build(view: &SheetView<'_>) -> Self {
        let mut ix = RuleIndex::default();
        for (ri, rule) in view.rules.iter().enumerate() {
            for si in rule.selectors.range() {
                let Some(sel) = view.selectors.get(si) else {
                    continue;
                };
                let e = Entry {
                    selector: si as u32,
                    rule: ri as u32,
                };
                let bucket = |m: &mut HashMap<Box<str>, Vec<Entry>>, k: &str| {
                    m.entry(k.to_ascii_lowercase().into_boxed_str())
                        .or_default()
                        .push(e);
                };
                match index_key(view, sel) {
                    IndexKey::Id(k) => bucket(&mut ix.by_id, k),
                    IndexKey::Class(k) => bucket(&mut ix.by_class, k),
                    IndexKey::Tag(k) => bucket(&mut ix.by_tag, k),
                    IndexKey::Other => ix.other.push(e),
                }
            }
        }
        ix
    }
}

/// A parsed stylesheet: flat rule records plus an index by id, class and tag.
#[derive(Clone, Debug)]
pub struct Stylesheet {
    pub(crate) origin: Origin,
    pub(crate) data: SheetData,
    pub(crate) index: RuleIndex,
    /// `@font-face` rules in source order (at most [`crate::fontface::MAX_FONT_FACES`]).
    pub(crate) font_faces: Vec<FontFaceRule>,
}

impl Stylesheet {
    /// The origin given to [`parse_stylesheet`].
    pub fn origin(&self) -> Origin {
        self.origin
    }

    /// Number of style rules kept.
    pub fn rule_count(&self) -> usize {
        self.data.rules.len()
    }

    /// The `@font-face` rules, in source order (also those inside `@media`, whose condition is
    /// not checked).
    pub fn font_faces(&self) -> &[FontFaceRule] {
        &self.font_faces
    }

    /// Number of declarations kept (after shorthand expansion).
    pub fn declaration_count(&self) -> usize {
        self.data.decls.len()
    }

    pub(crate) fn view(&self) -> SheetView<'_> {
        self.data.view()
    }
}

struct Errors<'a> {
    list: &'a mut Vec<CssError>,
    max: usize,
}

impl Errors<'_> {
    fn push(&mut self, kind: CssErrorKind, offset: u32) {
        if self.list.len() < self.max {
            self.list.push(CssError { kind, offset });
        }
    }
}

/// Parse a stylesheet. Never fails: invalid parts are dropped and reported (CSS error
/// recovery). `@media` rules keep their condition and are evaluated against the viewport
/// at styling time; `@import` and other at-rules are ignored.
pub fn parse_stylesheet(
    css: &str,
    origin: Origin,
    limits: &CssLimits,
) -> (Stylesheet, Vec<CssError>) {
    PARSE_COUNT.fetch_add(1, Ordering::Relaxed);
    let mut errors = Vec::new();
    let mut err = Errors {
        list: &mut errors,
        max: limits.max_errors,
    };
    let mut cut = css;
    if css.len() > limits.max_stylesheet_bytes {
        let mut n = limits.max_stylesheet_bytes;
        while n > 0 && !css.is_char_boundary(n) {
            n -= 1;
        }
        cut = css.get(..n).unwrap_or("");
        err.push(CssErrorKind::LimitExceeded, n as u32);
    }
    let src = syntax::preprocess(cut);
    let (items, tok_errors, _) = syntax::build_tree(&src, false, usize::MAX, limits.max_errors);
    for (_, off) in &tok_errors {
        err.push(CssErrorKind::Syntax, *off);
    }
    let mut data = SheetData::default();
    let mut ctx = Ctx {
        items: &items,
        data: &mut data,
        limits,
        rules_full: false,
    };
    // Depth-first walk over nested `@media` blocks in source order, with an explicit stack
    // of (nodes, next node, media refs) frames. A frame's media refs (the media lists of all
    // enclosing `@media` rules) are stored once in `media_refs` and shared by its rules.
    let mut nesting_reported = false;
    let mut font_faces = Vec::new();
    let mut stack: Vec<(Vec<Node>, usize, R32)> = vec![(
        syntax::rule_list(&items, 0, items.len(), true),
        0,
        R32::EMPTY,
    )];
    while let Some(frame) = stack.last_mut() {
        let Some(node) = frame.0.get(frame.1).cloned() else {
            stack.pop();
            continue;
        };
        frame.1 += 1;
        let media = frame.2;
        match node {
            Node::QualifiedRule { prelude, block } => {
                ctx.style_rule(prelude, block as usize, media, &mut err);
            }
            Node::AtRule {
                name,
                prelude,
                block,
            } => {
                if name.eq_ignore_ascii_case("media") {
                    if stack.len() > ctx.limits.max_rule_nesting as usize {
                        if !nesting_reported {
                            nesting_reported = true;
                            err.push(CssErrorKind::LimitExceeded, 0);
                        }
                    } else if let Some(b) = block {
                        let list = parse_media_list(&items, prelude.0 as usize, prelude.1 as usize);
                        let mi = ctx.data.media.len() as u32;
                        ctx.data.media.push(list);
                        let m0 = ctx.data.media_refs.len();
                        ctx.data.media_refs.extend_from_within(media.range());
                        ctx.data.media_refs.push(mi);
                        let m = R32::new(m0 as u32, ctx.data.media_refs.len() as u32);
                        let (bs, be) = syntax::block_contents(&items, b as usize);
                        stack.push((syntax::rule_list(&items, bs, be, false), 0, m));
                    }
                } else if name.eq_ignore_ascii_case("keyframes") {
                    match block {
                        Some(b) => ctx.keyframes(prelude, b as usize, media, &mut err),
                        None => err.push(CssErrorKind::InvalidRule, 0),
                    }
                } else if name.eq_ignore_ascii_case("font-face") {
                    let face = block.and_then(|b| parse_font_face(&items, &src, b as usize));
                    match face {
                        Some(f) if font_faces.len() < MAX_FONT_FACES => font_faces.push(f),
                        Some(_) => err.push(CssErrorKind::LimitExceeded, 0),
                        None => err.push(CssErrorKind::InvalidRule, 0),
                    }
                } else {
                    err.push(CssErrorKind::UnsupportedAtRule, 0);
                }
            }
            Node::Error(_) | Node::Declaration { .. } => err.push(CssErrorKind::InvalidRule, 0),
        }
    }
    let index = RuleIndex::build(&data.view());
    (
        Stylesheet {
            origin,
            data,
            index,
            font_faces,
        },
        errors,
    )
}

struct Ctx<'a> {
    items: &'a [Item],
    data: &'a mut SheetData,
    limits: &'a CssLimits,
    rules_full: bool,
}

impl Ctx<'_> {
    /// `@keyframes <name> { <selectors> { <declarations> } ... }` (css-animations design §2).
    fn keyframes(&mut self, prelude: (u32, u32), block: usize, media: R32, err: &mut Errors<'_>) {
        let items = self.items;
        if self.data.keyframes.len() >= crate::anim::MAX_KEYFRAMES_RULES {
            err.push(CssErrorKind::LimitExceeded, 0);
            return;
        }
        let Some(name) = crate::anim::keyframes_name(items, prelude.0 as usize, prelude.1 as usize)
        else {
            err.push(CssErrorKind::InvalidRule, 0);
            return;
        };
        let mut frames = Vec::new();
        let (bs, be) = syntax::block_contents(items, block);
        for node in syntax::rule_list(items, bs, be, false) {
            let Node::QualifiedRule { prelude, block } = node else {
                err.push(CssErrorKind::InvalidRule, 0);
                continue;
            };
            let Some(offsets) =
                crate::anim::keyframe_selectors(items, prelude.0 as usize, prelude.1 as usize)
            else {
                err.push(CssErrorKind::InvalidSelector, 0);
                continue;
            };
            let d0 = self.data.decls.len() as u32;
            let (s, e) = syntax::block_contents(items, block as usize);
            parse_declarations(self.data, items, s, e, err);
            // `!important` in a keyframe makes the declaration ignored (CSS Animations 1 §3).
            let mut k = d0 as usize;
            while k < self.data.decls.len() {
                if self.data.decls[k].important {
                    self.data.decls.remove(k);
                } else {
                    k += 1;
                }
            }
            let d1 = self.data.decls.len() as u32;
            for off in offsets {
                if frames.len() >= crate::anim::MAX_KEYFRAMES {
                    err.push(CssErrorKind::LimitExceeded, 0);
                    break;
                }
                frames.push((off, R32::new(d0, d1)));
            }
        }
        self.data.keyframes.push(KeyframesRule {
            name,
            media,
            frames,
        });
    }

    fn style_rule(&mut self, prelude: (u32, u32), block: usize, media: R32, err: &mut Errors<'_>) {
        if self.data.rules.len() >= self.limits.max_rules {
            if !self.rules_full {
                self.rules_full = true;
                err.push(CssErrorKind::LimitExceeded, 0);
            }
            return;
        }
        let items = self.items;
        let mut sp = SelectorParser {
            data: self.data,
            // Selector parsing recurses once per nesting level: keep a hard cap whatever the
            // caller's limit is (matching guards the same depth).
            max_nesting: self.limits.max_selector_nesting.min(MAX_SELECTOR_NESTING),
        };
        let Some((sels, _)) =
            sp.parse_list(items, prelude.0 as usize, prelude.1 as usize, 0, false)
        else {
            err.push(CssErrorKind::InvalidSelector, 0);
            return;
        };
        if sels.len() == 0 {
            err.push(CssErrorKind::InvalidSelector, 0);
            return;
        }
        let d0 = self.data.decls.len() as u32;
        let (bs, be) = syntax::block_contents(items, block);
        parse_declarations(self.data, items, bs, be, err);
        let d1 = self.data.decls.len() as u32;
        if d1 == d0 {
            return;
        }
        self.data.rules.push(Rule {
            selectors: sels,
            decls: R32::new(d0, d1),
            media,
        });
    }
}

/// Parse a block's declarations (nested rules are ignored in phase 2).
fn parse_declarations(
    data: &mut SheetData,
    items: &[Item],
    s: usize,
    e: usize,
    err: &mut Errors<'_>,
) {
    for node in syntax::block_contents_list(items, s, e) {
        match node {
            Node::Declaration {
                name,
                value,
                important,
            } => {
                let ok = props::parse_declaration(
                    data,
                    &name,
                    items,
                    value.0 as usize,
                    value.1 as usize,
                    important,
                );
                if !ok {
                    let kind = if name.starts_with("--") || props::lookup_property(&name).is_some()
                    {
                        CssErrorKind::InvalidDeclaration
                    } else {
                        CssErrorKind::UnknownProperty
                    };
                    err.push(kind, 0);
                }
            }
            Node::Error(_) => err.push(CssErrorKind::InvalidDeclaration, 0),
            Node::AtRule { .. } | Node::QualifiedRule { .. } => {
                err.push(CssErrorKind::UnsupportedAtRule, 0)
            }
        }
    }
}

/// Parse a `style=""` attribute into `data.decls` (author origin). Returns the range.
pub(crate) fn parse_style_attribute(data: &mut SheetData, css: &str, limits: &CssLimits) -> R32 {
    let d0 = data.decls.len() as u32;
    let cut = if css.len() > limits.max_stylesheet_bytes {
        let mut n = limits.max_stylesheet_bytes;
        while n > 0 && !css.is_char_boundary(n) {
            n -= 1;
        }
        css.get(..n).unwrap_or("")
    } else {
        css
    };
    let (items, _) = syntax::tokenize_items(cut, usize::MAX, 0);
    // `style=""` is a declaration list (2021 draft): no nested rules.
    for node in syntax::declaration_list(&items, 0, items.len()) {
        if let Node::Declaration {
            name,
            value,
            important,
        } = node
        {
            props::parse_declaration(
                data,
                &name,
                &items,
                value.0 as usize,
                value.1 as usize,
                important,
            );
        }
    }
    R32::new(d0, data.decls.len() as u32)
}
