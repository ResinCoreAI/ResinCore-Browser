//! Generated content: the `content` property of `::before` / `::after` (CSS Generated
//! Content 3 §2) and CSS counters (`counter-reset`, `counter-set`, `counter-increment`,
//! `counter()`, `counters()`; CSS Lists 3 §4).
//!
//! The values are kept as component values in the sheets and parsed here when computed.
//! [`Counters`] keeps the counters in scope during the document walk of the style engine,
//! which resolves each pseudo-element's `content` to its final text.

use std::sync::Arc;

use crate::computed::ListStyleType;
use crate::syntax::{self, BlockKind, Item, Token};

/// One part of a computed `content` value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ContentItem {
    /// A string.
    Text(Arc<str>),
    /// `counter(name, style)`.
    Counter {
        /// The counter name.
        name: Arc<str>,
        /// The counter style.
        style: ListStyleType,
    },
    /// `counters(name, separator, style)`.
    Counters {
        /// The counter name.
        name: Arc<str>,
        /// The string between the values of nested counters.
        separator: Arc<str>,
        /// The counter style.
        style: ListStyleType,
    },
    /// `attr(name)`: the value of the element's attribute (empty when it is missing).
    Attr(Arc<str>),
    /// `open-quote`.
    OpenQuote,
    /// `close-quote`.
    CloseQuote,
}

/// Computed `counter-reset`, `counter-set` and `counter-increment` of an element: (name,
/// value) pairs in order. Empty lists are `none`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CounterOps {
    /// `counter-reset`.
    pub reset: Vec<(Arc<str>, i32)>,
    /// `counter-set`.
    pub set: Vec<(Arc<str>, i32)>,
    /// `counter-increment`.
    pub increment: Vec<(Arc<str>, i32)>,
}

impl CounterOps {
    /// Every list is `none`.
    pub fn is_empty(&self) -> bool {
        self.reset.is_empty() && self.set.is_empty() && self.increment.is_empty()
    }
}

/// Which counter property a list belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CounterProp {
    Reset,
    Set,
    Increment,
}

fn non_ws(items: &[Item], s: usize, e: usize) -> Vec<usize> {
    syntax::siblings(items, s, e)
        .filter(|&k| !items[k].is_ws())
        .collect()
}

fn ident_eq(it: Option<&Item>, want: &str) -> bool {
    matches!(it, Some(Item::Token(Token::Ident(n))) if n.eq_ignore_ascii_case(want))
}

/// A `<counter-style>` keyword of `counter()` (unknown names fall back to `decimal`, as an
/// undefined counter style does).
fn counter_style(name: &str) -> ListStyleType {
    match name.to_ascii_lowercase().as_str() {
        "disc" => ListStyleType::Disc,
        "circle" => ListStyleType::Circle,
        "square" => ListStyleType::Square,
        "decimal-leading-zero" => ListStyleType::DecimalLeadingZero,
        "thai" => ListStyleType::Thai,
        "lower-alpha" | "lower-latin" => ListStyleType::LowerAlpha,
        "upper-alpha" | "upper-latin" => ListStyleType::UpperAlpha,
        "lower-roman" => ListStyleType::LowerRoman,
        "upper-roman" => ListStyleType::UpperRoman,
        "none" => ListStyleType::None,
        _ => ListStyleType::Decimal,
    }
}

/// A custom identifier usable as a counter name (not a CSS-wide keyword or `none`).
fn counter_name(it: Option<&Item>) -> Option<Arc<str>> {
    match it {
        Some(Item::Token(Token::Ident(n)))
            if !["none", "inherit", "initial", "unset", "default", "revert"]
                .iter()
                .any(|k| n.eq_ignore_ascii_case(k)) =>
        {
            Some(Arc::from(&**n))
        }
        _ => None,
    }
}

