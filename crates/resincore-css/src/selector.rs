//! Selectors Level 3 plus `:is()`, `:where()` and `:not()` with selector lists (Selectors 4):
//! parsing into flat sheet records and matching against DOM elements.
//!
//! - Complex selectors are matched right to left with an explicit backtracking stack (no
//!   recursion over the number of compounds). The algorithm is the usual one that never
//!   restarts a descendant search from scratch, so matching is polynomial.
//! - `:is()`/`:where()`/`:not()` nest: parsing and matching recurse once per nesting level,
//!   which [`crate::CssLimits::max_selector_nesting`] caps (default 32).
//! - `:nth-*()` positions are computed once per parent and cached for the styling pass.

use std::collections::{HashMap, HashSet};

use resincore_common::{Atom, atoms};
use resincore_dom::{Document, Namespace, NodeId, NodeKind, NodeRef};

use crate::sheet::{
    AttrOp, Combinator, Compound, PSEUDO_AFTER, PSEUDO_BEFORE, PseudoClass, R32, Selector,
    SheetData, SheetView, Simple,
};
use crate::syntax::{self, BlockKind, Item, Token};
use crate::values::lower_into;

const MAX_SPEC_PART: u32 = 1023;

/// Specificity triple while parsing.
#[derive(Clone, Copy, Default)]
struct Spec {
    a: u32,
    b: u32,
    c: u32,
}

impl Spec {
    fn add_packed(&mut self, p: u32) {
        self.a = self.a.saturating_add(p >> 20);
        self.b = self.b.saturating_add((p >> 10) & MAX_SPEC_PART);
        self.c = self.c.saturating_add(p & MAX_SPEC_PART);
    }

    fn packed(self) -> u32 {
        (self.a.min(MAX_SPEC_PART) << 20)
            | (self.b.min(MAX_SPEC_PART) << 10)
            | self.c.min(MAX_SPEC_PART)
    }
}

/// A selector parsed but not yet stored contiguously.
struct TmpSel {
    /// Compounds left to right with the combinator to their right neighbour.
    compounds: Vec<Vec<Simple>>,
    combinators: Vec<Combinator>,
    spec: Spec,
}

/// Selector parser writing into a [`SheetData`].
pub(crate) struct SelectorParser<'d> {
    pub data: &'d mut SheetData,
    pub max_nesting: u32,
}

struct Snapshot {
    strings: usize,
    selectors: usize,
    compounds: usize,
    simples: usize,
}

