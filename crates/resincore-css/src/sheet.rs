//! Flat, index-based stylesheet records shared by the compiled UA sheet (`&'static` data from
//! `cargo xtask gen css-ua`) and parsed author sheets (`Vec`s). Matching and the cascade run
//! over one borrowed [`SheetView`], whatever owns the records.
//!
//! Strings are byte ranges into one string blob; nested selector lists (`:is()`, `:not()`)
//! are ranges into the same selector table. Nothing here is a pointer tree, so dropping a
//! sheet never recurses.

use crate::generated::{Kw, PropId, Sh};
use crate::media::MediaQueryList;
use crate::syntax::Item;
use crate::values::{Rgba, Unit};

/// A `u32` index or byte range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub(crate) struct R32 {
    pub start: u32,
    pub end: u32,
}

impl R32 {
    pub const EMPTY: R32 = R32 { start: 0, end: 0 };

    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    pub fn range(self) -> core::ops::Range<usize> {
        self.start as usize..(self.end as usize).max(self.start as usize)
    }

    pub fn len(self) -> usize {
        self.end.saturating_sub(self.start) as usize
    }
}

/// How a compound relates to the compound stored after it (the one to its left in the
/// source). Compounds of a selector are stored right to left; the leftmost has `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Combinator {
    None,
    Descendant,
    Child,
    NextSibling,
    LaterSibling,
}

/// Attribute selector operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

/// Argument-less pseudo-classes that can match in phase 2 (dynamic ones are [`Simple::Never`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PseudoClass {
    Root,
    Empty,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    Link,
    AnyLink,
    Checked,
    Disabled,
    Enabled,
    Required,
    Optional,
    ReadOnly,
    ReadWrite,
    Defined,
    // Dynamic state from `selector::ElementState` (phase 3, WP-IX).
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
}

/// One simple selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Simple {
    /// `*`.
    Universal,
    /// A type selector (lowercased name, string range).
    Type(R32),
    /// `#id`.
    Id(R32),
    /// `.class`.
    Class(R32),
    /// `[name op value i?]` (lowercased name).
    Attr {
        name: R32,
        op: AttrOp,
        value: R32,
        ci: bool,
    },
    /// An argument-less pseudo-class.
    Pseudo(PseudoClass),
    /// `:nth-child(An+B)` and friends.
    Nth {
        a: i32,
        b: i32,
        last: bool,
        of_type: bool,
    },
    /// `:lang(x)`.
    Lang(R32),
    /// `:not(list)`: range of selectors.
    Not(R32),
    /// `:is(list)` / `:where(list)`: range of selectors.
    Is(R32),
    /// Never matches an element: dynamic pseudo-classes (`:hover`, `:visited`, …) and
    /// pseudo-elements other than `::before` and `::after`.
    Never,
    /// `::before` ([`PSEUDO_BEFORE`]) or `::after` ([`PSEUDO_AFTER`]), last in the subject
    /// compound: matches only when the style engine styles that pseudo-element.
    PseudoElement(u8),
}

/// [`Simple::PseudoElement`] of `::before`.
pub(crate) const PSEUDO_BEFORE: u8 = 1;
/// [`Simple::PseudoElement`] of `::after`.
pub(crate) const PSEUDO_AFTER: u8 = 2;

/// One compound selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Compound {
    pub simples: R32,
    pub combinator: Combinator,
}

/// One complex selector: compounds right to left, plus its specificity
/// (`a << 20 | b << 10 | c`, each saturating at 1023).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Selector {
    pub compounds: R32,
    pub specificity: u32,
}

/// One style rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rule {
    pub selectors: R32,
    pub decls: R32,
    /// Range into [`SheetView::media_refs`]: every listed media query list must match.
    pub media: R32,
}

/// A font family entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Family {
    Generic(Kw),
    Named(R32),
}

