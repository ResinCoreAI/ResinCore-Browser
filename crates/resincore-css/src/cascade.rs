//! The style engine: selector matching, the cascade, computed values and style groups.
//!
//! `style_document` walks the DOM with an explicit stack (no recursion over depth). For
//! every element it collects matching rules through the per-sheet rule index, cascades
//! (origin and importance, specificity, order, then `style=""`), computes values relative
//! to the parent's computed style and interns the result: elements with equal computed
//! styles share one [`StyleId`].

use std::collections::HashMap;
use std::sync::Arc;

use resincore_common::atoms;
use resincore_dom::{Document, Namespace, NodeId, NodeKind, NodeRef};

use crate::computed::*;
use crate::generated::{ALL_PROPS, Kw, PROP_COUNT, PROP_INHERITED, PropId, Sh};
use crate::presentational;
use crate::props;
use crate::selector::{ElementState, Matcher, dynamic_mask};
use crate::sheet::{Decl, Family, KeyframesRule, R32, SheetData, SheetView, Target, Value, Wide};
use crate::stylesheet::{CssLimits, Origin, RuleIndex, Stylesheet, parse_style_attribute};
use crate::syntax::Item;
use crate::ua_stylesheet;
use crate::values::{Length, PX, Rgba, Unit, to_fixed};
use crate::var::{CustomDecl, CustomEnv, compute_env, substitute};

/// Size of the viewport in 1/64 px (used by `vw`/`vh` and `@media`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Viewport {
    /// Width in 1/64 px.
    pub width: i32,
    /// Height in 1/64 px.
    pub height: i32,
}

impl Viewport {
    /// A viewport of `width` × `height` CSS px.
    pub fn from_px(width: u32, height: u32) -> Self {
        let c = |v: u32| (v.min(1 << 24) as i32) * PX;
        Self {
            width: c(width),
            height: c(height),
        }
    }
}

/// Identifier of an interned computed style within one [`Styles`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StyleId(u32);

impl StyleId {
    /// The index of the style group (`0..Styles::group_count()`).
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A generated `::before`/`::after` box: its style and its resolved `content` text.
type PseudoBox = (StyleId, Arc<str>);

/// Key of the pseudo-element style-sharing cache: (element style, address of its custom
/// properties, matched rules as (sheet, rule)).
type PseudoShareKey = (u32, usize, Box<[(u16, u32)]>);

/// Computed styles of a document: node → [`StyleId`] → interned [`ComputedStyle`].
#[derive(Clone, Debug, Default)]
pub struct Styles {
    /// Per node index: (generation, style index + 1); 0 = no style.
    nodes: Vec<(u32, u32)>,
    groups: Vec<Arc<ComputedStyle>>,
    elements: usize,
    /// Elements with `animation-*`/`transition-*` values, in document order, with the
    /// computed keyframes of their animations (css-animations design §2).
    motion: Vec<(NodeId, Option<crate::anim::ElementKeyframes>)>,
    /// Computed with [`StyleOptions::presentational_hints`] on.
    hints: bool,
    /// Generated `::before` (`[0]`) and `::after` (`[1]`) boxes per element: style and
    /// resolved `content` text.
    pseudo: HashMap<NodeId, [Option<PseudoBox>; 2]>,
}

impl Styles {
    /// The styles were computed with [`StyleOptions::presentational_hints`] on: the `width`
    /// and `height` attributes of replaced elements are already in their computed `width`,
    /// `height` and `aspect-ratio` (and an author `height: auto` has overridden them).
    pub fn presentational_hints(&self) -> bool {
        self.hints
    }

    /// The computed style of an element, or of a text node (its parent element's style).
    pub fn get(&self, node: NodeId) -> Option<&ComputedStyle> {
        self.style(self.style_id(node)?)
    }

    /// Number of distinct computed styles (style groups).
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// The style id of an element or text node.
    pub fn style_id(&self, node: NodeId) -> Option<StyleId> {
        let &(gen_, s) = self.nodes.get(node.index() as usize)?;
        (s != 0 && gen_ == node.generation().get()).then(|| StyleId(s - 1))
    }

    /// The computed style of a group.
    pub fn style(&self, id: StyleId) -> Option<&ComputedStyle> {
        self.groups.get(id.index()).map(|a| &**a)
    }

    /// The computed style of group number `index` (`0..group_count()`, the value of
    /// [`StyleId::index`]); lets adapters that store the index as a plain integer look the
    /// group up again.
    pub fn group(&self, index: usize) -> Option<&ComputedStyle> {
        self.groups.get(index).map(|a| &**a)
    }

    /// The shared computed style of a group.
    pub fn style_arc(&self, id: StyleId) -> Option<&Arc<ComputedStyle>> {
        self.groups.get(id.index())
    }

    /// Number of elements that were styled.
    pub fn element_count(&self) -> usize {
        self.elements
    }

    /// `group_count / element_count` (the `style.groups_per_element` metric); 0 when there
    /// are no elements.
    pub fn groups_per_element(&self) -> f64 {
        if self.elements == 0 {
            0.0
        } else {
            self.groups.len() as f64 / self.elements as f64
        }
    }

    /// Elements with `animation-*` or `transition-*` values other than the initial ones, in
    /// document order, with the computed keyframes of each `animation-name` entry.
    pub fn motion_nodes(&self) -> &[(NodeId, Option<crate::anim::ElementKeyframes>)] {
        &self.motion
    }

    /// The `::before` (`after == false`) or `::after` pseudo-element of element `node`, when
    /// it generates a box (its `content` is not `normal`/`none` and its `display` is not
    /// `none`): its style and its `content` resolved to text (counters, `attr()` and quotes
    /// substituted).
    pub fn pseudo(&self, node: NodeId, after: bool) -> Option<(StyleId, &str)> {
        let p = self.pseudo.get(&node)?[after as usize].as_ref()?;
        Some((p.0, &*p.1))
    }

    /// Number of elements with a generated `::before` or `::after` box.
    pub fn pseudo_count(&self) -> usize {
        self.pseudo.len()
    }

    /// Add a style group (animated styles; not interned).
    pub(crate) fn push_group(&mut self, style: Arc<ComputedStyle>) -> StyleId {
        self.groups.push(style);
        StyleId(self.groups.len() as u32 - 1)
    }

    pub(crate) fn set(&mut self, node: NodeId, id: StyleId) {
        let i = node.index() as usize;
        if self.nodes.len() <= i {
            self.nodes.resize(i + 1, (0, 0));
        }
        if let Some(slot) = self.nodes.get_mut(i) {
            *slot = (node.generation().get(), id.0 + 1);
        }
    }
}

/// Optional parts of HTML rendering (phase-3 design §6.1, §9.1). Both are off by default
/// because each changes how phase-2 pages render: the work package that turns one on
/// re-blesses `pixels-10` and has the new images reviewed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct StyleOptions {
    /// Map presentational attributes (`bgcolor`, `width`, `align`, `<font>`, `cellpadding`,
    /// ...) to author-level declarations of specificity zero (HTML §15).
    pub presentational_hints: bool,
    /// Apply the UA rules for form controls (`data/ua-controls.css`): font, border, padding,
    /// background and cursor of `input`, `button`, `select`, `textarea`, and
    /// `input[type=hidden] { display: none }`.
    pub form_controls: bool,
}

/// The style engine: the UA sheet, author sheets and the viewport.
#[derive(Debug)]
pub struct StyleEngine {
    viewport: Viewport,
    limits: CssLimits,
    ua_index: RuleIndex,
    controls_index: RuleIndex,
    sheets: Vec<Stylesheet>,
    options: StyleOptions,
    /// The user's preferences for `@media` (`prefers-reduced-motion`, css-animations
    /// design §4; `prefers-color-scheme`).
    prefs: crate::media::MediaPrefs,
}

/// A matched rule (or the `style=""` block) during the cascade.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Matched {
    /// 0 = UA, 1 = author.
    origin: u8,
    specificity: u32,
    /// 0 = UA sheet, 1.. = author sheets, `u16::MAX` = `style=""`.
    sheet: u16,
    rule: u32,
}

const INLINE: u16 = u16::MAX;
/// Sheet number of the form-control UA rules (UA origin, after every other UA-origin sheet).
const CONTROLS: u16 = u16::MAX - 1;
/// Sheet number of the presentational hints of the element being styled.
const HINTS: u16 = u16::MAX - 2;

/// Context for computing values of one element.
struct Ctx<'a> {
    parent: &'a ComputedStyle,
    root_font: i32,
    viewport: Viewport,
    /// The user's colour scheme (for the root's default text colour).
    scheme: crate::media::ColorScheme,
}

impl StyleEngine {
    /// An engine with the UA sheet and no author sheets.
    pub fn new(viewport: Viewport) -> Self {
        Self::with_limits(viewport, CssLimits::default())
    }

    /// An engine with explicit limits (used for `style=""` and `var()`).
    pub fn with_limits(viewport: Viewport, limits: CssLimits) -> Self {
        Self {
            viewport,
            limits,
            ua_index: RuleIndex::build(&ua_stylesheet().view()),
            controls_index: RuleIndex::build(&crate::generated::UA_CONTROLS_SHEET.view()),
            sheets: Vec::new(),
            options: StyleOptions::default(),
            prefs: crate::media::MediaPrefs::default(),
        }
    }

    /// Turn the optional parts of HTML rendering on or off (re-run
    /// [`StyleEngine::style_document`] afterwards).
    pub fn set_options(&mut self, options: StyleOptions) {
        self.options = options;
    }

    /// The current options.
    pub fn options(&self) -> StyleOptions {
        self.options
    }

    /// Add an author (or UA-origin) sheet; later sheets win ties.
    pub fn add_sheet(&mut self, sheet: Stylesheet) {
        if self.sheets.len() < (HINTS - 1) as usize {
            self.sheets.push(sheet);
        }
    }

    /// Change the viewport (re-run [`StyleEngine::style_document`] afterwards).
    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
    }

    /// Set the user's motion preference: `true` makes `@media (prefers-reduced-motion:
    /// reduce)` match (re-run [`StyleEngine::style_document`] afterwards).
    pub fn set_reduced_motion(&mut self, reduce: bool) {
        self.prefs.reduced_motion = reduce;
    }

    /// The motion preference ([`StyleEngine::set_reduced_motion`]).
    pub fn reduced_motion(&self) -> bool {
        self.prefs.reduced_motion
    }

    /// Set the user's colour scheme: `@media (prefers-color-scheme: …)` matches it, and a
    /// root element whose `color-scheme` allows it is drawn in it (re-run
    /// [`StyleEngine::style_document`] afterwards).
    pub fn set_color_scheme(&mut self, scheme: crate::media::ColorScheme) {
        self.prefs.color_scheme = scheme;
    }

    /// The colour scheme preference ([`StyleEngine::set_color_scheme`]).
    pub fn color_scheme(&self) -> crate::media::ColorScheme {
        self.prefs.color_scheme
    }

    /// All the user preferences media queries see.
    pub fn media_prefs(&self) -> crate::media::MediaPrefs {
        self.prefs
    }

    /// The current viewport.
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Number of author sheets added.
    pub fn sheet_count(&self) -> usize {
        self.sheets.len()
    }

    /// Which dynamic pseudo-classes (bits of [`crate::dynamic`]) any sheet uses: a state
    /// change outside this mask cannot change a computed style.
    pub fn dynamic_pseudo_classes(&self) -> u8 {
        let mut mask = dynamic_mask(&ua_stylesheet().view());
        for s in &self.sheets {
            mask |= dynamic_mask(&s.view());
        }
        mask
    }

    fn view(&self, sheet: u16) -> SheetView<'_> {
        if sheet == 0 {
            ua_stylesheet().view()
        } else if sheet == CONTROLS {
            crate::generated::UA_CONTROLS_SHEET.view()
        } else {
            match self.sheets.get(sheet as usize - 1) {
                Some(s) => s.view(),
                None => ua_stylesheet().view(),
            }
        }
    }

    /// Compute the style of every element (and give text nodes their parent's style),
    /// iteratively — no recursion over the depth of the DOM.
    pub fn style_document(&mut self, doc: &Document) -> Styles {
        self.style_document_with_state(doc, None)
    }

    /// [`StyleEngine::style_document`] with the dynamic pseudo-class state of the page
    /// (`:hover`, `:focus`, live `:checked`, ...; phase-3 design §8).
    pub fn style_document_with_state(
        &mut self,
        doc: &Document,
        state: Option<&ElementState>,
    ) -> Styles {
        let hints = self.options.presentational_hints;
        let mut pass = Pass::new(self, doc, state);
        let mut styles = Styles {
            hints,
            ..Styles::default()
        };
        // Stack of walk items (node, parent style, parent custom properties, depth, ...).
        let initial = Arc::new(ComputedStyle::initial());
        let empty_env = Arc::new(CustomEnv::default());
        let mut stack: Vec<WalkItem<'_>> = Vec::new();
        if let Some(root) = doc.get(doc.root()) {
            push_children(&mut stack, root, None, &empty_env, 0, false);
        }
        let mut counters = crate::content::Counters::default();
        while let Some(item) = stack.pop() {
            let WalkItem {
                node,
                parent,
                env,
                depth,
                hidden,
                after,
            } = item;
            if let Some(after_id) = after {
                // The `::after` of `node` (its last child): every descendant is styled.
                counters.enter(depth);
                if let Some(text) = pass.pseudo_text(&mut counters, node, after_id, depth) {
                    styles.pseudo.entry(node.id()).or_default()[1] =
                        Some((StyleId(after_id), text));
                }
                continue;
            }
            match node.kind() {
                NodeKind::Element => {
                    let parent_style = match parent {
                        Some(p) => pass
                            .groups
                            .get(p as usize)
                            .cloned()
                            .unwrap_or_else(|| initial.clone()),
                        None => initial.clone(),
                    };
                    let is_root = node
                        .parent()
                        .is_some_and(|p| p.kind() == NodeKind::Document);
                    let (id, child_env, keyframes) =
                        pass.style_element(node, parent, &parent_style, &env, is_root);
                    styles.set(node.id(), StyleId(id));
                    // Counters and generated content (CSS Lists 3 §4, CSS Generated Content 3
                    // §2): an element that is not rendered changes no counter.
                    let style = pass.groups.get(id as usize).cloned();
                    let hidden =
                        hidden || style.as_ref().is_none_or(|g| g.display == Display::None);
                    counters.enter(depth);
                    if !hidden {
                        if let Some(ops) = style.as_ref().and_then(|g| g.counters.clone()) {
                            counters.apply(&ops, depth);
                        }
                    }
                    let (before, after_style) = if hidden {
                        (None, None)
                    } else {
                        pass.style_pseudos(id, &child_env)
                    };
                    if let Some(b) = before {
                        counters.enter(depth + 1);
                        if let Some(text) = pass.pseudo_text(&mut counters, node, b, depth + 1) {
                            styles.pseudo.entry(node.id()).or_default()[0] =
                                Some((StyleId(b), text));
                        }
                    }
                    if let Some(a) = after_style {
                        stack.push(WalkItem {
                            node,
                            parent: Some(id),
                            env: child_env.clone(),
                            depth: depth + 1,
                            hidden,
                            after: Some(a),
                        });
                    }
                    styles.elements += 1;
                    if pass
                        .groups
                        .get(id as usize)
                        .is_some_and(|g| g.motion.is_some())
                    {
                        styles.motion.push((node.id(), keyframes));
                    }
                    push_children(&mut stack, node, Some(id), &child_env, depth + 1, hidden);
                }
                NodeKind::Text => {
                    if let Some(p) = parent {
                        styles.set(node.id(), StyleId(p));
                    }
                }
                NodeKind::DocumentFragment | NodeKind::Document => {
                    push_children(&mut stack, node, parent, &env, depth, hidden);
                }
                NodeKind::Comment | NodeKind::DocumentType => {}
            }
        }
        styles.groups = pass.groups;
        styles
    }
}