/// Parse the arguments of `counter()` / `counters()` at block `k`.
fn counter_fn(items: &[Item], k: usize, nested: bool) -> Option<ContentItem> {
    let (s, e) = syntax::block_contents(items, k);
    // Split the arguments at commas.
    let mut args: Vec<Vec<usize>> = vec![Vec::new()];
    for i in syntax::siblings(items, s, e) {
        match &items[i] {
            Item::Token(Token::Comma) => args.push(Vec::new()),
            Item::Token(Token::Whitespace) => {}
            _ => args.last_mut()?.push(i),
        }
    }
    let one = |a: &Vec<usize>| -> Option<usize> { (a.len() == 1).then(|| a[0]) };
    let name = counter_name(items.get(one(args.first()?)?))?;
    if nested {
        let sep = match items.get(one(args.get(1)?)?) {
            Some(Item::Token(Token::String(v))) => Arc::from(&**v),
            _ => return None,
        };
        let style = match args.get(2) {
            None => ListStyleType::Decimal,
            Some(a) => match items.get(one(a)?) {
                Some(Item::Token(Token::Ident(n))) => counter_style(n),
                _ => return None,
            },
        };
        if args.len() > 3 {
            return None;
        }
        Some(ContentItem::Counters {
            name,
            separator: sep,
            style,
        })
    } else {
        let style = match args.get(1) {
            None => ListStyleType::Decimal,
            Some(a) => match items.get(one(a)?) {
                Some(Item::Token(Token::Ident(n))) => counter_style(n),
                _ => return None,
            },
        };
        if args.len() > 2 {
            return None;
        }
        Some(ContentItem::Counter { name, style })
    }
}

/// Parse a `content` value in `items[s..e]`: `Some(None)` for `normal` / `none`,
/// `Some(Some(list))` for a content list, `None` when the value is invalid.
///
/// Images (`url()`, gradients) are accepted and generate nothing; the alternative text after
/// `/` is ignored.
pub(crate) fn parse_content(
    items: &[Item],
    s: usize,
    e: usize,
) -> Option<Option<Arc<[ContentItem]>>> {
    let toks = non_ws(items, s, e);
    if toks.is_empty() {
        return None;
    }
    if toks.len() == 1
        && (ident_eq(items.get(toks[0]), "normal") || ident_eq(items.get(toks[0]), "none"))
    {
        return Some(None);
    }
    let mut out = Vec::new();
    for &k in &toks {
        match &items[k] {
            Item::Token(Token::String(v)) => out.push(ContentItem::Text(Arc::from(&**v))),
            Item::Token(Token::Url(_)) => {}
            // The alternative text for speech follows: not rendered.
            Item::Token(Token::Delim('/')) => break,
            Item::Token(Token::Ident(n)) => match n.to_ascii_lowercase().as_str() {
                "open-quote" => out.push(ContentItem::OpenQuote),
                "close-quote" => out.push(ContentItem::CloseQuote),
                "no-open-quote" | "no-close-quote" => {}
                _ => return None,
            },
            Item::Block {
                kind: BlockKind::Function(f),
                ..
            } => match f.to_ascii_lowercase().as_str() {
                "counter" => out.push(counter_fn(items, k, false)?),
                "counters" => out.push(counter_fn(items, k, true)?),
                "attr" => {
                    let (a, b) = syntax::block_contents(items, k);
                    let args = non_ws(items, a, b);
                    let name = match args.first().map(|&i| &items[i]) {
                        Some(Item::Token(Token::Ident(n))) => Arc::from(&*n.to_ascii_lowercase()),
                        _ => return None,
                    };
                    out.push(ContentItem::Attr(name));
                }
                "url"
                | "image-set"
                | "-webkit-image-set"
                | "linear-gradient"
                | "radial-gradient"
                | "conic-gradient"
                | "repeating-linear-gradient"
                | "repeating-radial-gradient"
                | "repeating-conic-gradient" => {}
                _ => return None,
            },
            _ => return None,
        }
    }
    Some(Some(Arc::from(out)))
}

/// Parse a `counter-reset` / `counter-set` / `counter-increment` value in `items[s..e]`:
/// `none` or `[<name> <integer>?]+`. The default value is 0 for reset and set and 1 for
/// increment. `None` when invalid.
pub(crate) fn parse_counter_list(
    items: &[Item],
    s: usize,
    e: usize,
    prop: CounterProp,
) -> Option<Vec<(Arc<str>, i32)>> {
    let toks = non_ws(items, s, e);
    if toks.is_empty() {
        return None;
    }
    if toks.len() == 1 && ident_eq(items.get(toks[0]), "none") {
        return Some(Vec::new());
    }
    let default = if prop == CounterProp::Increment { 1 } else { 0 };
    let mut out: Vec<(Arc<str>, i32)> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let name = counter_name(items.get(toks[i]))?;
        i += 1;
        let value = match items.get(toks.get(i).copied().unwrap_or(usize::MAX)) {
            Some(Item::Token(Token::Number(n))) if n.is_integer => {
                i += 1;
                n.value.clamp(i32::MIN as f64, i32::MAX as f64) as i32
            }
            _ => default,
        };
        out.push((name, value));
    }
    Some(out)
}

