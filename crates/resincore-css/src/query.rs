//! Selectors outside style sheets: `querySelector`, `matches` and `closest` (Selectors 4
//! "parse a selector" + "match a selector against an element", used by the Web API).

use resincore_dom::{Document, NodeRef};

use crate::selector::{Matcher, SelectorParser};
use crate::sheet::{R32, SheetData};
use crate::syntax;

/// Longest selector text accepted (bytes).
pub const MAX_QUERY_BYTES: usize = 16 * 1024;
/// Most component values in one selector.
const MAX_QUERY_ITEMS: usize = 4096;
/// Deepest nesting of `:is()`/`:not()`/… in one selector.
const MAX_QUERY_NESTING: u32 = 32;

/// A parsed selector list.
#[derive(Debug)]
pub struct SelectorQuery {
    data: SheetData,
    list: R32,
}

impl SelectorQuery {
    /// Parse `text` as a selector list; `None` if it is invalid (a `SyntaxError` for the
    /// caller), empty or too large.
    pub fn parse(text: &str) -> Option<SelectorQuery> {
        if text.len() > MAX_QUERY_BYTES {
            return None;
        }
        let (items, truncated) = syntax::tokenize_items(text, MAX_QUERY_ITEMS, 0);
        if truncated {
            return None;
        }
        let mut data = SheetData::default();
        let mut sp = SelectorParser {
            data: &mut data,
            max_nesting: MAX_QUERY_NESTING,
        };
        let (list, _) = sp.parse_list(&items, 0, items.len(), 0, false)?;
        if list.len() == 0 {
            return None;
        }
        Some(SelectorQuery { data, list })
    }

    /// Whether any selector of the list matches element `el` of `doc`.
    pub fn matches(&self, doc: &Document, el: NodeRef<'_>) -> bool {
        if !el.is_element() {
            return false;
        }
        let view = self.data.view();
        let mut m = Matcher::with_state(doc, None);
        view.selectors(self.list)
            .iter()
            .any(|sel| m.matches(&view, sel, el))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        resincore_html::parse_str(
            "<div id=a class='x y'><p class=x>1</p><span><p id=b>2</p></span></div>",
            &resincore_html::ParseOptions::default(),
        )
        .document
    }

    fn ids(d: &Document, q: &SelectorQuery) -> Vec<String> {
        let root = d.get(d.root()).expect("root");
        root.descendants()
            .filter(|n| q.matches(d, *n))
            .map(|n| {
                format!(
                    "{}{}",
                    n.local_name(),
                    d.atoms()
                        .get("id")
                        .and_then(|a| n.attr(a))
                        .map(|i| format!("#{i}"))
                        .unwrap_or_default()
                )
            })
            .collect()
    }

    #[test]
    fn parse_and_match() {
        let d = doc();
        let q = SelectorQuery::parse("div.x > p, span p").expect("parse");
        assert_eq!(ids(&d, &q), ["p", "p#b"]);
        let q = SelectorQuery::parse("#a :is(p):not(.x)").expect("parse");
        assert_eq!(ids(&d, &q), ["p#b"]);
        for bad in [
            "",
            "  ",
            "p,",
            "p{}",
            "a[",
            "::",
            &"a".repeat(MAX_QUERY_BYTES + 1),
        ] {
            assert!(SelectorQuery::parse(bad).is_none(), "{bad:?}");
        }
        let deep = format!("{}p{}", ":is(".repeat(100), ")".repeat(100));
        // Past the nesting cap the forgiving `:is()` drops its argument: bounded, no match.
        if let Some(q) = SelectorQuery::parse(&deep) {
            assert!(ids(&d, &q).is_empty());
        }
    }
}