/// One item of the style engine's document walk.
struct WalkItem<'d> {
    node: NodeRef<'d>,
    /// Style group of the parent element.
    parent: Option<u32>,
    /// Custom properties of the parent element.
    env: Arc<CustomEnv>,
    /// Number of element ancestors (counter scopes).
    depth: u32,
    /// Inside an element with `display: none` (changes no counter, generates nothing).
    hidden: bool,
    /// `Some(style)`: the `::after` of `node` with that style, after its descendants.
    after: Option<u32>,
}

fn push_children<'d>(
    stack: &mut Vec<WalkItem<'d>>,
    node: NodeRef<'d>,
    parent: Option<u32>,
    env: &Arc<CustomEnv>,
    depth: u32,
    hidden: bool,
) {
    // Reverse order so that children are styled in document order.
    let mut c = node.last_child();
    while let Some(n) = c {
        stack.push(WalkItem {
            node: n,
            parent,
            env: env.clone(),
            depth,
            hidden,
            after: None,
        });
        c = n.prev_sibling();
    }
}

/// Key of the style-sharing cache: parent style, parent custom properties, matched rules.
#[derive(PartialEq, Eq, Hash)]
struct ShareKey {
    parent: u32,
    env: usize,
    root: bool,
    rules: Box<[(u16, u32, u32)]>,
}

/// Computed keyframes of one element (see [`Styles::motion_nodes`]).
type Keyframes = Option<crate::anim::ElementKeyframes>;

/// State of one `style_document` pass.
struct Pass<'e, 'd> {
    engine: &'e StyleEngine,
    matcher: Matcher<'d>,
    /// Per sheet (0 = UA), per media list: does it match the viewport?
    media_ok: Vec<Vec<bool>>,
    groups: Vec<Arc<ComputedStyle>>,
    intern: HashMap<Arc<ComputedStyle>, u32>,
    /// Value: (style, child custom properties, parent custom properties). The parent Arc is
    /// kept alive so its address (part of the key) cannot be reused within the pass.
    share: HashMap<ShareKey, (u32, Arc<CustomEnv>, Arc<CustomEnv>, Keyframes)>,
    inline: SheetData,
    hints: SheetData,
    scratch: SheetData,
    root_font: i32,
    matched: Vec<Matched>,
    /// Rules matched by the `::before` (`[0]`) and `::after` (`[1]`) of the element styled
    /// last.
    matched_pseudo: [Vec<Matched>; 2],
    /// Style-sharing cache of pseudo-elements: (element style, its custom properties,
    /// matched rules) → style. The value keeps the custom properties alive (their address
    /// is part of the key).
    pseudo_share: HashMap<PseudoShareKey, (u32, Arc<CustomEnv>)>,
}

impl<'e, 'd> Pass<'e, 'd> {
    fn new(engine: &'e StyleEngine, doc: &'d Document, state: Option<&'d ElementState>) -> Self {
        let w = engine.viewport.width as f64 / PX as f64;
        let h = engine.viewport.height as f64 / PX as f64;
        let mut media_ok = vec![Vec::new()];
        for s in &engine.sheets {
            let prefs = engine.prefs;
            media_ok.push(
                s.data
                    .media
                    .iter()
                    .map(|m| m.matches_with(w, h, prefs))
                    .collect(),
            );
        }
        Self {
            engine,
            matcher: Matcher::with_state(doc, state),
            media_ok,
            groups: Vec::new(),
            intern: HashMap::new(),
            share: HashMap::new(),
            inline: SheetData::default(),
            hints: SheetData::default(),
            scratch: SheetData::default(),
            root_font: MEDIUM_FONT_SIZE,
            matched: Vec::new(),
            matched_pseudo: [Vec::new(), Vec::new()],
            pseudo_share: HashMap::new(),
        }
    }

    fn rule_media_ok(&self, sheet: u16, view: &SheetView<'_>, media: R32) -> bool {
        let Some(ok) = self.media_ok.get(sheet as usize) else {
            return true;
        };
        view.media_refs
            .get(media.range())
            .unwrap_or(&[])
            .iter()
            .all(|&m| ok.get(m as usize).copied().unwrap_or(false))
    }

    /// Collect matching rules from one sheet into `self.matched`.
    fn collect(&mut self, sheet: u16, origin: u8, el: NodeRef<'d>) {
        let engine = self.engine;
        let view = engine.view(sheet);
        let index = if sheet == 0 {
            &engine.ua_index
        } else if sheet == CONTROLS {
            &engine.controls_index
        } else {
            match engine.sheets.get(sheet as usize - 1) {
                Some(s) => &s.index,
                None => return,
            }
        };
        let mut lists: Vec<&[crate::stylesheet::Entry]> = Vec::with_capacity(4);
        if let Some(id) = el.attr(atoms::ID) {
            if let Some(v) = index.by_id.get(id.to_ascii_lowercase().as_str()) {
                lists.push(v);
            }
        }
        if let Some(cls) = el.attr(atoms::CLASS) {
            for c in cls
                .split(|c: char| c.is_ascii_whitespace())
                .filter(|c| !c.is_empty())
            {
                if let Some(v) = index.by_class.get(c.to_ascii_lowercase().as_str()) {
                    lists.push(v);
                }
            }
        }
        if let Some(v) = index.by_tag.get(el.local_name()) {
            lists.push(v);
        }
        lists.push(&index.other);
        for list in lists {
            for e in list {
                let Some(rule) = view.rules.get(e.rule as usize) else {
                    continue;
                };
                let Some(sel) = view.selectors.get(e.selector as usize) else {
                    continue;
                };
                if !rule.media.range().is_empty() && !self.rule_media_ok(sheet, &view, rule.media) {
                    continue;
                }
                let m = Matched {
                    origin,
                    specificity: sel.specificity,
                    sheet,
                    rule: e.rule,
                };
                match crate::selector::selector_pseudo(&view, sel) {
                    0 => {
                        if self.matcher.matches(&view, sel, el) {
                            self.matched.push(m);
                        }
                    }
                    p => {
                        if self.matcher.matches_pseudo(&view, sel, el, p) {
                            if let Some(list) = self.matched_pseudo.get_mut(p as usize - 1) {
                                list.push(m);
                            }
                        }
                    }
                }
            }
        }
    }

    fn style_element(
        &mut self,
        el: NodeRef<'d>,
        parent_id: Option<u32>,
        parent: &Arc<ComputedStyle>,
        parent_env: &Arc<CustomEnv>,
        is_root: bool,
    ) -> (u32, Arc<CustomEnv>, Keyframes) {
        self.matched.clear();
        self.matched_pseudo[0].clear();
        self.matched_pseudo[1].clear();
        self.collect(0, 0, el);
        if self.engine.options.form_controls {
            self.collect(CONTROLS, 0, el);
        }
        for i in 0..self.engine.sheets.len() {
            let origin = match self.engine.sheets[i].origin {
                Origin::UserAgent => 0,
                Origin::Author => 1,
            };
            self.collect(i as u16 + 1, origin, el);
        }
        self.matched.sort();
        // A rule matched by several of its selectors counts once (the cascade position is
        // the same for all of its entries, which are adjacent after the sort).
        self.matched
            .dedup_by(|a, b| a.sheet == b.sheet && a.rule == b.rule);
        let style_attr = if el.namespace() == Namespace::Html || el.namespace() == Namespace::Svg {
            el.attr(atoms::STYLE)
        } else {
            None
        };
        self.hints.clear();
        let hints_range = if self.engine.options.presentational_hints {
            presentational::collect(el, &mut self.hints)
        } else if el.namespace() == Namespace::Svg {
            // SVG presentation attributes are not optional hints.
            presentational::svg_presentation(el, &mut self.hints)
        } else {
            R32::EMPTY
        };
        // Elements with hints or `style=""` are not shared: the share key has no attributes.
        let key = if style_attr.is_none() && hints_range.range().is_empty() {
            let mut rules: Vec<(u16, u32, u32)> = self
                .matched
                .iter()
                .map(|m| (m.sheet, m.rule, m.specificity))
                .collect();
            rules.sort_unstable();
            let k = ShareKey {
                parent: parent_id.unwrap_or(u32::MAX),
                env: Arc::as_ptr(parent_env) as usize,
                root: is_root,
                rules: rules.into_boxed_slice(),
            };
            if let Some((id, env, _, kf)) = self.share.get(&k) {
                return (*id, env.clone(), kf.clone());
            }
            Some(k)
        } else {
            None
        };
        // Re-sort by cascade order: origin, specificity, sheet, rule.
        self.matched
            .sort_by_key(|m| (m.origin, m.specificity, m.sheet, m.rule));
        self.inline.clear();
        let inline_range = match style_attr {
            Some(css) => parse_style_attribute(&mut self.inline, css, &self.engine.limits),
            None => R32::EMPTY,
        };

        // Cascade.
        let mut cascaded: [Option<(Value, u16)>; PROP_COUNT] = [None; PROP_COUNT];
        // The winning declaration is `!important` (keyframes do not override it).
        let mut important = [false; PROP_COUNT];
        let mut custom: Vec<(R32, u16, Value)> = Vec::new();
        let engine = self.engine;
        let inline_view = self.inline.view();
        let hints_view = self.hints.view();
        let view_of = |s: u16| -> SheetView<'_> {
            if s == INLINE {
                inline_view
            } else if s == HINTS {
                hints_view
            } else {
                engine.view(s)
            }
        };
        let mut apply = |d: &Decl, src: u16, custom: &mut Vec<(R32, u16, Value)>| match d.target {
            Target::Prop(p) => {
                cascaded[p as usize] = Some((d.value, src));
                important[p as usize] = d.important;
            }
            Target::Custom(name) => custom.push((name, src, d.value)),
        };
        let decls_of = |m: &Matched| -> (&[Decl], u16) {
            let v = view_of(m.sheet);
            match v.rules.get(m.rule as usize) {
                Some(r) => (v.decls(r.decls), m.sheet),
                None => (&[], m.sheet),
            }
        };
        // Normal declarations: UA, then presentational hints (author level, specificity 0,
        // before every author rule), then author, then `style=""`.
        let mut hints_done = false;
        for m in &self.matched {
            if m.origin == 1 && !hints_done {
                hints_done = true;
                for d in hints_view.decls(hints_range) {
                    apply(d, HINTS, &mut custom);
                }
            }
            let (ds, src) = decls_of(m);
            for d in ds.iter().filter(|d| !d.important) {
                apply(d, src, &mut custom);
            }
        }
        if !hints_done {
            for d in hints_view.decls(hints_range) {
                apply(d, HINTS, &mut custom);
            }
        }
        for d in inline_view
            .decls(inline_range)
            .iter()
            .filter(|d| !d.important)
        {
            apply(d, INLINE, &mut custom);
        }
        // Important: author, then `style=""`, then UA.
        for m in self.matched.iter().filter(|m| m.origin == 1) {
            let (ds, src) = decls_of(m);
            for d in ds.iter().filter(|d| d.important) {
                apply(d, src, &mut custom);
            }
        }
        for d in inline_view
            .decls(inline_range)
            .iter()
            .filter(|d| d.important)
        {
            apply(d, INLINE, &mut custom);
        }
        for m in self.matched.iter().filter(|m| m.origin == 0) {
            let (ds, src) = decls_of(m);
            for d in ds.iter().filter(|d| d.important) {
                apply(d, src, &mut custom);
            }
        }