/// The text of counter value `v` in style `style` (CSS Counter Styles 3 §6 for the
/// predefined styles; values outside a style's range fall back to `decimal`).
pub fn format_counter(v: i32, style: ListStyleType) -> String {
    match style {
        ListStyleType::None => String::new(),
        ListStyleType::Disc => "\u{2022}".into(),
        ListStyleType::Circle => "\u{25E6}".into(),
        ListStyleType::Square => "\u{25AA}".into(),
        ListStyleType::Decimal => v.to_string(),
        ListStyleType::DecimalLeadingZero => {
            if (0..10).contains(&v) {
                format!("0{v}")
            } else if (-9..0).contains(&v) {
                format!("-0{}", -v)
            } else {
                v.to_string()
            }
        }
        ListStyleType::Thai => v
            .to_string()
            .chars()
            .map(|c| match c.to_digit(10) {
                Some(d) => char::from_u32(0x0E50 + d).unwrap_or(c),
                None => c,
            })
            .collect(),
        ListStyleType::LowerAlpha | ListStyleType::UpperAlpha => {
            if v < 1 {
                return v.to_string();
            }
            let base = if style == ListStyleType::LowerAlpha {
                b'a'
            } else {
                b'A'
            };
            let mut n = v as u64;
            let mut out = Vec::new();
            while n > 0 {
                n -= 1;
                out.push(base + (n % 26) as u8);
                n /= 26;
            }
            out.reverse();
            String::from_utf8(out).unwrap_or_default()
        }
        ListStyleType::LowerRoman | ListStyleType::UpperRoman => {
            if !(1..=3999).contains(&v) {
                return v.to_string();
            }
            const R: [(i32, &str); 13] = [
                (1000, "m"),
                (900, "cm"),
                (500, "d"),
                (400, "cd"),
                (100, "c"),
                (90, "xc"),
                (50, "l"),
                (40, "xl"),
                (10, "x"),
                (9, "ix"),
                (5, "v"),
                (4, "iv"),
                (1, "i"),
            ];
            let mut n = v;
            let mut s = String::new();
            for (val, sym) in R {
                while n >= val {
                    s.push_str(sym);
                    n -= val;
                }
            }
            if style == ListStyleType::UpperRoman {
                s.make_ascii_uppercase();
            }
            s
        }
    }
}

/// Most counters kept in scope at once (bounds the work of hostile pages).
const MAX_COUNTERS: usize = 4096;

/// The counters in scope during the style engine's document walk (CSS Lists 3 §4.4).
///
/// A counter created on an element is in scope for the element, its following siblings and
/// all their descendants: each entry records the depth of the creating element's parent, and
/// entries are dropped when the walk reaches an element at that depth or above.
#[derive(Debug, Default)]
pub(crate) struct Counters {
    /// (name, value, depth of the creating element's parent), innermost last.
    stack: Vec<(Arc<str>, i32, u32)>,
    /// Open/close quote nesting depth.
    quote_depth: u32,
}

impl Counters {
    /// The walk reaches an element (or pseudo-element) at `depth`: drop counters out of scope.
    pub(crate) fn enter(&mut self, depth: u32) {
        while self.stack.last().is_some_and(|c| c.2 >= depth) {
            self.stack.pop();
        }
    }

    fn find(&mut self, name: &str) -> Option<&mut (Arc<str>, i32, u32)> {
        self.stack.iter_mut().rev().find(|c| &*c.0 == name)
    }

