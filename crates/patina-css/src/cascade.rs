//! The style engine: selector matching, the cascade, computed values and style groups.
//!
//! `style_document` walks the DOM with an explicit stack (no recursion over depth). For
//! every element it collects matching rules through the per-sheet rule index, cascades
//! (origin and importance, specificity, order, then `style=""`), computes values relative
//! to the parent's computed style and interns the result: elements with equal computed
//! styles share one [`StyleId`].

use std::collections::HashMap;
use std::sync::Arc;

use patina_common::atoms;
use patina_dom::{Document, Namespace, NodeId, NodeKind, NodeRef};

use crate::computed::*;
use crate::generated::{ALL_PROPS, Kw, PROP_COUNT, PROP_INHERITED, PropId, Sh};
use crate::props;
use crate::selector::{ElementState, Matcher, dynamic_mask};
use crate::sheet::{Decl, Family, R32, SheetData, SheetView, Target, Value, Wide};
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

/// Computed styles of a document: node → [`StyleId`] → interned [`ComputedStyle`].
#[derive(Clone, Debug, Default)]
pub struct Styles {
    /// Per node index: (generation, style index + 1); 0 = no style.
    nodes: Vec<(u32, u32)>,
    groups: Vec<Arc<ComputedStyle>>,
    elements: usize,
}

impl Styles {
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
        (s != 0 && gen_ == node.generation().get()).then_some(StyleId(s - 1))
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

    fn set(&mut self, node: NodeId, id: StyleId) {
        let i = node.index() as usize;
        if self.nodes.len() <= i {
            self.nodes.resize(i + 1, (0, 0));
        }
        if let Some(slot) = self.nodes.get_mut(i) {
            *slot = (node.generation().get(), id.0 + 1);
        }
    }
}

/// The style engine: the UA sheet, author sheets and the viewport.
#[derive(Debug)]
pub struct StyleEngine {
    viewport: Viewport,
    limits: CssLimits,
    ua_index: RuleIndex,
    sheets: Vec<Stylesheet>,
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

/// Context for computing values of one element.
struct Ctx<'a> {
    parent: &'a ComputedStyle,
    root_font: i32,
    viewport: Viewport,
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
            sheets: Vec::new(),
        }
    }

    /// Add an author (or UA-origin) sheet; later sheets win ties.
    pub fn add_sheet(&mut self, sheet: Stylesheet) {
        if self.sheets.len() < (u16::MAX - 2) as usize {
            self.sheets.push(sheet);
        }
    }

    /// Change the viewport (re-run [`StyleEngine::style_document`] afterwards).
    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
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
        let mut pass = Pass::new(self, doc, state);
        let mut styles = Styles::default();
        // Stack of (node, parent style, parent custom properties).
        let initial = Arc::new(ComputedStyle::initial());
        let empty_env = Arc::new(CustomEnv::default());
        let mut stack: Vec<(NodeRef<'_>, Option<u32>, Arc<CustomEnv>)> = Vec::new();
        if let Some(root) = doc.get(doc.root()) {
            push_children(&mut stack, root, None, &empty_env);
        }
        while let Some((node, parent, env)) = stack.pop() {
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
                    let (id, child_env) =
                        pass.style_element(node, parent, &parent_style, &env, is_root);
                    styles.set(node.id(), StyleId(id));
                    styles.elements += 1;
                    push_children(&mut stack, node, Some(id), &child_env);
                }
                NodeKind::Text => {
                    if let Some(p) = parent {
                        styles.set(node.id(), StyleId(p));
                    }
                }
                NodeKind::DocumentFragment | NodeKind::Document => {
                    push_children(&mut stack, node, parent, &env);
                }
                NodeKind::Comment | NodeKind::DocumentType => {}
            }
        }
        styles.groups = pass.groups;
        styles
    }
}