        // Custom properties (last declaration of each name wins).
        let env = if custom.is_empty() {
            parent_env.clone()
        } else {
            let mut last: HashMap<&str, usize> = HashMap::new();
            let mut declared: Vec<(&str, CustomDecl<'_>)> = Vec::new();
            for (name, src, v) in &custom {
                let view = view_of(*src);
                let n = view.str(*name);
                let d = match v {
                    Value::Tokens(r) => CustomDecl::Tokens(view.tokens(*r)),
                    Value::Wide(Wide::Initial) => CustomDecl::Initial,
                    _ => CustomDecl::Inherit,
                };
                match last.get(n) {
                    Some(&i) => declared[i] = (n, d),
                    None => {
                        last.insert(n, declared.len());
                        declared.push((n, d));
                    }
                }
            }
            compute_env(parent_env, &declared, &engine.limits)
        };

        // Computed values.
        let ctx = Ctx {
            parent,
            root_font: self.root_font,
            viewport: engine.viewport,
            scheme: engine.prefs.color_scheme,
        };
        let s = compute_values(
            &cascaded,
            &view_of,
            &mut self.scratch,
            &env,
            &engine.limits,
            &ctx,
            is_root,
        );
        if is_root {
            self.root_font = s.font_size;
        }
        // Keyframe styles (css-animations design §2): the same cascade with each keyframe's
        // declarations after the normal ones and before `!important`.
        let keyframes = match s.motion.as_deref() {
            Some(m) if m.has_animations() => {
                let found: Vec<Option<(u16, usize)>> = m
                    .animation_name
                    .iter()
                    .map(|n| n.as_deref().and_then(|n| self.find_keyframes(n)))
                    .collect();
                let mut list: Vec<Option<Arc<crate::anim::Keyframes>>> = Vec::new();
                for f in found {
                    let Some((sheet, rule)) = f else {
                        list.push(None);
                        continue;
                    };
                    let kf = keyframe_styles(
                        &engine.sheets[sheet as usize - 1].data.keyframes[rule],
                        sheet,
                        &cascaded,
                        &important,
                        &view_of,
                        &mut self.scratch,
                        &env,
                        &engine.limits,
                        &ctx,
                        is_root,
                    );
                    list.push(Some(Arc::new(kf)));
                }
                Some(Arc::from(list))
            }
            _ => None,
        };
        let id = match self.intern.get(&s) {
            Some(&id) => id,
            None => {
                let id = self.groups.len() as u32;
                let a = Arc::new(s);
                self.groups.push(a.clone());
                self.intern.insert(a, id);
                id
            }
        };
        if let Some(k) = key {
            self.share
                .insert(k, (id, env.clone(), parent_env.clone(), keyframes.clone()));
        }
        (id, env, keyframes)
    }

    /// The styles of the `::before` and `::after` of the element styled last (style group
    /// `el_id`, custom properties `env`), when rules for them matched and they generate a box
    /// (`content` other than `normal`/`none`, `display` other than `none`).
    fn style_pseudos(&mut self, el_id: u32, env: &Arc<CustomEnv>) -> (Option<u32>, Option<u32>) {
        let before = self.style_pseudo(0, el_id, env);
        let after = self.style_pseudo(1, el_id, env);
        (before, after)
    }

    fn style_pseudo(
        &mut self,
        which: usize,
        el_id: u32,
        parent_env: &Arc<CustomEnv>,
    ) -> Option<u32> {
        let mut matched = std::mem::take(&mut self.matched_pseudo[which]);
        if matched.is_empty() {
            return None;
        }
        // Cascade order: origin, specificity, sheet, rule; a rule counts once.
        matched.sort();
        matched.dedup_by(|a, b| a.sheet == b.sheet && a.rule == b.rule);
        let key = (
            el_id,
            Arc::as_ptr(parent_env) as usize,
            matched
                .iter()
                .map(|m| (m.sheet, m.rule))
                .collect::<Box<[(u16, u32)]>>(),
        );
        let id = match self.pseudo_share.get(&key) {
            Some((id, _)) => *id,
            None => {
                let parent = self.groups.get(el_id as usize)?.clone();
                let s = self.cascade_pseudo(&matched, &parent, parent_env);
                let id = match self.intern.get(&s) {
                    Some(&id) => id,
                    None => {
                        let id = self.groups.len() as u32;
                        let a = Arc::new(s);
                        self.groups.push(a.clone());
                        self.intern.insert(a, id);
                        id
                    }
                };
                self.pseudo_share.insert(key, (id, parent_env.clone()));
                id
            }
        };
        self.matched_pseudo[which] = matched;
        let g = self.groups.get(id as usize)?;
        (g.content.is_some() && g.display != Display::None).then_some(id)
    }

    /// The cascade and computed values of a pseudo-element whose rules are `matched` (in
    /// cascade order) and whose originating element has style `parent`.
    fn cascade_pseudo(
        &mut self,
        matched: &[Matched],
        parent: &Arc<ComputedStyle>,
        parent_env: &Arc<CustomEnv>,
    ) -> ComputedStyle {
        let engine = self.engine;
        let mut cascaded: [Option<(Value, u16)>; PROP_COUNT] = [None; PROP_COUNT];
        let mut custom: Vec<(R32, u16, Value)> = Vec::new();
        let mut apply = |d: &Decl, src: u16| match d.target {
            Target::Prop(p) => cascaded[p as usize] = Some((d.value, src)),
            Target::Custom(name) => custom.push((name, src, d.value)),
        };
        let decls_of = |m: &Matched| -> &[Decl] {
            let v = engine.view(m.sheet);
            match v.rules.get(m.rule as usize) {
                Some(r) => v.decls(r.decls),
                None => &[],
            }
        };
        for m in matched {
            for d in decls_of(m).iter().filter(|d| !d.important) {
                apply(d, m.sheet);
            }
        }
        for m in matched.iter().filter(|m| m.origin == 1) {
            for d in decls_of(m).iter().filter(|d| d.important) {
                apply(d, m.sheet);
            }
        }
        for m in matched.iter().filter(|m| m.origin == 0) {
            for d in decls_of(m).iter().filter(|d| d.important) {
                apply(d, m.sheet);
            }
        }
        let env = if custom.is_empty() {
            parent_env.clone()
        } else {
            let mut last: HashMap<&str, usize> = HashMap::new();
            let mut declared: Vec<(&str, CustomDecl<'_>)> = Vec::new();
            for (name, src, v) in &custom {
                let view = engine.view(*src);
                let n = view.str(*name);
                let d = match v {
                    Value::Tokens(r) => CustomDecl::Tokens(view.tokens(*r)),
                    Value::Wide(Wide::Initial) => CustomDecl::Initial,
                    _ => CustomDecl::Inherit,
                };
                match last.get(n) {
                    Some(&i) => declared[i] = (n, d),
                    None => {
                        last.insert(n, declared.len());
                        declared.push((n, d));
                    }
                }
            }
            compute_env(parent_env, &declared, &engine.limits)
        };
        let ctx = Ctx {
            parent,
            root_font: self.root_font,
            viewport: engine.viewport,
            scheme: engine.prefs.color_scheme,
        };
        let view_of = |s: u16| -> SheetView<'_> { engine.view(s) };
        compute_values(
            &cascaded,
            &view_of,
            &mut self.scratch,
            &env,
            &engine.limits,
            &ctx,
            false,
        )
    }

    /// Apply the counter properties of pseudo-element style `id` (at `depth`) and resolve its
    /// `content` for originating element `el`.
    fn pseudo_text(
        &self,
        counters: &mut crate::content::Counters,
        el: NodeRef<'d>,
        id: u32,
        depth: u32,
    ) -> Option<Arc<str>> {
        let g = self.groups.get(id as usize)?;
        let list = g.content.as_deref()?;
        if let Some(ops) = g.counters.as_deref() {
            counters.apply(ops, depth);
        }
        let attr = |name: &str| -> Option<String> {
            el.attrs()
                .find(|a| a.ns == Namespace::None && a.name_str.eq_ignore_ascii_case(name))
                .map(|a| a.value.to_string())
        };
        Some(Arc::from(counters.resolve(list, &attr)))
    }

    /// The `@keyframes` rule named `name` that applies: the last one in the last sheet whose
    /// `@media` conditions match. Returns (sheet number, rule index).
    fn find_keyframes(&self, name: &str) -> Option<(u16, usize)> {
        for (i, sheet) in self.engine.sheets.iter().enumerate().rev() {
            let view = sheet.view();
            let sid = i as u16 + 1;
            for (r, kf) in sheet.data.keyframes.iter().enumerate().rev() {
                if &*kf.name == name
                    && (kf.media.range().is_empty() || self.rule_media_ok(sid, &view, kf.media))
                {
                    return Some((sid, r));
                }
            }
        }
        None
    }
}

/// Compute an element's values from its cascaded values.
#[allow(clippy::too_many_arguments)]
fn compute_values<'v>(
    cascaded: &[Option<(Value, u16)>; PROP_COUNT],
    view_of: &dyn Fn(u16) -> SheetView<'v>,
    scratch: &mut SheetData,
    env: &CustomEnv,
    limits: &CssLimits,
    ctx: &Ctx<'_>,
    is_root: bool,
) -> ComputedStyle {
    let parent = ctx.parent;
    let mut s = ComputedStyle::initial_with_family(parent.font_family.clone());
    s.inherit_from(parent);
    let order = [PropId::FontSize, PropId::ColorScheme, PropId::Color];
    let rest = ALL_PROPS.iter().copied().filter(|p| !order.contains(p));
    for p in order.into_iter().chain(rest) {
        if p == PropId::Color
            && is_root
            && s.color_scheme.used(ctx.scheme) == crate::media::ColorScheme::Dark
        {
            // The initial `color` is `CanvasText`, light on a dark canvas (CSS Color
            // Adjustment 1 §2.2): the root inherits it unless `color` is given.
            s.color = Rgba::WHITE;
        }
        if p == PropId::BorderTopColor {
            // `color` is computed by now; the initial border color is `currentcolor`.
            s.border_color = Sides::all(s.color);
        }
        if p == PropId::TextDecorationColor {
            // Initial value `currentcolor`, like the border colors.
            s.text_decoration_color = s.color;
        }
        let Some((v, src)) = cascaded[p as usize] else {
            continue;
        };
        let view = view_of(src);
        match v {
            Value::Pending { shorthand, tokens } => {
                let toks = view.tokens(tokens);
                match resolve_pending(scratch, p, shorthand, toks, env, limits) {
                    Some(v) => {
                        let sv = scratch.view();
                        apply_value(&mut s, p, v, &sv, ctx);
                    }
                    None => apply_value(&mut s, p, Value::Wide(Wide::Unset), &view, ctx),
                }
            }
            v => apply_value(&mut s, p, v, &view, ctx),
        }
    }
    finish(&mut s, parent, is_root);
    s
}

/// The computed keyframes of one `@keyframes` rule (from sheet `sheet`) for an element with
/// cascaded values `cascaded` (css-animations design §2).
#[allow(clippy::too_many_arguments)]
fn keyframe_styles<'v>(
    rule: &KeyframesRule,
    sheet: u16,
    cascaded: &[Option<(Value, u16)>; PROP_COUNT],
    important: &[bool; PROP_COUNT],
    view_of: &dyn Fn(u16) -> SheetView<'v>,
    scratch: &mut SheetData,
    env: &CustomEnv,
    limits: &CssLimits,
    ctx: &Ctx<'_>,
    is_root: bool,
) -> crate::anim::Keyframes {
    use crate::anim::{Keyframe, PropSet, is_motion_prop, keyframe_easing};
    let view = view_of(sheet);
    let mut frames: Vec<Keyframe> = Vec::with_capacity(rule.frames.len());
    let mut all = PropSet::default();
    for &(offset, decls) in &rule.frames {
        let mut c = *cascaded;
        let mut props = PropSet::default();
        let mut easing = None;
        for d in view.decls(decls) {
            let Target::Prop(p) = d.target else { continue };
            if p == PropId::AnimationTimingFunction {
                if let Value::Tokens(r) = d.value {
                    easing = keyframe_easing(view.tokens(r));
                }
                continue;
            }
            if is_motion_prop(p) || important[p as usize] {
                continue;
            }
            c[p as usize] = Some((d.value, sheet));
            props.insert(p);
        }
        let style = compute_values(&c, view_of, scratch, env, limits, ctx, is_root);
        all = all.union(props);
        frames.push(Keyframe {
            offset,
            style: Arc::new(style),
            props,
            easing,
        });
    }
    frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    crate::anim::Keyframes { frames, props: all }
}

/// Substitute `var()` and parse the result as the longhand `p` (or the shorthand it came
/// from). Values parsed here live in `scratch`.
fn resolve_pending(
    scratch: &mut SheetData,
    p: PropId,
    shorthand: Option<Sh>,
    toks: &[Item],
    env: &CustomEnv,
    limits: &CssLimits,
) -> Option<Value> {
    let items = substitute(toks, env, limits)?;
    scratch.clear();
    let (s, e) = props::trim(&items, 0, items.len());
    if s >= e {
        return None;
    }
    let mut tmp = SheetData::default();
    let ok = match shorthand {
        None => {
            let pname = crate::generated::PROP_NAMES[p as usize];
            props::parse_declaration(&mut tmp, pname, &items, s, e, false)
        }
        Some(sh) => {
            let mut out = Vec::new();
            let ok = props::parse_shorthand(scratch, sh, &items, s, e, &mut out);
            if ok {
                return out.into_iter().find(|(q, _)| *q == p).map(|(_, v)| v);
            }
            // `inherit` etc. as the whole shorthand value.
            let pname = shorthand_name(sh);
            props::parse_declaration(&mut tmp, pname, &items, s, e, false)
        }
    };
    if !ok {
        return None;
    }
    // Move the parsed value (and its strings/families) into scratch.
    *scratch = tmp;
    scratch
        .decls
        .iter()
        .find(|d| d.target == Target::Prop(p))
        .map(|d| d.value)
        .filter(|v| !matches!(v, Value::Pending { .. }))
}

fn shorthand_name(sh: Sh) -> &'static str {
    crate::generated::PROPERTY_LOOKUP
        .iter()
        .find(|(_, n)| *n == crate::generated::PropName::Short(sh))
        .map_or("", |(name, _)| name)
}