/// CSS-wide keywords (`revert` and `revert-layer` are treated as `unset`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Wide {
    Inherit,
    Initial,
    Unset,
}

/// A specified value of one longhand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Value {
    Wide(Wide),
    Kw(Kw),
    Len(f32, Unit),
    Num(f32),
    Color(Rgba),
    Families(R32),
    Deco(u8),
    /// An `<integer>` (`z-index`, `order`), clamped to `i32`.
    Int(i32),
    /// Two lengths (`border-spacing`: horizontal, vertical).
    Pair(f32, Unit, f32, Unit),
    /// `aspect-ratio`: width / height, and whether `auto` was given too.
    Ratio(f32, f32, bool),
    /// A math function (`calc()`, `min()`, `max()`, `clamp()`): its items in the token store,
    /// evaluated when the value is computed (see [`crate::calc`]).
    Calc(R32),
    /// A computed math function with both parts: CSS px plus percent (exists only while a
    /// value is applied; never stored in a sheet).
    Mix(f32, f32),
    /// Contains `var()`: substitute, then parse as the shorthand (or the longhand itself).
    Pending {
        shorthand: Option<Sh>,
        tokens: R32,
    },
    /// A custom property value (items, whitespace trimmed).
    Tokens(R32),
}

/// What a declaration sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Prop(PropId),
    /// A custom property; the name (with `--`) is a string range.
    Custom(R32),
}

/// One declaration (shorthands are already expanded).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Decl {
    pub target: Target,
    pub important: bool,
    pub value: Value,
}

/// Borrowed view of a sheet's records.
#[derive(Clone, Copy)]
pub(crate) struct SheetView<'a> {
    pub strings: &'a str,
    pub rules: &'a [Rule],
    pub selectors: &'a [Selector],
    pub compounds: &'a [Compound],
    pub simples: &'a [Simple],
    pub decls: &'a [Decl],
    pub families: &'a [Family],
    pub tokens: &'a [Item],
    pub media_refs: &'a [u32],
}

impl<'a> SheetView<'a> {
    pub fn str(&self, r: R32) -> &'a str {
        self.strings.get(r.range()).unwrap_or("")
    }

    pub fn selectors(&self, r: R32) -> &'a [Selector] {
        self.selectors.get(r.range()).unwrap_or(&[])
    }

    pub fn compounds(&self, r: R32) -> &'a [Compound] {
        self.compounds.get(r.range()).unwrap_or(&[])
    }

    pub fn simples(&self, r: R32) -> &'a [Simple] {
        self.simples.get(r.range()).unwrap_or(&[])
    }

    pub fn decls(&self, r: R32) -> &'a [Decl] {
        self.decls.get(r.range()).unwrap_or(&[])
    }

    pub fn families(&self, r: R32) -> &'a [Family] {
        self.families.get(r.range()).unwrap_or(&[])
    }

    pub fn tokens(&self, r: R32) -> &'a [Item] {
        self.tokens.get(r.range()).unwrap_or(&[])
    }
}

/// The user-agent stylesheet compiled to static data by `cargo xtask gen css-ua`.
///
/// No CSS text is kept or parsed at run time (gate `style.ua_parse_at_startup = 0`).
#[derive(Debug)]
pub struct CompiledSheet {
    pub(crate) strings: &'static str,
    pub(crate) rules: &'static [Rule],
    pub(crate) selectors: &'static [Selector],
    pub(crate) compounds: &'static [Compound],
    pub(crate) simples: &'static [Simple],
    pub(crate) decls: &'static [Decl],
    pub(crate) families: &'static [Family],
}

impl CompiledSheet {
    /// Number of style rules.
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Number of declarations (after shorthand expansion).
    pub fn declaration_count(&self) -> usize {
        self.decls.len()
    }

    pub(crate) fn view(&self) -> SheetView<'static> {
        SheetView {
            strings: self.strings,
            rules: self.rules,
            selectors: self.selectors,
            compounds: self.compounds,
            simples: self.simples,
            decls: self.decls,
            families: self.families,
            tokens: &[],
            media_refs: &[],
        }
    }
}