    /// Apply an element's counter properties: reset, then set, then increment (CSS Lists 3
    /// §4.5). `depth` is the element's depth.
    pub(crate) fn apply(&mut self, ops: &CounterOps, depth: u32) {
        let parent_depth = depth.saturating_sub(1);
        for (name, v) in &ops.reset {
            // A reset on an element whose previous sibling created the same counter
            // replaces it (same scope level).
            match self.stack.last_mut() {
                Some(c) if c.0 == *name && c.2 == parent_depth => c.1 = *v,
                _ => self.push(name.clone(), *v, parent_depth),
            }
        }
        for (name, v) in &ops.set {
            match self.find(name) {
                Some(c) => c.1 = *v,
                None => self.push(name.clone(), *v, parent_depth),
            }
        }
        for (name, v) in &ops.increment {
            match self.find(name) {
                Some(c) => c.1 = c.1.saturating_add(*v),
                None => self.push(name.clone(), *v, parent_depth),
            }
        }
    }

    fn push(&mut self, name: Arc<str>, v: i32, parent_depth: u32) {
        if self.stack.len() < MAX_COUNTERS {
            self.stack.push((name, v, parent_depth));
        }
    }

    /// The text of a content list for an element whose attributes `attr` returns.
    pub(crate) fn resolve(
        &mut self,
        list: &[ContentItem],
        attr: &dyn Fn(&str) -> Option<String>,
    ) -> String {
        let mut out = String::new();
        for it in list {
            match it {
                ContentItem::Text(t) => out.push_str(t),
                ContentItem::Counter { name, style } => {
                    let v = self.find(name).map_or(0, |c| c.1);
                    out.push_str(&format_counter(v, *style));
                }
                ContentItem::Counters {
                    name,
                    separator,
                    style,
                } => {
                    let values: Vec<i32> = self
                        .stack
                        .iter()
                        .filter(|c| c.0 == *name)
                        .map(|c| c.1)
                        .collect();
                    if values.is_empty() {
                        out.push_str(&format_counter(0, *style));
                    }
                    for (i, v) in values.iter().enumerate() {
                        if i > 0 {
                            out.push_str(separator);
                        }
                        out.push_str(&format_counter(*v, *style));
                    }
                }
                ContentItem::Attr(name) => {
                    if let Some(v) = attr(name) {
                        out.push_str(&v);
                    }
                }
                ContentItem::OpenQuote => {
                    out.push(if self.quote_depth % 2 == 0 {
                        '\u{201C}'
                    } else {
                        '\u{2018}'
                    });
                    self.quote_depth = self.quote_depth.saturating_add(1);
                }
                ContentItem::CloseQuote => {
                    self.quote_depth = self.quote_depth.saturating_sub(1);
                    out.push(if self.quote_depth % 2 == 0 {
                        '\u{201D}'
                    } else {
                        '\u{2019}'
                    });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_styles() {
        assert_eq!(format_counter(1, ListStyleType::DecimalLeadingZero), "01");
        assert_eq!(format_counter(12, ListStyleType::DecimalLeadingZero), "12");
        assert_eq!(format_counter(28, ListStyleType::LowerAlpha), "ab");
        assert_eq!(format_counter(1994, ListStyleType::UpperRoman), "MCMXCIV");
        assert_eq!(format_counter(0, ListStyleType::LowerRoman), "0");
    }

    #[test]
    fn scopes() {
        let mut c = Counters::default();
        let reset = CounterOps {
            reset: vec![(Arc::from("n"), 0)],
            ..CounterOps::default()
        };
        let inc = CounterOps {
            increment: vec![(Arc::from("n"), 1)],
            ..CounterOps::default()
        };
        let list = [ContentItem::Counter {
            name: Arc::from("n"),
            style: ListStyleType::Decimal,
        }];
        let no_attr = |_: &str| None;
        // <ol> at depth 1 resets; its <li> children at depth 2 increment.
        c.enter(1);
        c.apply(&reset, 1);
        c.enter(2);
        c.apply(&inc, 2);
        assert_eq!(c.resolve(&list, &no_attr), "1");
        c.enter(2);
        c.apply(&inc, 2);
        assert_eq!(c.resolve(&list, &no_attr), "2");
        // A sibling of the <ol> still sees the counter; its parent's sibling does not.
        c.enter(1);
        assert_eq!(c.resolve(&list, &no_attr), "2");
        c.enter(0);
        assert_eq!(c.resolve(&list, &no_attr), "0");
    }
}