/// Length computation.
fn compute_len(v: f32, unit: Unit, em: i32, ctx: &Ctx<'_>) -> Length {
    let v = v as f64;
    let px = |f: f64| Length::Px(to_fixed(v * f));
    let fx = |x: i32| x as f64 / PX as f64;
    match unit {
        Unit::Px => px(1.0),
        Unit::Em => px(fx(em)),
        Unit::Rem => px(fx(ctx.root_font)),
        Unit::Ex | Unit::Ch => px(fx(em) * 0.5),
        Unit::Vw => px(fx(ctx.viewport.width) / 100.0),
        Unit::Vh => px(fx(ctx.viewport.height) / 100.0),
        Unit::Vmin => px(fx(ctx.viewport.width.min(ctx.viewport.height)) / 100.0),
        Unit::Vmax => px(fx(ctx.viewport.width.max(ctx.viewport.height)) / 100.0),
        Unit::Pt => px(96.0 / 72.0),
        Unit::Pc => px(16.0),
        Unit::In => px(96.0),
        Unit::Cm => px(96.0 / 2.54),
        Unit::Mm => px(96.0 / 25.4),
        Unit::Q => px(96.0 / 101.6),
        Unit::Percent => {
            let p = (v * PX as f64).round();
            let p = if p.is_nan() { 0.0 } else { p };
            Length::Percent(p.clamp(i32::MIN as f64, i32::MAX as f64) as i32)
        }
    }
}

/// A length-like value of a box property (`auto`, intrinsic keywords → `Auto`).
fn box_len(v: Value, em: i32, ctx: &Ctx<'_>) -> Option<Length> {
    match v {
        Value::Kw(Kw::Auto | Kw::None | Kw::MinContent | Kw::MaxContent | Kw::FitContent) => {
            Some(Length::Auto)
        }
        v => len_value(v, em, ctx),
    }
}

/// A `<length-percentage>` value (a length, a percentage or a computed math function).
fn len_value(v: Value, em: i32, ctx: &Ctx<'_>) -> Option<Length> {
    match v {
        Value::Len(x, u) => Some(compute_len(x, u, em, ctx)),
        Value::Mix(px, pct) => Some(Length::Calc(to_fixed(px as f64), to_fixed(pct as f64))),
        _ => None,
    }
}

/// Evaluate the math function `toks` for property `p` (CSS Values 4 §10.12): every unit but
/// `%` folds into px; percentages of the font size (`font-size`, `line-height`) fold too.
/// Properties that take no negative values clamp to 0. A value that does not evaluate is
/// invalid at computed-value time: `unset`.
fn calc_value(p: PropId, toks: &[crate::syntax::Item], s: &ComputedStyle, ctx: &Ctx<'_>) -> Value {
    use crate::calc::{self, Calc};
    use PropId as P;
    let em = if p == P::FontSize {
        ctx.parent.font_size
    } else {
        s.font_size
    };
    let to_px = |v: f64, u: Unit| match compute_len(v as f32, u, em, ctx) {
        Length::Px(x) => Some(x as f64 / PX as f64),
        _ => None,
    };
    let Some(Calc::Len { mut px, mut pct }) = calc::eval(toks, 0, &to_px) else {
        return Value::Wide(Wide::Unset);
    };
    if matches!(p, P::FontSize | P::LineHeight) {
        px += pct / 100.0 * em as f64 / PX as f64;
        pct = 0.0;
    }
    let nonneg = !matches!(
        p,
        P::Top
            | P::Right
            | P::Bottom
            | P::Left
            | P::MarginTop
            | P::MarginRight
            | P::MarginBottom
            | P::MarginLeft
            | P::TextIndent
            | P::VerticalAlign
            | P::LetterSpacing
    );
    // CSS Values 4 §10.12: clamp a result outside the property's range. With a percentage
    // part the sign is known only at used-value time; layout clamps sizes there.
    if nonneg && pct == 0.0 {
        px = px.max(0.0);
    }
    let f = |v: f64| v.clamp(-1e9, 1e9) as f32;
    if pct == 0.0 {
        Value::Len(f(px), Unit::Px)
    } else if px == 0.0 {
        Value::Len(f(pct), Unit::Percent)
    } else {
        Value::Mix(f(px), f(pct))
    }
}

fn family_list(view: &SheetView<'_>, r: R32) -> Arc<[FontFamily]> {
    view.families(r)
        .iter()
        .map(|f| match *f {
            Family::Generic(k) => match k {
                Kw::Serif | Kw::UiSerif => FontFamily::Serif,
                Kw::SansSerif | Kw::UiSansSerif | Kw::UiRounded => FontFamily::SansSerif,
                Kw::Monospace | Kw::UiMonospace => FontFamily::Monospace,
                Kw::Cursive => FontFamily::Cursive,
                Kw::Fantasy => FontFamily::Fantasy,
                Kw::SystemUi => FontFamily::SystemUi,
                _ => FontFamily::OtherGeneric,
            },
            Family::Named(s) => FontFamily::Named(view.str(s).into()),
        })
        .collect::<Vec<_>>()
        .into()
}

fn font_size_kw(k: Kw, parent: i32) -> Option<i32> {
    let px = |v: f64| to_fixed(v);
    Some(match k {
        Kw::XxSmall => px(9.0),
        Kw::XSmall => px(10.0),
        Kw::Small => px(13.0),
        Kw::Medium => px(16.0),
        Kw::Large => px(18.0),
        Kw::XLarge => px(24.0),
        Kw::XxLarge => px(32.0),
        Kw::XxxLarge => px(48.0),
        Kw::Smaller => to_fixed(parent as f64 / PX as f64 / 1.2),
        Kw::Larger => to_fixed(parent as f64 / PX as f64 * 1.2),
        _ => return None,
    })
}

fn bolder(w: u16) -> u16 {
    match w {
        0..=349 => 400,
        350..=549 => 700,
        550..=899 => 900,
        _ => w,
    }
}

fn lighter(w: u16) -> u16 {
    match w {
        0..=99 => w,
        100..=549 => 100,
        550..=749 => 400,
        _ => 700,
    }
}

fn border_style(k: Kw) -> Option<BorderStyle> {
    Some(match k {
        Kw::None => BorderStyle::None,
        Kw::Hidden => BorderStyle::Hidden,
        Kw::Dotted => BorderStyle::Dotted,
        Kw::Dashed => BorderStyle::Dashed,
        Kw::Solid => BorderStyle::Solid,
        Kw::Double => BorderStyle::Double,
        Kw::Groove => BorderStyle::Groove,
        Kw::Ridge => BorderStyle::Ridge,
        Kw::Inset => BorderStyle::Inset,
        Kw::Outset => BorderStyle::Outset,
        _ => return None,
    })
}

/// Copy one property's computed value from `src` to `dst`.
pub(crate) fn copy_prop(dst: &mut ComputedStyle, src: &ComputedStyle, p: PropId) {
    use PropId as P;
    match p {
        P::Display => {
            dst.display = src.display;
            dst.display_inside = src.display_inside;
        }
        P::Position => dst.position = src.position,
        P::Top => dst.inset.top = src.inset.top,
        P::Right => dst.inset.right = src.inset.right,
        P::Bottom => dst.inset.bottom = src.inset.bottom,
        P::Left => dst.inset.left = src.inset.left,
        P::Float => dst.float = src.float,
        P::Clear => dst.clear = src.clear,
        P::Width => {
            dst.width = src.width;
            dst.size_keywords.width = src.size_keywords.width;
        }
        P::Height => {
            dst.height = src.height;
            dst.size_keywords.height = src.size_keywords.height;
        }
        P::MinWidth => {
            dst.min_width = src.min_width;
            dst.size_keywords.min_width = src.size_keywords.min_width;
        }
        P::MinHeight => {
            dst.min_height = src.min_height;
            dst.size_keywords.min_height = src.size_keywords.min_height;
        }
        P::MaxWidth => {
            dst.max_width = src.max_width;
            dst.size_keywords.max_width = src.size_keywords.max_width;
        }
        P::MaxHeight => {
            dst.max_height = src.max_height;
            dst.size_keywords.max_height = src.size_keywords.max_height;
        }
        P::MarginTop => dst.margin.top = src.margin.top,
        P::MarginRight => dst.margin.right = src.margin.right,
        P::MarginBottom => dst.margin.bottom = src.margin.bottom,
        P::MarginLeft => dst.margin.left = src.margin.left,
        P::PaddingTop => dst.padding.top = src.padding.top,
        P::PaddingRight => dst.padding.right = src.padding.right,
        P::PaddingBottom => dst.padding.bottom = src.padding.bottom,
        P::PaddingLeft => dst.padding.left = src.padding.left,
        P::BorderTopWidth => dst.border_width.top = src.border_width.top,
        P::BorderRightWidth => dst.border_width.right = src.border_width.right,
        P::BorderBottomWidth => dst.border_width.bottom = src.border_width.bottom,
        P::BorderLeftWidth => dst.border_width.left = src.border_width.left,
        P::BorderTopStyle => dst.border_style.top = src.border_style.top,
        P::BorderRightStyle => dst.border_style.right = src.border_style.right,
        P::BorderBottomStyle => dst.border_style.bottom = src.border_style.bottom,
        P::BorderLeftStyle => dst.border_style.left = src.border_style.left,
        P::BorderTopColor => dst.border_color.top = src.border_color.top,
        P::BorderRightColor => dst.border_color.right = src.border_color.right,
        P::BorderBottomColor => dst.border_color.bottom = src.border_color.bottom,
        P::BorderLeftColor => dst.border_color.left = src.border_color.left,
        P::BoxSizing => dst.box_sizing = src.box_sizing,
        P::Color => dst.color = src.color,
        P::BackgroundColor => dst.background_color = src.background_color,
        P::FontFamily => dst.font_family = src.font_family.clone(),
        P::FontSize => dst.font_size = src.font_size,
        P::FontWeight => dst.font_weight = src.font_weight,
        P::FontStyle => dst.font_style = src.font_style,
        P::LineHeight => dst.line_height = src.line_height,
        P::TextAlign => dst.text_align = src.text_align,
        P::TextIndent => dst.text_indent = src.text_indent,
        P::TextDecorationLine => dst.text_decoration_line = src.text_decoration_line,
        P::WhiteSpace => dst.white_space = src.white_space,
        P::TextTransform => dst.text_transform = src.text_transform,
        P::TextWrapStyle => dst.text_wrap_style = src.text_wrap_style,
        P::LetterSpacing => dst.letter_spacing = src.letter_spacing,
        P::WordBreak => dst.word_break = src.word_break,
        P::OverflowWrap => dst.overflow_wrap = src.overflow_wrap,
        P::LineBreak => dst.line_break = src.line_break,
        P::ListStyleType => dst.list_style_type = src.list_style_type,
        P::Visibility => dst.visibility = src.visibility,
        P::OverflowX => dst.overflow_x = src.overflow_x,
        P::OverflowY => dst.overflow_y = src.overflow_y,
        P::ZIndex => dst.z_index = src.z_index,
        P::Opacity => dst.opacity = src.opacity,
        P::VerticalAlign => dst.vertical_align = src.vertical_align,
        P::TextDecorationColor => dst.text_decoration_color = src.text_decoration_color,
        P::FlexDirection => dst.flex_direction = src.flex_direction,
        P::FlexWrap => dst.flex_wrap = src.flex_wrap,
        P::FlexGrow => dst.flex_grow = src.flex_grow,
        P::FlexShrink => dst.flex_shrink = src.flex_shrink,
        P::FlexBasis => dst.flex_basis = src.flex_basis,
        P::JustifyContent => dst.justify_content = src.justify_content,
        P::AlignItems => dst.align_items = src.align_items,
        P::AlignSelf => dst.align_self = src.align_self,
        P::AlignContent => dst.align_content = src.align_content,
        P::Order => dst.order = src.order,
        P::RowGap => dst.row_gap = src.row_gap,
        P::ColumnGap => dst.column_gap = src.column_gap,
        P::BorderCollapse => dst.border_collapse = src.border_collapse,
        P::BorderSpacing => dst.border_spacing = src.border_spacing,
        P::TableLayout => dst.table_layout = src.table_layout,
        P::ColumnCount => dst.column_count = src.column_count,
        P::ColumnWidth => dst.column_width = src.column_width,
        P::ColumnFill => dst.column_fill = src.column_fill,
        P::ColorScheme => dst.color_scheme = src.color_scheme,
        P::CaptionSide => dst.caption_side = src.caption_side,
        P::EmptyCells => dst.empty_cells = src.empty_cells,
        P::AspectRatio => dst.aspect_ratio = src.aspect_ratio,
        P::Cursor => dst.cursor = src.cursor,
        P::PointerEvents => dst.pointer_events = src.pointer_events,
        P::GridTemplateColumns => dst.grid_template_columns = src.grid_template_columns.clone(),
        P::GridTemplateRows => dst.grid_template_rows = src.grid_template_rows.clone(),
        P::GridTemplateAreas => dst.grid_template_areas = src.grid_template_areas.clone(),
        P::GridAutoColumns => dst.grid_auto_columns = src.grid_auto_columns.clone(),
        P::GridAutoRows => dst.grid_auto_rows = src.grid_auto_rows.clone(),
        P::GridAutoFlow => dst.grid_auto_flow = src.grid_auto_flow,
        P::GridRowStart => dst.grid_row.0 = src.grid_row.0.clone(),
        P::GridRowEnd => dst.grid_row.1 = src.grid_row.1.clone(),
        P::GridColumnStart => dst.grid_column.0 = src.grid_column.0.clone(),
        P::GridColumnEnd => dst.grid_column.1 = src.grid_column.1.clone(),
        P::JustifyItems => dst.justify_items = src.justify_items,
        P::JustifySelf => dst.justify_self = src.justify_self,
        P::BackgroundImage => dst.background_image = src.background_image.clone(),
        // Kept inside the layers of `background-image`: copied layer by layer.
        P::BackgroundPosition
        | P::BackgroundSize
        | P::BackgroundRepeat
        | P::BackgroundOrigin
        | P::BackgroundClip => {
            let geometry = crate::decor::layer_places(&src.background_image);
            let which = crate::props::bg_longhand(p);
            if let Some(layers) =
                crate::decor::apply_bg_longhand(&dst.background_image, which, &geometry)
            {
                dst.background_image = layers;
            }
            // Like the layers, a source without layers or clip (the initial value, which the
            // `background` shorthand resets the longhand to) keeps the clip the shorthand set.
            if p == P::BackgroundClip
                && (!src.background_image.is_empty()
                    || src.background_clip != crate::decor::BgBox::Border)
            {
                dst.background_clip = src.background_clip;
            }
        }
        P::BoxShadow => dst.box_shadow = src.box_shadow.clone(),
        P::Transform | P::Translate | P::Rotate | P::Scale => {
            let i = transform_slot(p);
            dst.transforms[i] = src.transforms[i];
            dst.transforms_3d[i] = src.transforms_3d[i].clone();
        }
        P::TransformOrigin => dst.transform_origin = src.transform_origin,
        P::Perspective => dst.perspective = src.perspective,
        P::PerspectiveOrigin => dst.perspective_origin = src.perspective_origin,
        P::BackfaceVisibility => dst.backface_hidden = src.backface_hidden,
        P::BorderTopLeftRadius => dst.border_radius[0] = src.border_radius[0],
        P::BorderTopRightRadius => dst.border_radius[1] = src.border_radius[1],
        P::BorderBottomRightRadius => dst.border_radius[2] = src.border_radius[2],
        P::BorderBottomLeftRadius => dst.border_radius[3] = src.border_radius[3],
        P::AnimationName
        | P::AnimationDuration
        | P::AnimationTimingFunction
        | P::AnimationDelay
        | P::AnimationIterationCount
        | P::AnimationDirection
        | P::AnimationFillMode
        | P::AnimationPlayState
        | P::TransitionProperty
        | P::TransitionDuration
        | P::TransitionTimingFunction
        | P::TransitionDelay => copy_motion(dst, src, p),
        P::Fill
        | P::FillOpacity
        | P::FillRule
        | P::Stroke
        | P::StrokeWidth
        | P::StrokeOpacity
        | P::StrokeLinecap
        | P::StrokeLinejoin
        | P::StrokeMiterlimit => crate::svgpaint::copy(&mut dst.svg, &src.svg, p),
        P::Content => dst.content = src.content.clone(),
        P::CounterReset | P::CounterSet | P::CounterIncrement => {
            use crate::content::CounterOps;
            let take = |o: &Option<Arc<CounterOps>>| o.as_deref().cloned().unwrap_or_default();
            let mut ops = take(&dst.counters);
            let from = take(&src.counters);
            match p {
                P::CounterReset => ops.reset = from.reset,
                P::CounterSet => ops.set = from.set,
                _ => ops.increment = from.increment,
            }
            dst.counters = (!ops.is_empty()).then(|| Arc::new(ops));
        }
    }
}