impl SelectorParser<'_> {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            strings: self.data.strings.len(),
            selectors: self.data.selectors.len(),
            compounds: self.data.compounds.len(),
            simples: self.data.simples.len(),
        }
    }

    fn restore(&mut self, s: &Snapshot) {
        self.data.strings.truncate(s.strings);
        self.data.selectors.truncate(s.selectors);
        self.data.compounds.truncate(s.compounds);
        self.data.simples.truncate(s.simples);
    }

    /// Parse a selector list from the sibling range `s..e`. A forgiving list drops invalid
    /// selectors; otherwise one invalid selector fails the whole list. Returns the range in
    /// `data.selectors` and the largest specificity.
    pub fn parse_list(
        &mut self,
        items: &[Item],
        s: usize,
        e: usize,
        depth: u32,
        forgiving: bool,
    ) -> Option<(R32, u32)> {
        if depth > self.max_nesting {
            return None;
        }
        let whole = self.snapshot();
        let mut parts: Vec<Vec<usize>> = vec![Vec::new()];
        for k in syntax::siblings(items, s, e) {
            if matches!(items[k], Item::Token(Token::Comma)) {
                parts.push(Vec::new());
            } else if let Some(last) = parts.last_mut() {
                last.push(k);
            }
        }
        let mut done: Vec<TmpSel> = Vec::new();
        for part in &parts {
            let mut lo = 0;
            let mut hi = part.len();
            while lo < hi && items[part[lo]].is_ws() {
                lo += 1;
            }
            while hi > lo && items[part[hi - 1]].is_ws() {
                hi -= 1;
            }
            let snap = self.snapshot();
            match self.parse_complex(items, &part[lo..hi], depth) {
                Some(t) => done.push(t),
                None => {
                    self.restore(&snap);
                    if !forgiving {
                        self.restore(&whole);
                        return None;
                    }
                }
            }
        }
        let start = self.data.selectors.len() as u32;
        let mut max_spec = 0;
        for t in done {
            let spec = t.spec.packed();
            max_spec = max_spec.max(spec);
            let c0 = self.data.compounds.len() as u32;
            let n = t.compounds.len();
            for (j, simples) in t.compounds.into_iter().enumerate().rev() {
                let s0 = self.data.simples.len() as u32;
                self.data.simples.extend(simples);
                let s1 = self.data.simples.len() as u32;
                let combinator = if j == 0 {
                    Combinator::None
                } else {
                    t.combinators
                        .get(j - 1)
                        .copied()
                        .unwrap_or(Combinator::Descendant)
                };
                self.data.compounds.push(Compound {
                    simples: R32::new(s0, s1),
                    combinator,
                });
            }
            debug_assert_eq!(self.data.compounds.len() as u32 - c0, n as u32);
            self.data.selectors.push(Selector {
                compounds: R32::new(c0, self.data.compounds.len() as u32),
                specificity: spec,
            });
        }
        Some((R32::new(start, self.data.selectors.len() as u32), max_spec))
    }

    fn parse_complex(&mut self, items: &[Item], sibs: &[usize], depth: u32) -> Option<TmpSel> {
        if sibs.is_empty() {
            return None;
        }
        let mut t = TmpSel {
            compounds: Vec::new(),
            combinators: Vec::new(),
            spec: Spec::default(),
        };
        let mut pos = 0;
        loop {
            let (simples, next, pseudo_element) =
                self.parse_compound(items, sibs, pos, depth, &mut t.spec)?;
            t.compounds.push(simples);
            pos = next;
            if pseudo_element {
                // Pseudo-elements are not allowed inside `:is()` / `:not()` / `:where()`.
                if depth > 0 {
                    return None;
                }
                // Only whitespace may follow a pseudo-element.
                return sibs[pos.min(sibs.len())..]
                    .iter()
                    .all(|&k| items[k].is_ws())
                    .then_some(t);
            }
            if pos >= sibs.len() {
                return Some(t);
            }
            let mut saw_ws = false;
            while pos < sibs.len() && items[sibs[pos]].is_ws() {
                pos += 1;
                saw_ws = true;
            }
            if pos >= sibs.len() {
                return Some(t);
            }
            let comb = match &items[sibs[pos]] {
                Item::Token(Token::Delim('>')) => Some(Combinator::Child),
                Item::Token(Token::Delim('+')) => Some(Combinator::NextSibling),
                Item::Token(Token::Delim('~')) => Some(Combinator::LaterSibling),
                _ => None,
            };
            match comb {
                Some(c) => {
                    pos += 1;
                    while pos < sibs.len() && items[sibs[pos]].is_ws() {
                        pos += 1;
                    }
                    if pos >= sibs.len() {
                        return None;
                    }
                    t.combinators.push(c);
                }
                None if saw_ws => t.combinators.push(Combinator::Descendant),
                None => return None,
            }
        }
    }

    fn parse_compound(
        &mut self,
        items: &[Item],
        sibs: &[usize],
        mut pos: usize,
        depth: u32,
        spec: &mut Spec,
    ) -> Option<(Vec<Simple>, usize, bool)> {
        let at = |p: usize| sibs.get(p).and_then(|&k| items.get(k));
        let mut simples = Vec::new();
        // Type or universal, with an optional `*|` namespace prefix.
        let type_sel = |p: usize, this: &mut Self, spec: &mut Spec| -> Option<Option<Simple>> {
            match at(p) {
                Some(Item::Token(Token::Ident(n))) => {
                    spec.c = spec.c.saturating_add(1);
                    let lower = n.to_ascii_lowercase();
                    let r = this.data.push_str(&lower);
                    Some(Some(Simple::Type(r)))
                }
                Some(Item::Token(Token::Delim('*'))) => Some(Some(Simple::Universal)),
                _ => Some(None),
            }
        };
        if let Some(Item::Token(Token::Delim('*'))) = at(pos) {
            if let Some(Item::Token(Token::Delim('|'))) = at(pos + 1) {
                pos += 2;
            }
        } else if let (Some(Item::Token(Token::Ident(_))), Some(Item::Token(Token::Delim('|')))) =
            (at(pos), at(pos + 1))
        {
            // Namespace prefixes need @namespace, which phase 2 does not support.
            return None;
        } else if let Some(Item::Token(Token::Delim('|'))) = at(pos) {
            return None;
        }
        if let Some(s) = type_sel(pos, self, spec)? {
            simples.push(s);
            pos += 1;
        }
        while let Some(it) = at(pos) {
            match it {
                Item::Token(Token::Hash(name, true)) => {
                    spec.a = spec.a.saturating_add(1);
                    let r = self.data.push_str(name);
                    simples.push(Simple::Id(r));
                    pos += 1;
                }
                Item::Token(Token::Hash(_, false)) => return None,
                Item::Token(Token::Delim('.')) => {
                    let Some(Item::Token(Token::Ident(n))) = at(pos + 1) else {
                        return None;
                    };
                    spec.b = spec.b.saturating_add(1);
                    let r = self.data.push_str(n);
                    simples.push(Simple::Class(r));
                    pos += 2;
                }
                Item::Block {
                    kind: BlockKind::Bracket,
                    ..
                } => {
                    let (s, e) = syntax::block_contents(items, sibs[pos]);
                    let a = self.parse_attr(items, s, e)?;
                    spec.b = spec.b.saturating_add(1);
                    simples.push(a);
                    pos += 1;
                }
                Item::Token(Token::Colon) => {
                    if let Some(Item::Token(Token::Colon)) = at(pos + 1) {
                        // Pseudo-element: valid; only `::before` and `::after` generate boxes,
                        // the others never match.
                        let simple = match at(pos + 2) {
                            Some(Item::Token(Token::Ident(n))) if pseudo_element_ok(n) => {
                                generated_pseudo(n)
                            }
                            Some(Item::Block {
                                kind: BlockKind::Function(n),
                                ..
                            }) if functional_pseudo_element_ok(n) => Simple::Never,
                            _ => return None,
                        };
                        spec.c = spec.c.saturating_add(1);
                        simples.push(simple);
                        pos += 3;
                        // A pseudo-element ends the selector (no user-action pseudo-classes
                        // after it are needed: the selector never matches an element anyway).
                        return Some((simples, pos, true));
                    }
                    let k = *sibs.get(pos + 1)?;
                    let legacy = is_legacy_pseudo_element(items.get(k));
                    let s = self.parse_pseudo_class(items, k, depth, spec)?;
                    simples.push(s);
                    pos += 2;
                    if legacy {
                        return Some((simples, pos, true));
                    }
                }
                _ => break,
            }
        }
        if simples.is_empty() {
            return None;
        }
        Some((simples, pos, false))
    }

    fn parse_attr(&mut self, items: &[Item], s: usize, e: usize) -> Option<Simple> {
        let toks: Vec<usize> = syntax::siblings(items, s, e)
            .filter(|&k| !items[k].is_ws())
            .collect();
        let name = match toks.first().map(|&k| &items[k]) {
            Some(Item::Token(Token::Ident(n))) => n.to_ascii_lowercase(),
            _ => return None,
        };
        if toks.len() == 1 {
            let r = self.data.push_str(&name);
            return Some(Simple::Attr {
                name: r,
                op: AttrOp::Exists,
                value: R32::EMPTY,
                ci: false,
            });
        }
        let op = match &items[toks[1]] {
            Item::Token(Token::Delim('=')) => AttrOp::Equals,
            Item::Token(Token::IncludeMatch) => AttrOp::Includes,
            Item::Token(Token::DashMatch) => AttrOp::DashMatch,
            Item::Token(Token::PrefixMatch) => AttrOp::Prefix,
            Item::Token(Token::SuffixMatch) => AttrOp::Suffix,
            Item::Token(Token::SubstringMatch) => AttrOp::Substring,
            _ => return None,
        };
        let value = match toks.get(2).map(|&k| &items[k]) {
            Some(Item::Token(Token::Ident(v))) | Some(Item::Token(Token::String(v))) => v.clone(),
            _ => return None,
        };
        let ci = match toks.get(3).map(|&k| &items[k]) {
            None => false,
            Some(Item::Token(Token::Ident(f))) if f.eq_ignore_ascii_case("i") => true,
            Some(Item::Token(Token::Ident(f))) if f.eq_ignore_ascii_case("s") => false,
            _ => return None,
        };
        if toks.len() > 4 {
            return None;
        }
        let name = self.data.push_str(&name);
        let value = self.data.push_str(&value);
        Some(Simple::Attr {
            name,
            op,
            value,
            ci,
        })
    }

    fn parse_pseudo_class(
        &mut self,
        items: &[Item],
        k: usize,
        depth: u32,
        spec: &mut Spec,
    ) -> Option<Simple> {
        let mut buf = [0u8; 24];
        match items.get(k)? {
            Item::Token(Token::Ident(n)) => {
                let lower = lower_into(n, &mut buf)?;
                if matches!(lower, "before" | "after" | "first-line" | "first-letter") {
                    spec.c = spec.c.saturating_add(1);
                    return Some(generated_pseudo(lower));
                }
                spec.b = spec.b.saturating_add(1);
                Some(match lower {
                    "root" | "scope" => Simple::Pseudo(PseudoClass::Root),
                    "empty" => Simple::Pseudo(PseudoClass::Empty),
                    "first-child" => Simple::Pseudo(PseudoClass::FirstChild),
                    "last-child" => Simple::Pseudo(PseudoClass::LastChild),
                    "only-child" => Simple::Pseudo(PseudoClass::OnlyChild),
                    "first-of-type" => Simple::Pseudo(PseudoClass::FirstOfType),
                    "last-of-type" => Simple::Pseudo(PseudoClass::LastOfType),
                    "only-of-type" => Simple::Pseudo(PseudoClass::OnlyOfType),
                    "link" => Simple::Pseudo(PseudoClass::Link),
                    "any-link" => Simple::Pseudo(PseudoClass::AnyLink),
                    "checked" => Simple::Pseudo(PseudoClass::Checked),
                    "disabled" => Simple::Pseudo(PseudoClass::Disabled),
                    "enabled" => Simple::Pseudo(PseudoClass::Enabled),
                    "required" => Simple::Pseudo(PseudoClass::Required),
                    "optional" => Simple::Pseudo(PseudoClass::Optional),
                    "read-only" => Simple::Pseudo(PseudoClass::ReadOnly),
                    "read-write" => Simple::Pseudo(PseudoClass::ReadWrite),
                    "defined" => Simple::Pseudo(PseudoClass::Defined),
                    // Dynamic state the page supplies through `ElementState` (phase 3).
                    "hover" => Simple::Pseudo(PseudoClass::Hover),
                    "active" => Simple::Pseudo(PseudoClass::Active),
                    "focus" => Simple::Pseudo(PseudoClass::Focus),
                    "focus-visible" => Simple::Pseudo(PseudoClass::FocusVisible),
                    "focus-within" => Simple::Pseudo(PseudoClass::FocusWithin),
                    // Dynamic state the engine never has.
                    "visited" | "target" | "target-within" | "current" | "past" | "future"
                    | "playing" | "paused" | "autofill" | "placeholder-shown" | "default"
                    | "indeterminate" | "valid" | "invalid" | "in-range" | "out-of-range"
                    | "user-valid" | "user-invalid" | "fullscreen" | "modal" | "popover-open"
                    | "open" | "closed" | "blank" => Simple::Never,
                    _ if lower.starts_with("-webkit-") || lower.starts_with("-moz-") => {
                        Simple::Never
                    }
                    _ => return None,
                })
            }
            Item::Block {
                kind: BlockKind::Function(n),
                ..
            } => {
                let lower = lower_into(n, &mut buf)?;
                let (s, e) = syntax::block_contents(items, k);
                match lower {
                    "not" => {
                        let (r, max) = self.parse_list(items, s, e, depth + 1, false)?;
                        if r.len() == 0 {
                            return None;
                        }
                        spec.add_packed(max);
                        Some(Simple::Not(r))
                    }
                    "is" | "matches" | "-webkit-any" => {
                        let (r, max) = self.parse_list(items, s, e, depth + 1, true)?;
                        spec.add_packed(max);
                        Some(Simple::Is(r))
                    }
                    "where" => {
                        let (r, _) = self.parse_list(items, s, e, depth + 1, true)?;
                        Some(Simple::Is(r))
                    }
                    "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                        let (a, b) = syntax::parse_anb(items, s, e)?;
                        spec.b = spec.b.saturating_add(1);
                        Some(Simple::Nth {
                            a,
                            b,
                            last: lower.contains("last"),
                            of_type: lower.ends_with("of-type"),
                        })
                    }
                    "lang" => {
                        let toks: Vec<usize> = syntax::siblings(items, s, e)
                            .filter(|&k| !items[k].is_ws())
                            .collect();
                        let [t] = toks.as_slice() else {
                            return None;
                        };
                        let v = match &items[*t] {
                            Item::Token(Token::Ident(v)) | Item::Token(Token::String(v)) => v,
                            _ => return None,
                        };
                        spec.b = spec.b.saturating_add(1);
                        let r = self.data.push_str(&v.to_ascii_lowercase());
                        Some(Simple::Lang(r))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// The simple selector of pseudo-element `n`: [`Simple::PseudoElement`] for `before` and
/// `after` (the pseudo-elements that generate boxes), [`Simple::Never`] for the others.
fn generated_pseudo(n: &str) -> Simple {
    if n.eq_ignore_ascii_case("before") {
        Simple::PseudoElement(PSEUDO_BEFORE)
    } else if n.eq_ignore_ascii_case("after") {
        Simple::PseudoElement(PSEUDO_AFTER)
    } else {
        Simple::Never
    }
}

/// `:before`, `:after`, `:first-line`, `:first-letter` (CSS 2 single-colon pseudo-elements).
fn is_legacy_pseudo_element(it: Option<&Item>) -> bool {
    match it {
        Some(Item::Token(Token::Ident(n))) => ["before", "after", "first-line", "first-letter"]
            .iter()
            .any(|x| n.eq_ignore_ascii_case(x)),
        _ => false,
    }
}

fn pseudo_element_ok(n: &str) -> bool {
    let mut buf = [0u8; 32];
    match lower_into(n, &mut buf) {
        Some(
            "before"
            | "after"
            | "first-line"
            | "first-letter"
            | "marker"
            | "placeholder"
            | "selection"
            | "backdrop"
            | "file-selector-button"
            | "grammar-error"
            | "spelling-error"
            | "target-text"
            | "cue",
        ) => true,
        Some(l) => l.starts_with("-webkit-") || l.starts_with("-moz-"),
        None => n.starts_with("-webkit-") || n.starts_with("-moz-"),
    }
}

fn functional_pseudo_element_ok(n: &str) -> bool {
    let mut buf = [0u8; 16];
    matches!(
        lower_into(n, &mut buf),
        Some("part" | "slotted" | "highlight" | "cue")
    )
}

// ---------------------------------------------------------------------------------------
// Matching

/// Positions of an element among its element siblings (1-based).
#[derive(Clone, Copy, Default)]
struct NthInfo {
    pos: u32,
    count: u32,
    type_pos: u32,
    type_count: u32,
}

/// Per-pass matching state.
/// Dynamic state of elements that the page supplies to the cascade (phase-3 design §8):
/// `:hover`, `:active`, `:focus`, `:focus-visible`, `:focus-within` and the live checkedness
/// of checkboxes, radio buttons and options (`:checked`). Without a state, the dynamic
/// pseudo-classes never match and `:checked` follows the `checked` / `selected` attributes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ElementState {
    /// The hovered element and its ancestors.
    hover: HashSet<NodeId>,
    /// The active (pressed) element and its ancestors.
    active: HashSet<NodeId>,
    /// The focused element.
    focus: Option<NodeId>,
    /// The focus ring would be shown (keyboard focus, or a text control).
    focus_visible: bool,
    /// The focused element and its ancestors.
    focus_within: HashSet<NodeId>,
    /// Live checkedness overriding the attributes.
    checked: HashMap<NodeId, bool>,
}

/// Bits of [`crate::StyleEngine::dynamic_pseudo_classes`]: which state changes can change
/// styles.
pub mod dynamic {
    /// `:hover`.
    pub const HOVER: u8 = 1;
    /// `:active`.
    pub const ACTIVE: u8 = 2;
    /// `:focus`, `:focus-visible`, `:focus-within`.
    pub const FOCUS: u8 = 4;
    /// `:checked`.
    pub const CHECKED: u8 = 8;
}

/// Ancestors followed when collecting a state chain (deeper documents are cut by the parser
/// long before this).
const MAX_CHAIN: usize = 4096;

fn chain(doc: &Document, el: Option<NodeId>, out: &mut HashSet<NodeId>) {
    out.clear();
    let mut cur = el.and_then(|e| doc.get(e));
    while let Some(n) = cur {
        if out.len() >= MAX_CHAIN {
            break;
        }
        if n.is_element() {
            out.insert(n.id());
        }
        cur = n.parent();
    }
}

impl ElementState {
    /// No hover, active, focus or checkedness overrides.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the hovered element (`None`: nothing hovered).
    pub fn set_hover(&mut self, doc: &Document, el: Option<NodeId>) {
        chain(doc, el, &mut self.hover);
    }

    /// Set the active element (`None`: nothing pressed).
    pub fn set_active(&mut self, doc: &Document, el: Option<NodeId>) {
        chain(doc, el, &mut self.active);
    }

    /// Set the focused element and whether `:focus-visible` applies to it.
    pub fn set_focus(&mut self, doc: &Document, el: Option<NodeId>, visible: bool) {
        self.focus = el;
        self.focus_visible = visible && el.is_some();
        chain(doc, el, &mut self.focus_within);
    }

    /// Set the live checkedness of a checkbox, radio button or option.
    pub fn set_checked(&mut self, el: NodeId, checked: bool) {
        self.checked.insert(el, checked);
    }

    /// Forget every checkedness override.
    pub fn clear_checked(&mut self) {
        self.checked.clear();
    }

    /// The focused element.
    pub fn focus(&self) -> Option<NodeId> {
        self.focus
    }
}

/// The pseudo-element a selector targets: [`PSEUDO_BEFORE`], [`PSEUDO_AFTER`], or 0 for an
/// element (the pseudo-element ends the subject compound, the first one stored).
pub(crate) fn selector_pseudo(view: &SheetView<'_>, sel: &Selector) -> u8 {
    let Some(subject) = view.compounds(sel.compounds).first() else {
        return 0;
    };
    match view.simples(subject.simples).last() {
        Some(Simple::PseudoElement(p)) => *p,
        _ => 0,
    }
}

/// Which dynamic pseudo-classes (bits of [`dynamic`]) the selectors of `view` use.
pub(crate) fn dynamic_mask(view: &SheetView<'_>) -> u8 {
    let mut mask = 0;
    for s in view.simples {
        mask |= match s {
            Simple::Pseudo(PseudoClass::Hover) => dynamic::HOVER,
            Simple::Pseudo(PseudoClass::Active) => dynamic::ACTIVE,
            Simple::Pseudo(
                PseudoClass::Focus | PseudoClass::FocusVisible | PseudoClass::FocusWithin,
            ) => dynamic::FOCUS,
            Simple::Pseudo(PseudoClass::Checked) => dynamic::CHECKED,
            _ => 0,
        };
    }
    mask
}

pub(crate) struct Matcher<'d> {
    _doc: &'d Document,
    state: Option<&'d ElementState>,
    /// The pseudo-element being matched ([`PSEUDO_BEFORE`], [`PSEUDO_AFTER`]), or 0.
    pseudo_element: u8,
    pub quirks: bool,
    nth: HashMap<u32, NthInfo>,
    /// Results of `:is()`/`:not()` argument lists per element: (sheet selector table
    /// address, list start, element index) → matched. Without it, nested lists with
    /// descendant combinators re-walk the ancestors of every ancestor (exponential in the
    /// nesting). Cleared when it reaches [`MEMO_MAX`] entries.
    memo: HashMap<(usize, u32, u32), bool>,
}

/// Size bound of [`Matcher::memo`].
const MEMO_MAX: usize = 1 << 20;

fn parent_el(e: NodeRef<'_>) -> Option<NodeRef<'_>> {
    e.parent().filter(|p| p.is_element())
}

fn prev_el(e: NodeRef<'_>) -> Option<NodeRef<'_>> {
    let mut n = e.prev_sibling();
    while let Some(x) = n {
        if x.is_element() {
            return Some(x);
        }
        n = x.prev_sibling();
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Res {
    Matched,
    RestartSibling,
    RestartDescendant,
    Global,
}

fn not_found(c: Combinator) -> Res {
    match c {
        Combinator::NextSibling | Combinator::LaterSibling => Res::RestartDescendant,
        _ => Res::Global,
    }
}

fn next_for(e: NodeRef<'_>, c: Combinator) -> Option<NodeRef<'_>> {
    match c {
        Combinator::Child | Combinator::Descendant => parent_el(e),
        Combinator::NextSibling | Combinator::LaterSibling => prev_el(e),
        Combinator::None => None,
    }
}

/// Element node index for caches.
fn idx(e: NodeRef<'_>) -> u32 {
    e.id().index()
}

impl<'d> Matcher<'d> {
    /// A matcher that reads dynamic pseudo-class state from `state`.
    pub fn with_state(doc: &'d Document, state: Option<&'d ElementState>) -> Self {
        Self {
            _doc: doc,
            state,
            pseudo_element: 0,
            quirks: doc.quirks_mode() == resincore_dom::QuirksMode::Quirks,
            nth: HashMap::new(),
            memo: HashMap::new(),
        }
    }

    /// Does `sel` match `el`?
    pub fn matches(&mut self, view: &SheetView<'_>, sel: &Selector, el: NodeRef<'d>) -> bool {
        self.matches_depth(view, sel, el, 0)
    }

    /// Does `sel`, whose pseudo-element is `pseudo` ([`selector_pseudo`]), match pseudo-element
    /// `pseudo` of `el`?
    pub fn matches_pseudo(
        &mut self,
        view: &SheetView<'_>,
        sel: &Selector,
        el: NodeRef<'d>,
        pseudo: u8,
    ) -> bool {
        self.pseudo_element = pseudo;
        let r = self.matches_depth(view, sel, el, 0);
        self.pseudo_element = 0;
        r
    }

    fn matches_depth(
        &mut self,
        view: &SheetView<'_>,
        sel: &Selector,
        el: NodeRef<'d>,
        depth: u32,
    ) -> bool {
        let comps = view.compounds(sel.compounds);
        let n = comps.len();
        if n == 0 {
            return false;
        }
        struct Frame<'a> {
            i: usize,
            comb: Combinator,
            cur: NodeRef<'a>,
        }
        let mut stack: Vec<Frame<'d>> = Vec::new();
        let mut call: Option<(usize, NodeRef<'d>)> = Some((0, el));
        let mut ret = Res::Global;
        loop {
            if let Some((i, e)) = call.take() {
                if !self.compound(view, &comps[i], e, depth) {
                    ret = Res::RestartSibling;
                } else if i + 1 == n {
                    ret = Res::Matched;
                } else {
                    let comb = comps[i].combinator;
                    match next_for(e, comb) {
                        None => ret = not_found(comb),
                        Some(ne) => {
                            stack.push(Frame { i, comb, cur: ne });
                            call = Some((i + 1, ne));
                            continue;
                        }
                    }
                }
            }
            let Some(f) = stack.last_mut() else {
                return ret == Res::Matched;
            };
            let give_up = match (ret, f.comb) {
                (Res::Matched, _) | (Res::Global, _) | (_, Combinator::NextSibling) => Some(ret),
                (_, Combinator::Child) => Some(Res::RestartDescendant),
                (Res::RestartDescendant, Combinator::LaterSibling) => Some(ret),
                _ => None,
            };
            if let Some(r) = give_up {
                stack.pop();
                ret = r;
                continue;
            }
            match next_for(f.cur, f.comb) {
                None => {
                    let r = not_found(f.comb);
                    stack.pop();
                    ret = r;
                }
                Some(ne) => {
                    f.cur = ne;
                    call = Some((f.i + 1, ne));
                }
            }
        }
    }

    fn any_of(&mut self, view: &SheetView<'_>, list: R32, el: NodeRef<'d>, depth: u32) -> bool {
        if depth > 64 {
            return false;
        }
        let key = (view.selectors.as_ptr() as usize, list.start, idx(el));
        if let Some(&r) = self.memo.get(&key) {
            return r;
        }
        let sels = view.selectors(list);
        let r = sels
            .iter()
            .any(|s| self.matches_depth(view, s, el, depth + 1));
        if self.memo.len() >= MEMO_MAX {
            self.memo.clear();
        }
        self.memo.insert(key, r);
        r
    }

    fn compound(
        &mut self,
        view: &SheetView<'_>,
        c: &Compound,
        el: NodeRef<'d>,
        depth: u32,
    ) -> bool {
        view.simples(c.simples)
            .iter()
            .all(|s| self.simple(view, s, el, depth))
    }

    fn attr_of(el: NodeRef<'d>, name: &str) -> Option<&'d str> {
        el.attrs()
            .find(|a| a.ns == Namespace::None && a.name_str == name)
            .map(|a| a.value)
    }

    fn simple(&mut self, view: &SheetView<'_>, s: &Simple, el: NodeRef<'d>, depth: u32) -> bool {
        match *s {
            Simple::Universal => true,
            Simple::Type(r) => el.local_name() == view.str(r),
            Simple::Id(r) => match el.attr(atoms::ID) {
                Some(v) => {
                    let want = view.str(r);
                    if self.quirks {
                        v.eq_ignore_ascii_case(want)
                    } else {
                        v == want
                    }
                }
                None => false,
            },
            Simple::Class(r) => match el.attr(atoms::CLASS) {
                Some(v) => {
                    let want = view.str(r);
                    v.split(|c: char| c.is_ascii_whitespace()).any(|c| {
                        if self.quirks {
                            c.eq_ignore_ascii_case(want)
                        } else {
                            c == want
                        }
                    })
                }
                None => false,
            },
            Simple::Attr {
                name,
                op,
                value,
                ci,
            } => {
                let Some(v) = Self::attr_of(el, view.str(name)) else {
                    return false;
                };
                attr_matches(v, op, view.str(value), ci)
            }
            Simple::Pseudo(p) => self.pseudo(p, el),
            Simple::Nth {
                a,
                b,
                last,
                of_type,
            } => {
                let info = self.nth_info(el);
                let p = match (last, of_type) {
                    (false, false) => info.pos,
                    (true, false) => info.count + 1 - info.pos,
                    (false, true) => info.type_pos,
                    (true, true) => info.type_count + 1 - info.type_pos,
                };
                nth_matches(a, b, p)
            }
            Simple::Lang(r) => {
                let want = view.str(r);
                let mut cur = Some(el);
                while let Some(e) = cur {
                    let v = e
                        .attr(atoms::LANG)
                        .or_else(|| e.attr_ns(Namespace::Xml, atoms::LANG));
                    if let Some(v) = v {
                        return v.eq_ignore_ascii_case(want)
                            || (v.len() > want.len()
                                && v.get(..want.len())
                                    .is_some_and(|p| p.eq_ignore_ascii_case(want))
                                && v.as_bytes().get(want.len()) == Some(&b'-'));
                    }
                    cur = parent_el(e);
                }
                false
            }
            Simple::Not(list) => !self.any_of(view, list, el, depth),
            Simple::Is(list) => self.any_of(view, list, el, depth),
            Simple::Never => false,
            Simple::PseudoElement(p) => self.pseudo_element == p,
        }
    }

    fn is_html(el: NodeRef<'_>, names: &[Atom]) -> bool {
        el.namespace() == Namespace::Html && names.contains(&el.name())
    }

    fn pseudo(&mut self, p: PseudoClass, el: NodeRef<'d>) -> bool {
        use PseudoClass as P;
        match p {
            P::Root => el.parent().is_some_and(|p| p.kind() == NodeKind::Document),
            P::Empty => !el.children().any(|c| match c.kind() {
                NodeKind::Element => true,
                NodeKind::Text => c.text().is_some_and(|t| !t.is_empty()),
                _ => false,
            }),
            P::FirstChild => self.nth_info(el).pos == 1,
            P::LastChild => {
                let i = self.nth_info(el);
                i.pos == i.count
            }
            P::OnlyChild => self.nth_info(el).count == 1,
            P::FirstOfType => self.nth_info(el).type_pos == 1,
            P::LastOfType => {
                let i = self.nth_info(el);
                i.type_pos == i.type_count
            }
            P::OnlyOfType => self.nth_info(el).type_count == 1,
            P::Link | P::AnyLink => {
                Self::is_html(el, &[atoms::A, atoms::AREA, atoms::LINK])
                    && el.attr(atoms::HREF).is_some()
            }
            P::Hover => self.state.is_some_and(|s| s.hover.contains(&el.id())),
            P::Active => self.state.is_some_and(|s| s.active.contains(&el.id())),
            P::Focus => self.state.is_some_and(|s| s.focus == Some(el.id())),
            P::FocusVisible => self
                .state
                .is_some_and(|s| s.focus_visible && s.focus == Some(el.id())),
            P::FocusWithin => self
                .state
                .is_some_and(|s| s.focus_within.contains(&el.id())),
            P::Checked => {
                let live = self.state.and_then(|s| s.checked.get(&el.id()).copied());
                if let Some(c) = live {
                    return c;
                }
                (Self::is_html(el, &[atoms::INPUT])
                    && el.attr(atoms::CHECKED).is_some()
                    && el.attr(atoms::TYPE).is_some_and(|t| {
                        t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio")
                    }))
                    || (Self::is_html(el, &[atoms::OPTION]) && el.attr(atoms::SELECTED).is_some())
            }
            P::Disabled | P::Enabled => {
                let form = Self::is_html(
                    el,
                    &[
                        atoms::BUTTON,
                        atoms::INPUT,
                        atoms::SELECT,
                        atoms::TEXTAREA,
                        atoms::OPTGROUP,
                        atoms::OPTION,
                        atoms::FIELDSET,
                    ],
                );
                let disabled = el.attr(atoms::DISABLED).is_some();
                form && (disabled == (p == P::Disabled))
            }
            P::Required | P::Optional => {
                let form = Self::is_html(el, &[atoms::INPUT, atoms::SELECT, atoms::TEXTAREA]);
                let req = el.attr(atoms::REQUIRED).is_some();
                form && (req == (p == P::Required))
            }
            P::ReadWrite | P::ReadOnly => {
                let rw = Self::is_html(el, &[atoms::INPUT, atoms::TEXTAREA])
                    && el.attr(atoms::READONLY).is_none()
                    && el.attr(atoms::DISABLED).is_none();
                rw == (p == P::ReadWrite)
            }
            P::Defined => true,
        }
    }

    fn nth_info(&mut self, el: NodeRef<'d>) -> NthInfo {
        if let Some(i) = self.nth.get(&idx(el)) {
            return *i;
        }
        let siblings: Vec<NodeRef<'d>> = match el.parent() {
            Some(p) => p.children().filter(|c| c.is_element()).collect(),
            None => vec![el],
        };
        let count = siblings.len() as u32;
        let mut type_counts: HashMap<(Namespace, Atom), u32> = HashMap::new();
        let mut type_pos = Vec::with_capacity(siblings.len());
        for s in &siblings {
            let c = type_counts.entry((s.namespace(), s.name())).or_insert(0);
            *c += 1;
            type_pos.push(*c);
        }
        for (n, s) in siblings.iter().enumerate() {
            let tc = type_counts
                .get(&(s.namespace(), s.name()))
                .copied()
                .unwrap_or(1);
            self.nth.insert(
                idx(*s),
                NthInfo {
                    pos: n as u32 + 1,
                    count,
                    type_pos: type_pos.get(n).copied().unwrap_or(1),
                    type_count: tc,
                },
            );
        }
        self.nth.get(&idx(el)).copied().unwrap_or(NthInfo {
            pos: 1,
            count: 1,
            type_pos: 1,
            type_count: 1,
        })
    }
}

fn nth_matches(a: i32, b: i32, p: u32) -> bool {
    let (a, b, p) = (a as i64, b as i64, p as i64);
    if a == 0 {
        return p == b;
    }
    let d = p - b;
    d % a == 0 && d / a >= 0
}

fn attr_matches(v: &str, op: AttrOp, want: &str, ci: bool) -> bool {
    let eq = |a: &str, b: &str| {
        if ci {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let starts =
        |a: &str, p: &str| a.len() >= p.len() && a.get(..p.len()).is_some_and(|x| eq(x, p));
    let ends = |a: &str, p: &str| {
        a.len() >= p.len() && a.get(a.len() - p.len()..).is_some_and(|x| eq(x, p))
    };
    match op {
        AttrOp::Exists => true,
        AttrOp::Equals => eq(v, want),
        AttrOp::Includes => {
            !want.is_empty()
                && !want.contains(|c: char| c.is_ascii_whitespace())
                && v.split(|c: char| c.is_ascii_whitespace())
                    .any(|w| eq(w, want))
        }
        AttrOp::DashMatch => {
            eq(v, want) || (starts(v, want) && v.as_bytes().get(want.len()) == Some(&b'-'))
        }
        AttrOp::Prefix => !want.is_empty() && starts(v, want),
        AttrOp::Suffix => !want.is_empty() && ends(v, want),
        AttrOp::Substring => {
            if want.is_empty() {
                return false;
            }
            if ci {
                v.to_ascii_lowercase().contains(&want.to_ascii_lowercase())
            } else {
                v.contains(want)
            }
        }
    }
}

/// The key a selector is indexed under: its rightmost compound's id, else a class, else the
/// type name (all ASCII-lowercased), else none.
pub(crate) enum IndexKey<'a> {
    Id(&'a str),
    Class(&'a str),
    Tag(&'a str),
    Other,
}

pub(crate) fn index_key<'a>(view: &SheetView<'a>, sel: &Selector) -> IndexKey<'a> {
    let Some(right) = view.compounds(sel.compounds).first() else {
        return IndexKey::Other;
    };
    let simples = view.simples(right.simples);
    for s in simples {
        if let Simple::Id(r) = s {
            return IndexKey::Id(view.str(*r));
        }
    }
    for s in simples {
        if let Simple::Class(r) = s {
            return IndexKey::Class(view.str(*r));
        }
    }
    for s in simples {
        if let Simple::Type(r) = s {
            return IndexKey::Tag(view.str(*r));
        }
    }
    IndexKey::Other
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nth() {
        assert!(nth_matches(2, 1, 1));
        assert!(nth_matches(2, 1, 3));
        assert!(!nth_matches(2, 1, 2));
        assert!(nth_matches(-1, 3, 3));
        assert!(nth_matches(-1, 3, 1));
        assert!(!nth_matches(-1, 3, 4));
        assert!(nth_matches(0, 5, 5));
        assert!(nth_matches(i32::MIN, i32::MAX, 7) || !nth_matches(i32::MIN, i32::MAX, 7));
    }

    #[test]
    fn attrs() {
        assert!(attr_matches("a b c", AttrOp::Includes, "b", false));
        assert!(attr_matches("en-US", AttrOp::DashMatch, "en", false));
        assert!(attr_matches("HELLO", AttrOp::Prefix, "he", true));
        assert!(!attr_matches("x", AttrOp::Prefix, "", false));
    }

    const STATE_TREE: &str = r#"<!DOCTYPE html><body><div id=o><a id=a href="/x">t</a></div>
        <form id=f><input id=c type=checkbox checked><input id=t></form>"#;

    /// Sets up an element state for a document.
    type Setup<'a> = &'a dyn Fn(&Document, &mut ElementState);

    /// Ids of elements `sel` matches under `state`, and the engine's dynamic mask.
    fn matched_with(sel: &str, state: Option<Setup<'_>>) -> (Vec<String>, u8) {
        let doc = resincore_html::parse_str(STATE_TREE, &resincore_html::ParseOptions::default())
            .document;
        let mut engine = crate::StyleEngine::new(crate::Viewport::from_px(800, 600));
        let css = format!("{sel} {{ min-width: 7px }}");
        let (sheet, _) =
            crate::parse_stylesheet(&css, crate::Origin::Author, &crate::CssLimits::default());
        engine.add_sheet(sheet);
        let mut st = ElementState::new();
        if let Some(f) = state {
            f(&doc, &mut st);
        }
        let styles = engine.style_document_with_state(&doc, state.map(|_| &st));
        let root = doc.get(doc.root()).expect("root");
        let ids = root
            .descendants()
            .filter(|n| n.is_element())
            .filter(|n| {
                styles
                    .get(n.id())
                    .is_some_and(|c| c.min_width == crate::Length::Px(7 * crate::PX))
            })
            .filter_map(|n| n.attr(atoms::ID).map(str::to_string))
            .collect();
        (ids, engine.dynamic_pseudo_classes())
    }

    fn id(doc: &Document, id: &str) -> NodeId {
        doc.get(doc.root())
            .expect("root")
            .descendants()
            .find(|n| n.attr(atoms::ID) == Some(id))
            .expect("id")
            .id()
    }

    #[test]
    fn dynamic_pseudo_classes_follow_element_state() {
        // Without state nothing is hovered, active or focused.
        assert_eq!(matched_with(":hover", None).0, Vec::<String>::new());
        let hover_a = |d: &Document, s: &mut ElementState| s.set_hover(d, Some(id(d, "a")));
        let (ids, mask) = matched_with(":hover", Some(&hover_a));
        assert!(
            ids.contains(&"a".to_owned()) && ids.contains(&"o".to_owned()),
            "{ids:?}"
        );
        assert_eq!(mask & dynamic::HOVER, dynamic::HOVER);
        assert_eq!(mask & dynamic::FOCUS, 0, "the sheet has no :focus");
        assert_eq!(
            matched_with("a:active", Some(&hover_a)).0,
            Vec::<String>::new()
        );
        let press = |d: &Document, s: &mut ElementState| s.set_active(d, Some(id(d, "a")));
        assert_eq!(
            matched_with("a:active", Some(&press)).0,
            vec!["a".to_owned()]
        );

        let focus_mouse =
            |d: &Document, s: &mut ElementState| s.set_focus(d, Some(id(d, "t")), false);
        assert_eq!(
            matched_with(":focus", Some(&focus_mouse)).0,
            vec!["t".to_owned()]
        );
        assert_eq!(
            matched_with(":focus-visible", Some(&focus_mouse)).0,
            Vec::<String>::new()
        );
        let (ids, mask) = matched_with("form:focus-within", Some(&focus_mouse));
        assert_eq!(ids, vec!["f".to_owned()]);
        assert_eq!(mask & dynamic::FOCUS, dynamic::FOCUS);
        let focus_key = |d: &Document, s: &mut ElementState| s.set_focus(d, Some(id(d, "t")), true);
        assert_eq!(
            matched_with(":focus-visible", Some(&focus_key)).0,
            vec!["t".to_owned()]
        );

        // Live checkedness overrides the attribute.
        assert_eq!(matched_with(":checked", None).0, vec!["c".to_owned()]);
        let uncheck = |d: &Document, s: &mut ElementState| s.set_checked(id(d, "c"), false);
        let (ids, mask) = matched_with(":checked", Some(&uncheck));
        assert_eq!(ids, Vec::<String>::new());
        assert_eq!(mask & dynamic::CHECKED, dynamic::CHECKED);
        let check_t = |d: &Document, s: &mut ElementState| s.set_checked(id(d, "t"), true);
        assert_eq!(
            matched_with(":checked", Some(&check_t)).0,
            vec!["c".to_owned(), "t".to_owned()]
        );
    }
}