fn push_children<'d>(
    stack: &mut Vec<(NodeRef<'d>, Option<u32>, Arc<CustomEnv>)>,
    node: NodeRef<'d>,
    parent: Option<u32>,
    env: &Arc<CustomEnv>,
) {
    // Reverse order so that children are styled in document order.
    let mut c = node.last_child();
    while let Some(n) = c {
        stack.push((n, parent, env.clone()));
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
    share: HashMap<ShareKey, (u32, Arc<CustomEnv>, Arc<CustomEnv>)>,
    inline: SheetData,
    scratch: SheetData,
    root_font: i32,
    matched: Vec<Matched>,
}

impl<'e, 'd> Pass<'e, 'd> {
    fn new(engine: &'e StyleEngine, doc: &'d Document, state: Option<&'d ElementState>) -> Self {
        let w = engine.viewport.width as f64 / PX as f64;
        let h = engine.viewport.height as f64 / PX as f64;
        let mut media_ok = vec![Vec::new()];
        for s in &engine.sheets {
            media_ok.push(s.data.media.iter().map(|m| m.matches(w, h)).collect());
        }
        Self {
            engine,
            matcher: Matcher::with_state(doc, state),
            media_ok,
            groups: Vec::new(),
            intern: HashMap::new(),
            share: HashMap::new(),
            inline: SheetData::default(),
            scratch: SheetData::default(),
            root_font: MEDIUM_FONT_SIZE,
            matched: Vec::new(),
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
                if self.matcher.matches(&view, sel, el) {
                    self.matched.push(Matched {
                        origin,
                        specificity: sel.specificity,
                        sheet,
                        rule: e.rule,
                    });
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
    ) -> (u32, Arc<CustomEnv>) {
        self.matched.clear();
        self.collect(0, 0, el);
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
        let key = if style_attr.is_none() {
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
            if let Some((id, env, _)) = self.share.get(&k) {
                return (*id, env.clone());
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
        let mut custom: Vec<(R32, u16, Value)> = Vec::new();
        let engine = self.engine;
        let inline_view = self.inline.view();
        let view_of = |s: u16| -> SheetView<'_> {
            if s == INLINE {
                inline_view
            } else {
                engine.view(s)
            }
        };
        let mut apply = |d: &Decl, src: u16, custom: &mut Vec<(R32, u16, Value)>| match d.target {
            Target::Prop(p) => cascaded[p as usize] = Some((d.value, src)),
            Target::Custom(name) => custom.push((name, src, d.value)),
        };
        let decls_of = |m: &Matched| -> (&[Decl], u16) {
            let v = view_of(m.sheet);
            match v.rules.get(m.rule as usize) {
                Some(r) => (v.decls(r.decls), m.sheet),
                None => (&[], m.sheet),
            }
        };
        // Normal declarations: UA, then author, then `style=""`.
        for m in &self.matched {
            let (ds, src) = decls_of(m);
            for d in ds.iter().filter(|d| !d.important) {
                apply(d, src, &mut custom);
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
        };
        let mut s = ComputedStyle::initial_with_family(parent.font_family.clone());
        s.inherit_from(parent);
        let order = [PropId::FontSize, PropId::Color];
        let rest = ALL_PROPS.iter().copied().filter(|p| !order.contains(p));
        for p in order.into_iter().chain(rest) {
            if p == PropId::BorderTopColor {
                // `color` is computed by now; the initial border color is `currentcolor`.
                s.border_color = Sides::all(s.color);
            }
            let Some((v, src)) = cascaded[p as usize] else {
                continue;
            };
            let view = view_of(src);
            match v {
                Value::Pending { shorthand, tokens } => {
                    let toks = view.tokens(tokens);
                    match resolve_pending(
                        &mut self.scratch,
                        p,
                        shorthand,
                        toks,
                        &env,
                        &engine.limits,
                    ) {
                        Some(v) => {
                            let sv = self.scratch.view();
                            apply_value(&mut s, p, v, &sv, &ctx);
                        }
                        None => apply_value(&mut s, p, Value::Wide(Wide::Unset), &view, &ctx),
                    }
                }
                v => apply_value(&mut s, p, v, &view, &ctx),
            }
        }
        finish(&mut s, parent, is_root);
        if is_root {
            self.root_font = s.font_size;
        }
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
            self.share.insert(k, (id, env.clone(), parent_env.clone()));
        }
        (id, env)
    }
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
        Value::Len(x, u) => Some(compute_len(x, u, em, ctx)),
        _ => None,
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
fn copy_prop(dst: &mut ComputedStyle, src: &ComputedStyle, p: PropId) {
    use PropId as P;
    match p {
        P::Display => dst.display = src.display,
        P::Position => dst.position = src.position,
        P::Top => dst.inset.top = src.inset.top,
        P::Right => dst.inset.right = src.inset.right,
        P::Bottom => dst.inset.bottom = src.inset.bottom,
        P::Left => dst.inset.left = src.inset.left,
        P::Float => dst.float = src.float,
        P::Clear => dst.clear = src.clear,
        P::Width => dst.width = src.width,
        P::Height => dst.height = src.height,
        P::MinWidth => dst.min_width = src.min_width,
        P::MinHeight => dst.min_height = src.min_height,
        P::MaxWidth => dst.max_width = src.max_width,
        P::MaxHeight => dst.max_height = src.max_height,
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
        P::WordBreak => dst.word_break = src.word_break,
        P::OverflowWrap => dst.overflow_wrap = src.overflow_wrap,
        P::LineBreak => dst.line_break = src.line_break,
        P::ListStyleType => dst.list_style_type = src.list_style_type,
        P::Visibility => dst.visibility = src.visibility,
        P::Overflow => dst.overflow = src.overflow,
    }
}

/// Apply one cascaded value of `p` to `s`.
fn apply_value(s: &mut ComputedStyle, p: PropId, v: Value, view: &SheetView<'_>, ctx: &Ctx<'_>) {
    use PropId as P;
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
                match p {
                    P::Width => s.width = l,
                    P::Height => s.height = l,
                    P::MinWidth => s.min_width = l,
                    P::MinHeight => s.min_height = l,
                    P::MaxWidth => s.max_width = l,
                    _ => s.max_height = l,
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
            if let Value::Len(x, u) = v {
                let l = compute_len(x, u, em, ctx);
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
            if let Value::Len(x, u) = v {
                s.text_indent = compute_len(x, u, em, ctx);
            }
        }
        P::TextDecorationLine => {
            if let Value::Deco(d) = v {
                s.text_decoration_line = TextDecorationLine(d);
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
        P::Overflow => {
            if let Some(k) = kw {
                s.overflow = match k {
                    Kw::Hidden => Overflow::Hidden,
                    Kw::Clip => Overflow::Clip,
                    Kw::Scroll => Overflow::Scroll,
                    Kw::Auto => Overflow::Auto,
                    _ => Overflow::Visible,
                };
            }
        }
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
/// `float` of absolutely positioned boxes, initial `currentcolor` borders.
fn finish(s: &mut ComputedStyle, _parent: &ComputedStyle, is_root: bool) {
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
    if blockify && matches!(s.display, Display::Inline | Display::InlineBlock) {
        s.display = Display::Block;
    }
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
        let mut child = ComputedStyle::initial();
        child.inherit_from(&parent);
        let init = ComputedStyle::initial();
        for p in ALL_PROPS {
            let mut a = init.clone();
            copy_prop(&mut a, &child, p);
            let mut b = init.clone();
            copy_prop(&mut b, &parent, p);
            let inherited = a == b;
            assert_eq!(inherited, PROP_INHERITED[p as usize], "{p:?}");
        }
    }

    #[test]
    fn font_weight_tables() {
        assert_eq!(bolder(400), 700);
        assert_eq!(bolder(700), 900);
        assert_eq!(lighter(400), 100);
        assert_eq!(lighter(900), 700);
    }
}