/// Copy one `animation-*`/`transition-*` list (see [`crate::anim::Motion`]).
/// Index in [`ComputedStyle::transforms`] of `transform`, `translate`, `rotate`, `scale`.
fn transform_slot(p: PropId) -> usize {
    match p {
        PropId::Translate => 1,
        PropId::Rotate => 2,
        PropId::Scale => 3,
        _ => 0,
    }
}

fn copy_motion(dst: &mut ComputedStyle, src: &ComputedStyle, p: PropId) {
    use PropId as P;
    let from = src.motion.as_deref().cloned().unwrap_or_default();
    let mut m = dst.motion.as_deref().cloned().unwrap_or_default();
    match p {
        P::AnimationName => m.animation_name = from.animation_name,
        P::AnimationDuration => m.animation_duration = from.animation_duration,
        P::AnimationTimingFunction => m.animation_timing_function = from.animation_timing_function,
        P::AnimationDelay => m.animation_delay = from.animation_delay,
        P::AnimationIterationCount => m.animation_iteration_count = from.animation_iteration_count,
        P::AnimationDirection => m.animation_direction = from.animation_direction,
        P::AnimationFillMode => m.animation_fill_mode = from.animation_fill_mode,
        P::AnimationPlayState => m.animation_paused = from.animation_paused,
        P::TransitionProperty => m.transition_property = from.transition_property,
        P::TransitionDuration => m.transition_duration = from.transition_duration,
        P::TransitionTimingFunction => {
            m.transition_timing_function = from.transition_timing_function
        }
        P::TransitionDelay => m.transition_delay = from.transition_delay,
        _ => return,
    }
    dst.motion = (m != crate::anim::Motion::default()).then(|| Arc::new(m));
}

/// Largest `letter-spacing` magnitude kept (1/64 px): 1000 px.
const MAX_LETTER_SPACING: i32 = 1000 * PX;

/// Compute one decoration longhand (its value is kept as items, see [`crate::decor`]).
fn apply_decor(
    s: &mut ComputedStyle,
    p: PropId,
    v: Value,
    view: &SheetView<'_>,
    em: i32,
    ctx: &Ctx<'_>,
) {
    use crate::decor;
    use PropId as P;
    let Value::Tokens(r) = v else { return };
    let t = view.tokens(r);
    let len = |items: &[crate::syntax::Item], k: usize| grid_len(items, k, em, ctx);
    let current = s.color;
    let color = |items: &[crate::syntax::Item], k: usize| match crate::color::parse_one(items, k)? {
        crate::color::Color::CurrentColor => Some(current),
        c => c.to_rgba(),
    };
    match p {
        P::BackgroundImage => {
            if let Some(list) = decor::parse_images(t, 0, t.len(), true, &len, &color) {
                s.background_image = if list.iter().all(Option::is_none) {
                    decor::no_images()
                } else {
                    Arc::from(list)
                };
                s.background_clip = decor::final_layer_clip(t, 0, t.len());
            }
        }
        P::BackgroundPosition
        | P::BackgroundSize
        | P::BackgroundRepeat
        | P::BackgroundOrigin
        | P::BackgroundClip => {
            let which = crate::props::bg_longhand(p);
            if let Some(values) = decor::parse_bg_longhand(which, t, 0, t.len(), &len) {
                if which == decor::BgLonghand::Clip {
                    // The final layer's (a `none` image is a layer too).
                    let n = s.background_image.len().max(1);
                    s.background_clip = values[(n - 1) % values.len()].clip;
                }
                if let Some(layers) = decor::apply_bg_longhand(&s.background_image, which, &values)
                {
                    s.background_image = layers;
                }
            }
        }
        P::BoxShadow => {
            if let Some(list) = decor::parse_shadows(t, 0, t.len(), &len, &color, current) {
                s.box_shadow = if list.is_empty() {
                    decor::no_shadows()
                } else {
                    Arc::from(list)
                };
            }
        }
        P::BorderTopLeftRadius
        | P::BorderTopRightRadius
        | P::BorderBottomRightRadius
        | P::BorderBottomLeftRadius => {
            if let Some(r) = decor::parse_radius(t, 0, t.len(), &len) {
                let i = match p {
                    P::BorderTopLeftRadius => 0,
                    P::BorderTopRightRadius => 1,
                    P::BorderBottomRightRadius => 2,
                    _ => 3,
                };
                s.border_radius[i] = r;
            }
        }
        _ => {}
    }
}

/// A `<length-percentage>` inside a grid value at `items[k]`, computed: a dimension, a
/// percentage, `0` or a math function.
fn grid_len(items: &[crate::syntax::Item], k: usize, em: i32, ctx: &Ctx<'_>) -> Option<Length> {
    use crate::syntax::{Item, Token};
    if crate::calc::is_math(items, k) {
        let to_px = |v: f64, u: Unit| match compute_len(v as f32, u, em, ctx) {
            Length::Px(x) => Some(x as f64 / PX as f64),
            _ => None,
        };
        let crate::calc::Calc::Len { px, pct } = crate::calc::eval(items, k, &to_px)? else {
            return None;
        };
        let (px, pct) = (to_fixed(px), to_fixed(pct));
        return Some(match (px, pct) {
            (v, 0) => Length::Px(v),
            (0, p) => Length::Percent(p),
            (v, p) => Length::Calc(v, p),
        });
    }
    match items.get(k)? {
        Item::Token(Token::Dimension(n, u)) => {
            let unit = Unit::from_name(u)?;
            Some(compute_len(n.value as f32, unit, em, ctx))
        }
        Item::Token(Token::Percentage(n)) => {
            Some(compute_len(n.value as f32, Unit::Percent, em, ctx))
        }
        Item::Token(Token::Number(n)) if n.value == 0.0 => Some(Length::Px(0)),
        _ => None,
    }
}

/// Compute one grid longhand (its value is kept as items, see [`crate::grid`]). The keyword
/// `auto` comes from a placement shorthand's omitted part.
fn apply_grid(
    s: &mut ComputedStyle,
    p: PropId,
    v: Value,
    view: &SheetView<'_>,
    em: i32,
    ctx: &Ctx<'_>,
) {
    use crate::grid;
    use PropId as P;
    let line = |v: Value| match v {
        Value::Kw(Kw::Auto) => Some(grid::GridLine::Auto),
        Value::Tokens(r) => {
            let t = view.tokens(r);
            grid::parse_line(t, 0, t.len())
        }
        _ => None,
    };
    if matches!(
        p,
        P::GridRowStart | P::GridRowEnd | P::GridColumnStart | P::GridColumnEnd
    ) {
        if let Some(l) = line(v) {
            match p {
                P::GridRowStart => s.grid_row.0 = l,
                P::GridRowEnd => s.grid_row.1 = l,
                P::GridColumnStart => s.grid_column.0 = l,
                _ => s.grid_column.1 = l,
            }
        }
        return;
    }
    let Value::Tokens(r) = v else { return };
    let t = view.tokens(r);
    let len = |items: &[crate::syntax::Item], k: usize| grid_len(items, k, em, ctx);
    match p {
        P::GridTemplateColumns | P::GridTemplateRows => {
            if let Some(list) = grid::parse_tracks(t, 0, t.len(), &len) {
                if p == P::GridTemplateColumns {
                    s.grid_template_columns = list;
                } else {
                    s.grid_template_rows = list;
                }
            }
        }
        P::GridTemplateAreas => {
            if let Some(a) = grid::parse_areas(t, 0, t.len()) {
                s.grid_template_areas = a.map(Arc::new);
            }
        }
        P::GridAutoColumns | P::GridAutoRows => {
            if let Some(list) = grid::parse_auto_tracks(t, 0, t.len(), &len) {
                if p == P::GridAutoColumns {
                    s.grid_auto_columns = list;
                } else {
                    s.grid_auto_rows = list;
                }
            }
        }
        P::GridAutoFlow => {
            if let Some(f) = grid::parse_auto_flow(t, 0, t.len()) {
                s.grid_auto_flow = f;
            }
        }
        _ => {}
    }
}

/// `justify-items` / `justify-self` keyword (no `legacy`; `left`/`right` → `start`/`end`).
fn justify_kw(k: Kw) -> AlignItems {
    match k {
        Kw::Left => AlignItems::Start,
        Kw::Right => AlignItems::End,
        k => align_items(k),
    }
}