/// Owned sheet records: parsed author sheets, `style=""` blocks and scratch storage for
/// values parsed after `var()` substitution.
#[derive(Clone, Debug, Default)]
pub(crate) struct SheetData {
    pub strings: String,
    pub rules: Vec<Rule>,
    pub selectors: Vec<Selector>,
    pub compounds: Vec<Compound>,
    pub simples: Vec<Simple>,
    pub decls: Vec<Decl>,
    pub families: Vec<Family>,
    pub tokens: Vec<Item>,
    pub media_refs: Vec<u32>,
    pub media: Vec<MediaQueryList>,
    /// `@keyframes` rules in source order (css-animations design §2).
    pub keyframes: Vec<KeyframesRule>,
}

/// One `@keyframes` rule: its name, the `@media` lists around it, and per keyframe selector
/// the offset (`0.0..=1.0`) and the declarations (in [`SheetData::decls`]).
#[derive(Clone, Debug, Default)]
pub(crate) struct KeyframesRule {
    pub name: Box<str>,
    pub media: R32,
    pub frames: Vec<(f64, R32)>,
}

impl SheetData {
    pub fn view(&self) -> SheetView<'_> {
        SheetView {
            strings: &self.strings,
            rules: &self.rules,
            selectors: &self.selectors,
            compounds: &self.compounds,
            simples: &self.simples,
            decls: &self.decls,
            families: &self.families,
            tokens: &self.tokens,
            media_refs: &self.media_refs,
        }
    }

    /// Append a string to the blob.
    pub fn push_str(&mut self, s: &str) -> R32 {
        let a = self.strings.len() as u32;
        self.strings.push_str(s);
        R32::new(a, self.strings.len() as u32)
    }

    /// Copy the items `s..e` (a run of siblings) into the token store. Block ends are rebased
    /// to be relative to the start of the stored range, so `view().tokens(r)` is a
    /// self-contained item list.
    pub fn push_items(&mut self, items: &[Item], s: usize, e: usize) -> R32 {
        let e = e.min(items.len());
        let base = self.tokens.len();
        if let Some(src) = items.get(s..e) {
            self.tokens.extend(src.iter().map(|it| match it {
                Item::Block { kind, end } => Item::Block {
                    kind: kind.clone(),
                    end: ((*end as usize).clamp(s, e) - s) as u32,
                },
                t => t.clone(),
            }));
        }
        R32::new(base as u32, self.tokens.len() as u32)
    }

    /// Push the components `a` and `b` (each `[start, end)` of `items`) as one token list,
    /// separated by white space.
    pub fn push_pair(&mut self, items: &[Item], a: (usize, usize), b: (usize, usize)) -> R32 {
        let base = self.tokens.len();
        for (n, (s, e)) in [a, b].into_iter().enumerate() {
            let e = e.min(items.len());
            if n == 1 {
                self.tokens
                    .push(Item::Token(crate::syntax::Token::Whitespace));
            }
            let off = self.tokens.len() - base;
            if let Some(src) = items.get(s..e) {
                self.tokens.extend(src.iter().map(|it| match it {
                    Item::Block { kind, end } => Item::Block {
                        kind: kind.clone(),
                        end: ((*end as usize).clamp(s, e) - s + off) as u32,
                    },
                    t => t.clone(),
                }));
            }
        }
        R32::new(base as u32, self.tokens.len() as u32)
    }

    /// Clear everything, keeping allocations.
    pub fn clear(&mut self) {
        self.strings.clear();
        self.rules.clear();
        self.selectors.clear();
        self.compounds.clear();
        self.simples.clear();
        self.decls.clear();
        self.families.clear();
        self.tokens.clear();
        self.media_refs.clear();
        self.media.clear();
        self.keyframes.clear();
    }
}