/// Apply one cascaded value of `p` to `s`.
fn apply_value(s: &mut ComputedStyle, p: PropId, v: Value, view: &SheetView<'_>, ctx: &Ctx<'_>) {
    use PropId as P;
    let v = match v {
        Value::Calc(r) => calc_value(p, view.tokens(r), s, ctx),
        v => v,
    };
    let wide = match v {
        Value::Wide(w) => Some(w),
        _ => None,
    };
    if let Some(w) = wide {
        let inherit = match w {
            Wide::Inherit => true,
            Wide::Initial => false,
            Wide::Unset => PROP_INHERITED[p as usize],
        };
        if inherit {
            copy_prop(s, ctx.parent, p);
        } else {
            let init = ComputedStyle::initial_with_family(ctx.parent.font_family.clone());
            copy_prop(s, &init, p);
            if p == P::BorderTopColor
                || p == P::BorderRightColor
                || p == P::BorderBottomColor
                || p == P::BorderLeftColor
            {
                // Initial border color is currentcolor.
                set_border_color(s, p, s.color);
            }
            if p == P::FontFamily {
                s.font_family = Arc::from(vec![FontFamily::SansSerif]);
            }
            if p == P::TextDecorationColor {
                s.text_decoration_color = s.color;
            }
        }
        return;
    }
    let em = s.font_size;
    let kw = match v {
        Value::Kw(k) => Some(k),
        _ => None,
    };
    match p {
        P::Display => {
            if let Some(k) = kw {
                s.display = match k {
                    Kw::Inline => Display::Inline,
                    Kw::InlineBlock | Kw::InlineFlex | Kw::InlineGrid | Kw::InlineTable => {
                        Display::InlineBlock
                    }
                    Kw::ListItem => Display::ListItem,
                    Kw::None => Display::None,
                    Kw::Ruby | Kw::RubyText | Kw::RubyBase | Kw::RunIn => Display::Inline,
                    _ => Display::Block,
                };
                s.display_inside = display_inside(k);
            }
        }
        P::Position => {
            if let Some(k) = kw {
                s.position = match k {
                    Kw::Relative => Position::Relative,
                    Kw::Absolute => Position::Absolute,
                    Kw::Fixed => Position::Fixed,
                    Kw::Sticky => Position::Sticky,
                    _ => Position::Static,
                };
            }
        }
        P::Top | P::Right | P::Bottom | P::Left => {
            if let Some(l) = box_len(v, em, ctx) {
                match p {
                    P::Top => s.inset.top = l,
                    P::Right => s.inset.right = l,
                    P::Bottom => s.inset.bottom = l,
                    _ => s.inset.left = l,
                }
            }
        }
        P::Float => {
            if let Some(k) = kw {
                s.float = match k {
                    Kw::Left | Kw::InlineStart => Float::Left,
                    Kw::Right | Kw::InlineEnd => Float::Right,
                    _ => Float::None,
                };
            }
        }
        P::Clear => {
            if let Some(k) = kw {
                s.clear = match k {
                    Kw::Left | Kw::InlineStart => Clear::Left,
                    Kw::Right | Kw::InlineEnd => Clear::Right,
                    Kw::Both => Clear::Both,
                    _ => Clear::None,
                };
            }
        }
        P::Width | P::Height | P::MinWidth | P::MinHeight | P::MaxWidth | P::MaxHeight => {
            if let Some(l) = box_len(v, em, ctx) {
                let kw = match v {
                    Value::Kw(Kw::MinContent) => Some(SizeKeyword::MinContent),
                    Value::Kw(Kw::MaxContent) => Some(SizeKeyword::MaxContent),
                    Value::Kw(Kw::FitContent) => Some(SizeKeyword::FitContent),
                    _ => None,
                };
                let k = &mut s.size_keywords;
                match p {
                    P::Width => (s.width, k.width) = (l, kw),
                    P::Height => (s.height, k.height) = (l, kw),
                    P::MinWidth => (s.min_width, k.min_width) = (l, kw),
                    P::MinHeight => (s.min_height, k.min_height) = (l, kw),
                    P::MaxWidth => (s.max_width, k.max_width) = (l, kw),
                    _ => (s.max_height, k.max_height) = (l, kw),
                }
            }
        }
        P::MarginTop | P::MarginRight | P::MarginBottom | P::MarginLeft => {
            if let Some(l) = box_len(v, em, ctx) {
                match p {
                    P::MarginTop => s.margin.top = l,
                    P::MarginRight => s.margin.right = l,
                    P::MarginBottom => s.margin.bottom = l,
                    _ => s.margin.left = l,
                }
            }
        }
        P::PaddingTop | P::PaddingRight | P::PaddingBottom | P::PaddingLeft => {
            if let Some(l) = len_value(v, em, ctx) {
                match p {
                    P::PaddingTop => s.padding.top = l,
                    P::PaddingRight => s.padding.right = l,
                    P::PaddingBottom => s.padding.bottom = l,
                    _ => s.padding.left = l,
                }
            }
        }
        P::BorderTopWidth | P::BorderRightWidth | P::BorderBottomWidth | P::BorderLeftWidth => {
            let w = match v {
                Value::Kw(Kw::Thin) => Some(PX),
                Value::Kw(Kw::Medium) => Some(MEDIUM_BORDER),
                Value::Kw(Kw::Thick) => Some(5 * PX),
                Value::Len(x, u) => match compute_len(x, u, em, ctx) {
                    Length::Px(w) => Some(w.max(0)),
                    _ => None,
                },
                _ => None,
            };
            if let Some(w) = w {
                match p {
                    P::BorderTopWidth => s.border_width.top = w,
                    P::BorderRightWidth => s.border_width.right = w,
                    P::BorderBottomWidth => s.border_width.bottom = w,
                    _ => s.border_width.left = w,
                }
            }
        }
        P::BorderTopStyle | P::BorderRightStyle | P::BorderBottomStyle | P::BorderLeftStyle => {
            if let Some(b) = kw.and_then(border_style) {
                match p {
                    P::BorderTopStyle => s.border_style.top = b,
                    P::BorderRightStyle => s.border_style.right = b,
                    P::BorderBottomStyle => s.border_style.bottom = b,
                    _ => s.border_style.left = b,
                }
            }
        }
        P::BorderTopColor | P::BorderRightColor | P::BorderBottomColor | P::BorderLeftColor => {
            let c = match v {
                Value::Color(c) => Some(c),
                Value::Kw(Kw::Currentcolor) => Some(s.color),
                _ => None,
            };
            if let Some(c) = c {
                set_border_color(s, p, c);
            }
        }
        P::BoxSizing => {
            if let Some(k) = kw {
                s.box_sizing = match k {
                    Kw::BorderBox => BoxSizing::BorderBox,
                    _ => BoxSizing::ContentBox,
                };
            }
        }
        P::Color => match v {
            Value::Color(c) => s.color = c,
            Value::Kw(Kw::Currentcolor) => s.color = ctx.parent.color,
            _ => {}
        },
        P::BackgroundColor => match v {
            Value::Color(c) => s.background_color = c,
            Value::Kw(Kw::Currentcolor) => s.background_color = s.color,
            _ => {}
        },
        P::FontFamily => {
            if let Value::Families(r) = v {
                let f = family_list(view, r);
                if !f.is_empty() {
                    s.font_family = f;
                }
            }
        }
        P::FontSize => {
            let parent = ctx.parent.font_size;
            let fs = match v {
                Value::Kw(k) => font_size_kw(k, parent),
                Value::Len(x, Unit::Percent) => {
                    Some(to_fixed(x as f64 / 100.0 * parent as f64 / PX as f64))
                }
                Value::Len(x, u) => match compute_len(x, u, parent, ctx) {
                    Length::Px(v) => Some(v),
                    _ => None,
                },
                _ => None,
            };
            if let Some(fs) = fs {
                s.font_size = fs.max(0);
            }
        }
        P::FontWeight => {
            let pw = ctx.parent.font_weight;
            let w = match v {
                Value::Num(n) => Some((n.round() as i32).clamp(1, 1000) as u16),
                Value::Kw(Kw::Normal) => Some(400),
                Value::Kw(Kw::Bold) => Some(700),
                Value::Kw(Kw::Bolder) => Some(bolder(pw)),
                Value::Kw(Kw::Lighter) => Some(lighter(pw)),
                _ => None,
            };
            if let Some(w) = w {
                s.font_weight = w;
            }
        }
        P::FontStyle => {
            if let Some(k) = kw {
                s.font_style = match k {
                    Kw::Italic => FontStyle::Italic,
                    Kw::Oblique => FontStyle::Oblique,
                    _ => FontStyle::Normal,
                };
            }
        }
        P::LineHeight => match v {
            Value::Kw(Kw::Normal) => s.line_height = LineHeight::Normal,
            Value::Num(n) => {
                let x = (n as f64 * LineHeight::NUMBER_SCALE as f64).round();
                s.line_height = LineHeight::Number(x.clamp(0.0, (1u32 << 30) as f64) as i32);
            }
            Value::Len(x, Unit::Percent) => {
                s.line_height = LineHeight::Px(to_fixed(x as f64 / 100.0 * em as f64 / PX as f64));
            }
            Value::Len(x, u) => {
                if let Length::Px(px) = compute_len(x, u, em, ctx) {
                    s.line_height = LineHeight::Px(px.max(0));
                }
            }
            _ => {}
        },
        P::TextAlign => {
            if let Some(k) = kw {
                s.text_align = match k {
                    Kw::Start => TextAlign::Start,
                    Kw::End => TextAlign::End,
                    Kw::Left => TextAlign::Left,
                    Kw::Right => TextAlign::Right,
                    Kw::Center => TextAlign::Center,
                    Kw::Justify => TextAlign::Justify,
                    _ => ctx.parent.text_align,
                };
            }
        }
        P::TextIndent => {
            if let Some(l) = len_value(v, em, ctx) {
                s.text_indent = l;
            }
        }
        P::TextDecorationLine => {
            if let Value::Deco(d) = v {
                s.text_decoration_line = TextDecorationLine(d);
            }
        }
        P::TextTransform => {
            if let Some(k) = kw {
                s.text_transform = match k {
                    Kw::Uppercase => TextTransform::Uppercase,
                    Kw::Lowercase => TextTransform::Lowercase,
                    Kw::Capitalize => TextTransform::Capitalize,
                    _ => TextTransform::None,
                };
            }
        }
        P::TextWrapStyle => {
            if let Some(k) = kw {
                s.text_wrap_style = match k {
                    Kw::Balance => TextWrapStyle::Balance,
                    Kw::Stable => TextWrapStyle::Stable,
                    Kw::Pretty => TextWrapStyle::Pretty,
                    _ => TextWrapStyle::Auto,
                };
            }
        }
        P::LetterSpacing => {
            if kw == Some(Kw::Normal) {
                s.letter_spacing = 0;
            } else if let Some(Length::Px(v)) = len_value(v, em, ctx) {
                s.letter_spacing = v.clamp(-MAX_LETTER_SPACING, MAX_LETTER_SPACING);
            }
        }
        P::WhiteSpace => {
            if let Some(k) = kw {
                s.white_space = match k {
                    Kw::Pre => WhiteSpace::Pre,
                    Kw::Nowrap => WhiteSpace::Nowrap,
                    Kw::PreWrap => WhiteSpace::PreWrap,
                    Kw::PreLine => WhiteSpace::PreLine,
                    Kw::BreakSpaces => WhiteSpace::BreakSpaces,
                    _ => WhiteSpace::Normal,
                };
            }
        }
        P::WordBreak => {
            if let Some(k) = kw {
                s.word_break = match k {
                    Kw::BreakAll => WordBreak::BreakAll,
                    Kw::KeepAll => WordBreak::KeepAll,
                    Kw::BreakWord => WordBreak::BreakWord,
                    _ => WordBreak::Normal,
                };
            }
        }
        P::OverflowWrap => {
            if let Some(k) = kw {
                s.overflow_wrap = match k {
                    Kw::BreakWord => OverflowWrap::BreakWord,
                    Kw::Anywhere => OverflowWrap::Anywhere,
                    _ => OverflowWrap::Normal,
                };
            }
        }
        P::LineBreak => {
            if let Some(k) = kw {
                s.line_break = match k {
                    Kw::Loose => LineBreak::Loose,
                    Kw::Normal => LineBreak::Normal,
                    Kw::Strict => LineBreak::Strict,
                    Kw::Anywhere => LineBreak::Anywhere,
                    _ => LineBreak::Auto,
                };
            }
        }
        P::ListStyleType => {
            if let Some(k) = kw {
                s.list_style_type = match k {
                    Kw::Circle => ListStyleType::Circle,
                    Kw::Square => ListStyleType::Square,
                    Kw::Decimal => ListStyleType::Decimal,
                    Kw::DecimalLeadingZero => ListStyleType::DecimalLeadingZero,
                    Kw::Thai => ListStyleType::Thai,
                    Kw::LowerAlpha | Kw::LowerLatin => ListStyleType::LowerAlpha,
                    Kw::UpperAlpha | Kw::UpperLatin => ListStyleType::UpperAlpha,
                    Kw::LowerRoman => ListStyleType::LowerRoman,
                    Kw::UpperRoman => ListStyleType::UpperRoman,
                    Kw::None => ListStyleType::None,
                    _ => ListStyleType::Disc,
                };
            }
        }
        P::Visibility => {
            if let Some(k) = kw {
                s.visibility = match k {
                    Kw::Hidden => Visibility::Hidden,
                    Kw::Collapse => Visibility::Collapse,
                    _ => Visibility::Visible,
                };
            }
        }
        P::OverflowX | P::OverflowY => {
            if let Some(k) = kw {
                let o = match k {
                    Kw::Hidden => Overflow::Hidden,
                    Kw::Clip => Overflow::Clip,
                    Kw::Scroll => Overflow::Scroll,
                    Kw::Auto => Overflow::Auto,
                    _ => Overflow::Visible,
                };
                if p == P::OverflowX {
                    s.overflow_x = o;
                } else {
                    s.overflow_y = o;
                }
            }
        }
        P::ZIndex => match v {
            Value::Kw(Kw::Auto) => s.z_index = None,
            Value::Int(i) => s.z_index = Some(i),
            _ => {}
        },
        P::Order => {
            if let Value::Int(i) = v {
                s.order = i;
            }
        }
        P::Opacity => {
            if let Value::Num(n) = v {
                s.opacity = opacity_alpha(n);
            }
        }
        P::VerticalAlign => match v {
            Value::Kw(k) => {
                s.vertical_align = match k {
                    Kw::Sub => VerticalAlign::Sub,
                    Kw::Super => VerticalAlign::Super,
                    Kw::TextTop => VerticalAlign::TextTop,
                    Kw::TextBottom => VerticalAlign::TextBottom,
                    Kw::Middle => VerticalAlign::Middle,
                    Kw::Top => VerticalAlign::Top,
                    Kw::Bottom => VerticalAlign::Bottom,
                    _ => VerticalAlign::Baseline,
                }
            }
            v @ (Value::Len(..) | Value::Mix(..)) => {
                if let Some(l) = len_value(v, em, ctx) {
                    s.vertical_align = VerticalAlign::Length(l);
                }
            }
            _ => {}
        },
        P::TextDecorationColor => match v {
            Value::Color(c) => s.text_decoration_color = c,
            Value::Kw(Kw::Currentcolor) => s.text_decoration_color = s.color,
            _ => {}
        },
        P::FlexDirection => {
            if let Some(k) = kw {
                s.flex_direction = match k {
                    Kw::RowReverse => FlexDirection::RowReverse,
                    Kw::Column => FlexDirection::Column,
                    Kw::ColumnReverse => FlexDirection::ColumnReverse,
                    _ => FlexDirection::Row,
                };
            }
        }
        P::FlexWrap => {
            if let Some(k) = kw {
                s.flex_wrap = match k {
                    Kw::Wrap => FlexWrap::Wrap,
                    Kw::WrapReverse => FlexWrap::WrapReverse,
                    _ => FlexWrap::Nowrap,
                };
            }
        }
        P::FlexGrow | P::FlexShrink => {
            if let Value::Num(n) = v {
                let f = flex_factor(n);
                if p == P::FlexGrow {
                    s.flex_grow = f;
                } else {
                    s.flex_shrink = f;
                }
            }
        }
        P::FlexBasis => match v {
            Value::Kw(k) => {
                s.flex_basis = match k {
                    Kw::Content => FlexBasis::Content,
                    Kw::MinContent => FlexBasis::MinContent,
                    Kw::MaxContent => FlexBasis::MaxContent,
                    Kw::FitContent => FlexBasis::FitContent,
                    _ => FlexBasis::Auto,
                }
            }
            v @ (Value::Len(..) | Value::Mix(..)) => {
                let l = match len_value(v, em, ctx) {
                    Some(Length::Px(v)) => Length::Px(v.max(0)),
                    Some(l) => l,
                    None => Length::Auto,
                };
                s.flex_basis = FlexBasis::Length(l);
            }
            _ => {}
        },
        P::JustifyContent => {
            if let Some(k) = kw {
                s.justify_content = match k {
                    Kw::FlexStart => JustifyContent::FlexStart,
                    Kw::FlexEnd => JustifyContent::FlexEnd,
                    Kw::Center => JustifyContent::Center,
                    Kw::SpaceBetween => JustifyContent::SpaceBetween,
                    Kw::SpaceAround => JustifyContent::SpaceAround,
                    Kw::SpaceEvenly => JustifyContent::SpaceEvenly,
                    Kw::Stretch => JustifyContent::Stretch,
                    Kw::Start => JustifyContent::Start,
                    Kw::End => JustifyContent::End,
                    Kw::Left => JustifyContent::Left,
                    Kw::Right => JustifyContent::Right,
                    _ => JustifyContent::Normal,
                };
            }
        }
        P::AlignItems => {
            if let Some(k) = kw {
                s.align_items = align_items(k);
            }
        }
        P::AlignSelf => {
            if let Some(k) = kw {
                s.align_self = (k != Kw::Auto).then(|| align_items(k));
            }
        }
        P::AlignContent => {
            if let Some(k) = kw {
                s.align_content = match k {
                    Kw::FlexStart => AlignContent::FlexStart,
                    Kw::FlexEnd => AlignContent::FlexEnd,
                    Kw::Center => AlignContent::Center,
                    Kw::SpaceBetween => AlignContent::SpaceBetween,
                    Kw::SpaceAround => AlignContent::SpaceAround,
                    Kw::SpaceEvenly => AlignContent::SpaceEvenly,
                    Kw::Stretch => AlignContent::Stretch,
                    Kw::Start => AlignContent::Start,
                    Kw::End => AlignContent::End,
                    Kw::Baseline => AlignContent::Baseline,
                    Kw::LastBaseline => AlignContent::LastBaseline,
                    _ => AlignContent::Normal,
                };
            }
        }
        P::RowGap | P::ColumnGap => {
            let g = match v {
                Value::Kw(Kw::Normal) => Some(Length::Auto),
                v @ (Value::Len(..) | Value::Mix(..)) => match len_value(v, em, ctx) {
                    Some(Length::Px(v)) => Some(Length::Px(v.max(0))),
                    l => l,
                },
                _ => None,
            };
            if let Some(g) = g {
                if p == P::RowGap {
                    s.row_gap = g;
                } else {
                    s.column_gap = g;
                }
            }
        }
        P::BorderCollapse => {
            if let Some(k) = kw {
                s.border_collapse = match k {
                    Kw::Collapse => BorderCollapse::Collapse,
                    _ => BorderCollapse::Separate,
                };
            }
        }
        P::BorderSpacing => {
            if let Value::Pair(x1, u1, x2, u2) = v {
                let px = |x, u| match compute_len(x, u, em, ctx) {
                    Length::Px(v) => v.max(0),
                    _ => 0,
                };
                s.border_spacing = (px(x1, u1), px(x2, u2));
            }
        }
        P::TableLayout => {
            if let Some(k) = kw {
                s.table_layout = match k {
                    Kw::Fixed => TableLayout::Fixed,
                    _ => TableLayout::Auto,
                };
            }
        }
        P::CaptionSide => {
            if let Some(k) = kw {
                s.caption_side = match k {
                    Kw::Bottom => CaptionSide::Bottom,
                    _ => CaptionSide::Top,
                };
            }
        }
        P::ColumnCount => match v {
            Value::Kw(Kw::Auto) => s.column_count = None,
            Value::Int(i) if i >= 1 => {
                s.column_count = Some((i as u32).min(crate::computed::MAX_COLUMN_COUNT));
            }
            _ => {}
        },
        P::ColumnWidth => match v {
            Value::Kw(Kw::Auto) => s.column_width = Length::Auto,
            v @ (Value::Len(..) | Value::Mix(..)) => {
                if let Some(Length::Px(px)) = len_value(v, em, ctx) {
                    s.column_width = Length::Px(px.max(0));
                }
            }
            _ => {}
        },
        P::ColorScheme => {
            if let Value::Int(bits) = v {
                s.color_scheme = ColorSchemes {
                    light: bits & 1 != 0,
                    dark: bits & 2 != 0,
                    only: bits & 4 != 0,
                };
            }
        }
        P::ColumnFill => {
            if let Some(k) = kw {
                s.column_fill = match k {
                    Kw::Auto => ColumnFill::Auto,
                    _ => ColumnFill::Balance,
                };
            }
        }
        P::EmptyCells => {
            if let Some(k) = kw {
                s.empty_cells = match k {
                    Kw::Hide => EmptyCells::Hide,
                    _ => EmptyCells::Show,
                };
            }
        }
        P::AspectRatio => match v {
            Value::Kw(Kw::Auto) => s.aspect_ratio = AspectRatio::AUTO,
            Value::Ratio(w, h, auto) => {
                s.aspect_ratio = AspectRatio {
                    auto,
                    ratio: ratio_fixed(w, h),
                }
            }
            _ => {}
        },
        P::Cursor => {
            if let Some(k) = kw {
                s.cursor = cursor_kw(k);
            }
        }
        P::GridTemplateColumns
        | P::GridTemplateRows
        | P::GridTemplateAreas
        | P::GridAutoColumns
        | P::GridAutoRows
        | P::GridAutoFlow
        | P::GridRowStart
        | P::GridRowEnd
        | P::GridColumnStart
        | P::GridColumnEnd => apply_grid(s, p, v, view, em, ctx),
        P::BackgroundImage
        | P::BackgroundPosition
        | P::BackgroundSize
        | P::BackgroundRepeat
        | P::BackgroundOrigin
        | P::BackgroundClip
        | P::BoxShadow
        | P::BorderTopLeftRadius
        | P::BorderTopRightRadius
        | P::BorderBottomRightRadius
        | P::BorderBottomLeftRadius => apply_decor(s, p, v, view, em, ctx),
        P::Fill
        | P::FillOpacity
        | P::FillRule
        | P::Stroke
        | P::StrokeWidth
        | P::StrokeOpacity
        | P::StrokeLinecap
        | P::StrokeLinejoin
        | P::StrokeMiterlimit => {
            let Value::Tokens(r) = v else { return };
            let items = view.tokens(r);
            let len = |items: &[crate::syntax::Item], k: usize| grid_len(items, k, em, ctx);
            crate::svgpaint::apply(&mut s.svg, p, items, 0, items.len(), &len);
        }
        P::Transform | P::Translate | P::Rotate | P::Scale => {
            use crate::transform as t;
            let Value::Tokens(r) = v else { return };
            let items = view.tokens(r);
            let n = items.len();
            let len = |items: &[crate::syntax::Item], k: usize| grid_len(items, k, em, ctx);
            let v = match p {
                P::Transform => t::parse_transform_3d(items, 0, n, &len),
                P::Translate => t::parse_translate_3d(items, 0, n, &len),
                P::Rotate => t::parse_rotate_3d(items, 0, n),
                _ => t::parse_scale_3d(items, 0, n),
            };
            if let Some(v) = v {
                let i = transform_slot(p);
                s.transforms[i] = v.flat;
                s.transforms_3d[i] = v.ops;
            }
        }
        P::TransformOrigin | P::PerspectiveOrigin => {
            let Value::Tokens(r) = v else { return };
            let items = view.tokens(r);
            let len = |items: &[crate::syntax::Item], k: usize| grid_len(items, k, em, ctx);
            let z = p == P::TransformOrigin;
            if let Some(o) = crate::transform::parse_origin(items, 0, items.len(), &len, z) {
                if z {
                    s.transform_origin = o;
                } else {
                    s.perspective_origin = o;
                }
            }
        }
        P::Perspective => {
            let Value::Tokens(r) = v else { return };
            let items = view.tokens(r);
            let len = |items: &[crate::syntax::Item], k: usize| grid_len(items, k, em, ctx);
            if let Some(d) = crate::transform::parse_perspective(items, 0, items.len(), &len) {
                s.perspective = d;
            }
        }
        P::BackfaceVisibility => {
            if let Some(k) = kw {
                s.backface_hidden = k == Kw::Hidden;
            }
        }
        P::JustifyItems => {
            if let Some(k) = kw {
                s.justify_items = justify_kw(k);
            }
        }
        P::JustifySelf => {
            if let Some(k) = kw {
                s.justify_self = (k != Kw::Auto).then(|| justify_kw(k));
            }
        }
        P::PointerEvents => {
            if let Some(k) = kw {
                s.pointer_events = match k {
                    Kw::None => PointerEvents::None,
                    _ => PointerEvents::Auto,
                };
            }
        }
        P::AnimationName
        | P::AnimationDuration
        | P::AnimationTimingFunction
        | P::AnimationDelay
        | P::AnimationIterationCount
        | P::AnimationDirection
        | P::AnimationFillMode
        | P::AnimationPlayState
        | P::TransitionProperty
        | P::TransitionDuration
        | P::TransitionTimingFunction
        | P::TransitionDelay => {
            let Value::Tokens(r) = v else { return };
            let items = view.tokens(r);
            let mut m = s.motion.as_deref().cloned().unwrap_or_default();
            if crate::anim::apply_longhand(&mut m, p, items, 0, items.len()) {
                s.motion = (m != crate::anim::Motion::default()).then(|| Arc::new(m));
            }
        }
        P::Content => {
            let Value::Tokens(r) = v else { return };
            let items = view.tokens(r);
            if let Some(c) = crate::content::parse_content(items, 0, items.len()) {
                s.content = c;
            }
        }
        P::CounterReset | P::CounterSet | P::CounterIncrement => {
            use crate::content::CounterProp;
            let Value::Tokens(r) = v else { return };
            let items = view.tokens(r);
            let prop = match p {
                P::CounterReset => CounterProp::Reset,
                P::CounterSet => CounterProp::Set,
                _ => CounterProp::Increment,
            };
            let Some(list) = crate::content::parse_counter_list(items, 0, items.len(), prop) else {
                return;
            };
            let mut ops = s.counters.as_deref().cloned().unwrap_or_default();
            match prop {
                CounterProp::Reset => ops.reset = list,
                CounterProp::Set => ops.set = list,
                CounterProp::Increment => ops.increment = list,
            }
            s.counters = (!ops.is_empty()).then(|| Arc::new(ops));
        }
    }
}

/// The inner display type of a `display` keyword.
fn display_inside(k: Kw) -> DisplayInside {
    match k {
        Kw::FlowRoot => DisplayInside::FlowRoot,
        Kw::Flex | Kw::InlineFlex => DisplayInside::Flex,
        Kw::Grid | Kw::InlineGrid => DisplayInside::Grid,
        Kw::Table | Kw::InlineTable => DisplayInside::Table,
        Kw::TableRowGroup => DisplayInside::TableRowGroup,
        Kw::TableHeaderGroup => DisplayInside::TableHeaderGroup,
        Kw::TableFooterGroup => DisplayInside::TableFooterGroup,
        Kw::TableRow => DisplayInside::TableRow,
        Kw::TableCell => DisplayInside::TableCell,
        Kw::TableColumnGroup => DisplayInside::TableColumnGroup,
        Kw::TableColumn => DisplayInside::TableColumn,
        Kw::TableCaption => DisplayInside::TableCaption,
        Kw::Contents => DisplayInside::Contents,
        _ => DisplayInside::Flow,
    }
}

/// `opacity` (clamped to `[0, 1]`) as an alpha value; anything below 1 is at most 254.
fn opacity_alpha(n: f32) -> u8 {
    if n.is_nan() || n <= 0.0 {
        0
    } else if n >= 1.0 {
        255
    } else {
        ((n as f64 * 255.0).round() as i32).clamp(0, 254) as u8
    }
}

/// A non-negative flex factor in [`NUMBER_SCALE`] units, capped at [`MAX_FLEX_FACTOR`].
fn flex_factor(n: f32) -> i32 {
    let v = (n as f64 * NUMBER_SCALE as f64).round();
    if v.is_nan() {
        0
    } else {
        v.clamp(0.0, MAX_FLEX_FACTOR as f64) as i32
    }
}

/// `<ratio>` as two positive integers in [`AspectRatio::SCALE`] units; `None` if degenerate.
fn ratio_fixed(w: f32, h: f32) -> Option<(u32, u32)> {
    let side = |v: f32| -> Option<u32> {
        let x = (v as f64 * AspectRatio::SCALE as f64).round();
        (x >= 1.0 && x <= u32::MAX as f64).then_some(x as u32)
    };
    Some((side(w)?, side(h)?))
}

fn align_items(k: Kw) -> AlignItems {
    match k {
        Kw::Stretch => AlignItems::Stretch,
        Kw::FlexStart => AlignItems::FlexStart,
        Kw::FlexEnd => AlignItems::FlexEnd,
        Kw::Center => AlignItems::Center,
        Kw::Baseline => AlignItems::Baseline,
        Kw::LastBaseline => AlignItems::LastBaseline,
        Kw::Start => AlignItems::Start,
        Kw::End => AlignItems::End,
        Kw::SelfStart => AlignItems::SelfStart,
        Kw::SelfEnd => AlignItems::SelfEnd,
        _ => AlignItems::Normal,
    }
}

fn cursor_kw(k: Kw) -> Cursor {
    match k {
        Kw::Default => Cursor::Default,
        Kw::None => Cursor::None,
        Kw::ContextMenu => Cursor::ContextMenu,
        Kw::Help => Cursor::Help,
        Kw::Pointer => Cursor::Pointer,
        Kw::Progress => Cursor::Progress,
        Kw::Wait => Cursor::Wait,
        Kw::Cell => Cursor::Cell,
        Kw::Crosshair => Cursor::Crosshair,
        Kw::Text => Cursor::Text,
        Kw::VerticalText => Cursor::VerticalText,
        Kw::Alias => Cursor::Alias,
        Kw::Copy => Cursor::Copy,
        Kw::Move => Cursor::Move,
        Kw::NoDrop => Cursor::NoDrop,
        Kw::NotAllowed => Cursor::NotAllowed,
        Kw::Grab => Cursor::Grab,
        Kw::Grabbing => Cursor::Grabbing,
        Kw::AllScroll => Cursor::AllScroll,
        Kw::ColResize => Cursor::ColResize,
        Kw::RowResize => Cursor::RowResize,
        Kw::NResize => Cursor::NResize,
        Kw::EResize => Cursor::EResize,
        Kw::SResize => Cursor::SResize,
        Kw::WResize => Cursor::WResize,
        Kw::NeResize => Cursor::NeResize,
        Kw::NwResize => Cursor::NwResize,
        Kw::SeResize => Cursor::SeResize,
        Kw::SwResize => Cursor::SwResize,
        Kw::EwResize => Cursor::EwResize,
        Kw::NsResize => Cursor::NsResize,
        Kw::NeswResize => Cursor::NeswResize,
        Kw::NwseResize => Cursor::NwseResize,
        Kw::ZoomIn => Cursor::ZoomIn,
        Kw::ZoomOut => Cursor::ZoomOut,
        _ => Cursor::Auto,
    }
}

fn set_border_color(s: &mut ComputedStyle, p: PropId, c: Rgba) {
    match p {
        PropId::BorderTopColor => s.border_color.top = c,
        PropId::BorderRightColor => s.border_color.right = c,
        PropId::BorderBottomColor => s.border_color.bottom = c,
        _ => s.border_color.left = c,
    }
}

/// Fix-ups after all properties are computed: used border widths, blockification,
/// `float` of absolutely positioned boxes, initial `currentcolor` borders, the per-axis
/// `overflow` rule and the single-value `overflow` field.
fn finish(s: &mut ComputedStyle, parent: &ComputedStyle, is_root: bool) {
    let snap = |w: i32, st: BorderStyle| -> i32 {
        if matches!(st, BorderStyle::None | BorderStyle::Hidden) || w <= 0 {
            0
        } else if w < PX {
            PX
        } else {
            w / PX * PX
        }
    };
    s.border_width.top = snap(s.border_width.top, s.border_style.top);
    s.border_width.right = snap(s.border_width.right, s.border_style.right);
    s.border_width.bottom = snap(s.border_width.bottom, s.border_style.bottom);
    s.border_width.left = snap(s.border_width.left, s.border_style.left);
    if matches!(s.position, Position::Absolute | Position::Fixed) {
        s.float = Float::None;
    }
    let blockify = is_root
        || s.float != Float::None
        || matches!(s.position, Position::Absolute | Position::Fixed);
    s.static_block_level = matches!(s.position, Position::Absolute | Position::Fixed)
        && !matches!(s.display, Display::Inline | Display::InlineBlock);
    if blockify && matches!(s.display, Display::Inline | Display::InlineBlock) {
        s.display = Display::Block;
    }
    // Flex and grid items are blockified too (CSS Flexbox 1 §4, CSS Display 3 §2.7).
    let item = !is_root
        && parent.display != Display::None
        && matches!(
            parent.display_inside,
            DisplayInside::Flex | DisplayInside::Grid
        );
    if item && s.display != Display::None {
        if matches!(s.display, Display::Inline | Display::InlineBlock) {
            s.display = Display::Block;
        }
        if s.display_inside.is_internal_table() {
            s.display_inside = DisplayInside::Flow;
        }
    }
    // A blockified internal table box is a block (CSS 2.1 §9.7); a root `display: contents`
    // is a block (CSS Display 3 §2.5).
    if blockify && s.display_inside.is_internal_table()
        || is_root && s.display_inside == DisplayInside::Contents
    {
        s.display_inside = DisplayInside::Flow;
    }
    // CSS Overflow 3 §3.1: `visible`/`clip` next to a scrolling axis compute to `auto`/`hidden`.
    let scrolls = |o: Overflow| !matches!(o, Overflow::Visible | Overflow::Clip);
    if scrolls(s.overflow_x) != scrolls(s.overflow_y) {
        let fix = |o: Overflow| match o {
            Overflow::Visible => Overflow::Auto,
            Overflow::Clip => Overflow::Hidden,
            o => o,
        };
        s.overflow_x = fix(s.overflow_x);
        s.overflow_y = fix(s.overflow_y);
    }
    s.overflow = if s.overflow_x == s.overflow_y {
        s.overflow_x
    } else {
        Overflow::Visible
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `inherit_from` copies exactly the properties marked inherited in properties.txt.
    #[test]
    fn inherit_from_matches_property_table() {
        let mut parent = ComputedStyle::initial();
        // Make every field differ from its initial value.
        parent.display = Display::Block;
        parent.position = Position::Relative;
        parent.inset = Sides::all(Length::Px(1));
        parent.float = Float::Left;
        parent.clear = Clear::Both;
        parent.width = Length::Px(1);
        parent.height = Length::Px(1);
        parent.min_width = Length::Px(1);
        parent.min_height = Length::Px(1);
        parent.max_width = Length::Px(1);
        parent.max_height = Length::Px(1);
        parent.margin = Sides::all(Length::Px(1));
        parent.padding = Sides::all(Length::Px(1));
        parent.border_width = Sides::all(7);
        parent.border_style = Sides::all(BorderStyle::Solid);
        parent.border_color = Sides::all(Rgba::WHITE);
        parent.box_sizing = BoxSizing::BorderBox;
        parent.color = Rgba::WHITE;
        parent.background_color = Rgba::WHITE;
        parent.font_family = Arc::from(vec![FontFamily::Serif]);
        parent.font_size = 1;
        parent.font_weight = 1;
        parent.font_style = FontStyle::Italic;
        parent.line_height = LineHeight::Px(1);
        parent.text_align = TextAlign::Center;
        parent.text_indent = Length::Px(1);
        parent.text_decoration_line = TextDecorationLine::UNDERLINE;
        parent.white_space = WhiteSpace::Pre;
        parent.word_break = WordBreak::BreakAll;
        parent.overflow_wrap = OverflowWrap::Anywhere;
        parent.line_break = LineBreak::Strict;
        parent.list_style_type = ListStyleType::Thai;
        parent.visibility = Visibility::Hidden;
        parent.overflow = Overflow::Hidden;
        parent.display_inside = DisplayInside::Flex;
        parent.overflow_x = Overflow::Hidden;
        parent.overflow_y = Overflow::Scroll;
        parent.z_index = Some(3);
        parent.opacity = 7;
        parent.vertical_align = VerticalAlign::Middle;
        parent.text_decoration_color = Rgba::WHITE;
        parent.flex_direction = FlexDirection::Column;
        parent.flex_wrap = FlexWrap::Wrap;
        parent.flex_grow = 9;
        parent.flex_shrink = 9;
        parent.flex_basis = FlexBasis::Content;
        parent.justify_content = JustifyContent::Center;
        parent.align_items = AlignItems::Center;
        parent.align_self = Some(AlignItems::End);
        parent.align_content = AlignContent::Center;
        parent.order = 2;
        parent.row_gap = Length::Px(1);
        parent.column_gap = Length::Px(1);
        parent.column_count = Some(3);
        parent.column_width = Length::Px(1);
        parent.column_fill = ColumnFill::Auto;
        parent.color_scheme = ColorSchemes {
            light: true,
            dark: true,
            only: true,
        };
        parent.border_collapse = BorderCollapse::Collapse;
        parent.border_spacing = (1, 2);
        parent.table_layout = TableLayout::Fixed;
        parent.caption_side = CaptionSide::Bottom;
        parent.empty_cells = EmptyCells::Hide;
        parent.aspect_ratio = AspectRatio {
            auto: false,
            ratio: Some((1, 1)),
        };
        parent.cursor = Cursor::Pointer;
        parent.pointer_events = PointerEvents::None;
        parent.svg = crate::svgpaint::SvgStyle {
            fill: crate::svgpaint::SvgPaint::None,
            fill_opacity: 1,
            fill_rule: crate::svgpaint::FillRule::EvenOdd,
            stroke: crate::svgpaint::SvgPaint::CurrentColor,
            stroke_width: Length::Px(7),
            stroke_opacity: 2,
            stroke_linecap: crate::svgpaint::StrokeLinecap::Round,
            stroke_linejoin: crate::svgpaint::StrokeLinejoin::Bevel,
            stroke_miterlimit: 9,
        };
        {
            use crate::grid::*;
            let one = TrackSize {
                min: TrackBreadth::Auto,
                max: TrackBreadth::Fr(1),
            };
            parent.grid_template_columns = Arc::from(vec![TrackEntry::Single(one)]);
            parent.grid_template_rows = Arc::from(vec![TrackEntry::Single(one)]);
            parent.grid_template_areas = Some(Arc::new(GridAreas {
                rows: 1,
                columns: 1,
                areas: Arc::from(Vec::new()),
            }));
            parent.grid_auto_columns = Arc::from(vec![one]);
            parent.grid_auto_rows = Arc::from(vec![one]);
            parent.grid_auto_flow = GridAutoFlow {
                column: true,
                dense: true,
            };
            parent.grid_row = (GridLine::Line(1), GridLine::Span(2));
            parent.grid_column = (GridLine::Line(1), GridLine::Span(2));
            parent.justify_items = AlignItems::Center;
            parent.justify_self = Some(AlignItems::End);
        }
        {
            let mut t = crate::transform::Transform::IDENTITY;
            t.linear[1] = 7;
            parent.transforms = [t; 4];
            let op = crate::transform::Op3::Scale([1, 2, 3]);
            parent.transforms_3d = core::array::from_fn(|_| Some(Arc::from(vec![op])));
            parent.transform_origin.z = 5;
            parent.perspective = Some(9);
            parent.perspective_origin.z = 5;
            parent.backface_hidden = true;
        }
        {
            use crate::decor::*;
            let stops: Arc<[ColorStop]> = Arc::from(vec![
                ColorStop {
                    color: Rgba::new(1, 2, 3, 4),
                    pos: None,
                };
                2
            ]);
            parent.background_image = Arc::from(vec![Some(Gradient::Linear {
                dir: LinearDir::Angle(0),
                stops,
                repeating: false,
                place: BgPlace::default(),
            })]);
            parent.box_shadow = Arc::from(vec![Shadow {
                offset: [1, 2],
                blur: 3,
                spread: 4,
                color: Rgba::new(1, 2, 3, 4),
                inset: true,
            }]);
            parent.border_radius = [[Length::Px(5); 2]; 4];
        }
        {
            use crate::anim::*;
            parent.motion = Some(Arc::new(Motion {
                animation_name: Box::new([Some("a".into())]),
                animation_duration: Box::new([1]),
                animation_timing_function: Box::new([Easing::Linear]),
                animation_delay: Box::new([1]),
                animation_iteration_count: Box::new([1]),
                animation_direction: Box::new([Direction::Reverse]),
                animation_fill_mode: Box::new([FillMode::Both]),
                animation_paused: Box::new([true]),
                transition_property: Box::new([TransitionTarget::None]),
                transition_duration: Box::new([1]),
                transition_timing_function: Box::new([Easing::Linear]),
                transition_delay: Box::new([1]),
            }));
        }
        {
            use crate::content::*;
            parent.content = Some(Arc::from(vec![ContentItem::Text("x".into())]));
            let one = vec![(Arc::<str>::from("n"), 1)];
            parent.counters = Some(Arc::new(CounterOps {
                reset: one.clone(),
                set: one.clone(),
                increment: one,
            }));
        }
        let mut child = ComputedStyle::initial();
        child.inherit_from(&parent);
        let init = ComputedStyle::initial();
        for p in ALL_PROPS {
            // Not fields of their own: they live in the layers of `background-image`
            // (checked by `background_placement_inherits` instead).
            if matches!(
                p,
                PropId::BackgroundPosition
                    | PropId::BackgroundSize
                    | PropId::BackgroundRepeat
                    | PropId::BackgroundOrigin
                    | PropId::BackgroundClip
            ) {
                continue;
            }
            let mut a = init.clone();
            copy_prop(&mut a, &child, p);
            let mut b = init.clone();
            copy_prop(&mut b, &parent, p);
            let inherited = a == b;
            assert_eq!(inherited, PROP_INHERITED[p as usize], "{p:?}");
        }
    }

    #[test]
    fn background_placement_inherits() {
        use crate::decor::{BgImage, BgPlace, BgSize, Gradient};
        let layer = |size| {
            Some(Gradient::Image(Arc::new(BgImage {
                url: "a.png".into(),
                place: BgPlace {
                    size,
                    ..BgPlace::default()
                },
            })))
        };
        let mut src = ComputedStyle::initial();
        src.background_image = Arc::from(vec![layer(BgSize::Cover)]);
        let mut dst = ComputedStyle::initial();
        dst.background_image = Arc::from(vec![layer(BgSize::Contain)]);
        copy_prop(&mut dst, &src, PropId::BackgroundSize);
        assert_eq!(dst.background_image, src.background_image);
        // Nothing to place: unchanged.
        let mut none = ComputedStyle::initial();
        copy_prop(&mut none, &src, PropId::BackgroundSize);
        assert_eq!(none, ComputedStyle::initial());
    }

    #[test]
    fn font_weight_tables() {
        assert_eq!(bolder(400), 700);
        assert_eq!(bolder(700), 900);
        assert_eq!(lighter(400), 100);
        assert_eq!(lighter(900), 700);
    }
}
