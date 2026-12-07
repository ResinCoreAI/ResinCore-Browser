//! Fixed tag → role table (phase-1 design §9.2). There is no CSS: an element's role depends
//! only on its namespace, name and a few attributes.
//!
//! | Role | Elements (HTML namespace unless noted) |
//! |---|---|
//! | hidden | `head` (its `title` is printed separately), `script`, `style`, `template`, `noscript` when scripting is on, any element with `hidden`, `input type=hidden`, `datalist`, `dialog` without `open`; also `noembed` and `noframes` (raw text the parser never turns into elements), `colgroup`, `col` |
//! | title | `title` (the first one is printed at the top; every one is skipped in the flow) |
//! | block | `p`, `div`, `section`, `article`, `main`, `header`, `footer`, `nav`, `aside`, `address`, `figure`, `figcaption`, `form`, `fieldset`, `details`, `summary`, `center`, `html`, `body`; any other element (HTML or not) with no role of its own that has a block child |
//! | heading | `h1`–`h6` |
//! | list | `ul`, `menu` (bullets), `ol` (numbers); `li`; `dl`, `dt`, `dd` |
//! | quote / pre | `blockquote`; `pre`, `listing`, `xmp`, `plaintext`, `textarea` |
//! | rule / breaks | `hr`, `br`, `wbr` |
//! | link | `a` with `href` |
//! | image / media | `img`; `svg` (SVG namespace), `audio`, `iframe` (placeholder only); `object`, `canvas`, `video` (fallback content, or a placeholder when there is none) |
//! | form control | `input`, `button`, `select` |
//! | table | `table`, `caption`, `thead`, `tbody`, `tfoot`, `tr`, `td`, `th` |
//! | inline | everything else; `q`, `sup`, `sub` add marks |

use resincore_common::atoms;
use resincore_dom::{Namespace, NodeKind, NodeRef};

/// Kind of list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListKind {
    /// `ul`, `menu`: `* `.
    Bullet,
    /// `ol`: `1. `.
    Ordered,
}

/// What an element does in the text output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Not printed, children included.
    Hidden,
    /// `title`: printed once at the top, skipped in the flow.
    Title,
    /// Line breaks before and after, separated from other blocks by one blank line.
    Block,
    /// `h1`–`h6` (level 1–6).
    Heading(u8),
    /// `ul`/`menu`/`ol`.
    List(ListKind),
    /// `li`.
    ListItem,
    /// `dl`.
    DescList,
    /// `dt`.
    DescTerm,
    /// `dd`.
    DescDetails,
    /// `blockquote`.
    Quote,
    /// `pre`, `listing`, `xmp`, `plaintext`: whitespace kept, no wrapping.
    Pre,
    /// `textarea`: like [`Role::Pre`]; `[_____]` when empty.
    Textarea,
    /// `hr`.
    Rule,
    /// `br`.
    LineBreak,
    /// `wbr`.
    BreakOpportunity,
    /// `a[href]`.
    Link,
    /// `img`.
    Image,
    /// `[name]`, children not printed.
    Placeholder(&'static str),
    /// Fallback content when there is some, otherwise `[name]`.
    Fallback(&'static str),
    /// `input`.
    Input,
    /// `button`.
    Button,
    /// `select`.
    Select,
    /// `table`.
    Table,
    /// `caption`.
    Caption,
    /// `thead` (`true`), `tbody`, `tfoot`.
    RowGroup(bool),
    /// `tr`.
    Row,
    /// `td`, `th`.
    Cell,
    /// `q`.
    Quotation,
    /// `sup`.
    Sup,
    /// `sub`.
    Sub,
    /// Plain inline content.
    Inline,
}

impl Role {
    /// Roles that start a new line (what makes a table cell "contain a block" and an unknown
    /// element a block).
    pub(crate) fn is_block(self) -> bool {
        matches!(
            self,
            Role::Block
                | Role::Heading(_)
                | Role::List(_)
                | Role::ListItem
                | Role::DescList
                | Role::DescTerm
                | Role::DescDetails
                | Role::Quote
                | Role::Pre
                | Role::Textarea
                | Role::Rule
                | Role::Table
                | Role::Caption
                | Role::RowGroup(_)
                | Role::Row
                | Role::Cell
        )
    }
}

/// ASCII case-insensitive equality.
pub(crate) fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The role from the table alone (no look at children).
pub(crate) fn static_role(node: NodeRef<'_>, scripting: bool) -> Role {
    if node.kind() != NodeKind::Element {
        return Role::Inline;
    }
    match node.namespace() {
        Namespace::Html => {}
        Namespace::Svg if node.name() == atoms::SVG => return Role::Placeholder("svg"),
        _ => return Role::Inline,
    }
    if node.attr(atoms::HIDDEN).is_some() {
        return Role::Hidden;
    }
    let name = node.name();
    match name {
        atoms::HEAD
        | atoms::SCRIPT
        | atoms::STYLE
        | atoms::TEMPLATE
        | atoms::DATALIST
        | atoms::NOEMBED
        | atoms::NOFRAMES
        | atoms::COLGROUP
        | atoms::COL => Role::Hidden,
        atoms::NOSCRIPT if scripting => Role::Hidden,
        atoms::DIALOG if node.attr(atoms::OPEN).is_none() => Role::Hidden,
        atoms::INPUT
            if node
                .attr(atoms::TYPE)
                .is_some_and(|t| eq_ignore_case(t.trim_matches(is_ascii_ws), "hidden")) =>
        {
            Role::Hidden
        }
        atoms::INPUT => Role::Input,
        atoms::TITLE => Role::Title,
        atoms::P
        | atoms::DIV
        | atoms::SECTION
        | atoms::ARTICLE
        | atoms::MAIN
        | atoms::HEADER
        | atoms::FOOTER
        | atoms::NAV
        | atoms::ASIDE
        | atoms::ADDRESS
        | atoms::FIGURE
        | atoms::FIGCAPTION
        | atoms::FORM
        | atoms::FIELDSET
        | atoms::DETAILS
        | atoms::SUMMARY
        | atoms::CENTER
        | atoms::HTML
        | atoms::BODY => Role::Block,
        atoms::H1 => Role::Heading(1),
        atoms::H2 => Role::Heading(2),
        atoms::H3 => Role::Heading(3),
        atoms::H4 => Role::Heading(4),
        atoms::H5 => Role::Heading(5),
        atoms::H6 => Role::Heading(6),
        atoms::UL | atoms::MENU => Role::List(ListKind::Bullet),
        atoms::OL => Role::List(ListKind::Ordered),
        atoms::LI => Role::ListItem,
        atoms::DL => Role::DescList,
        atoms::DT => Role::DescTerm,
        atoms::DD => Role::DescDetails,
        atoms::BLOCKQUOTE => Role::Quote,
        atoms::PRE | atoms::LISTING | atoms::XMP | atoms::PLAINTEXT => Role::Pre,
        atoms::TEXTAREA => Role::Textarea,
        atoms::HR => Role::Rule,
        atoms::BR => Role::LineBreak,
        atoms::WBR => Role::BreakOpportunity,
        atoms::A if node.attr(atoms::HREF).is_some() => Role::Link,
        atoms::IMG => Role::Image,
        atoms::AUDIO => Role::Placeholder("audio"),
        atoms::IFRAME => Role::Placeholder("iframe"),
        atoms::OBJECT => Role::Fallback("object"),
        atoms::CANVAS => Role::Fallback("canvas"),
        atoms::VIDEO => Role::Fallback("video"),
        atoms::BUTTON => Role::Button,
        atoms::SELECT => Role::Select,
        atoms::TABLE => Role::Table,
        atoms::CAPTION => Role::Caption,
        atoms::THEAD => Role::RowGroup(true),
        atoms::TBODY | atoms::TFOOT => Role::RowGroup(false),
        atoms::TR => Role::Row,
        atoms::TD | atoms::TH => Role::Cell,
        atoms::Q => Role::Quotation,
        atoms::SUP => Role::Sup,
        atoms::SUB => Role::Sub,
        _ => Role::Inline,
    }
}

/// The role used for rendering: [`static_role`], except that a plain inline element with a
/// block child is a block. Looks at direct children only (no recursion).
pub(crate) fn role(node: NodeRef<'_>, scripting: bool) -> Role {
    let r = static_role(node, scripting);
    if r == Role::Inline
        && node.kind() == NodeKind::Element
        && node
            .children()
            .any(|c| static_role(c, scripting).is_block())
    {
        Role::Block
    } else {
        r
    }
}

/// HTML "ASCII whitespace": tab, LF, FF, CR, space.
pub(crate) fn is_ascii_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

/// `s` with runs of ASCII whitespace collapsed to one space, trimmed, control characters
/// removed.
pub(crate) fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if is_ascii_ws(c) {
            space = !out.is_empty();
        } else if !is_control(c) {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    out
}

/// C0 and C1 control characters and DEL (never written to the output: they could drive the
/// terminal).
pub(crate) fn is_control(c: char) -> bool {
    matches!(c, '\0'..='\x1F' | '\x7F'..='\u{9F}')
}

/// HTML "rules for parsing integers": optional whitespace, sign and digits. Values outside
/// ±2^31 are rejected.
pub(crate) fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim_start_matches(is_ascii_ws);
    let (neg, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let mut v: i64 = 0;
    for b in rest.bytes().take(digits) {
        v = v.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
        if v > 1 << 31 {
            return None;
        }
    }
    Some(if neg { -v } else { v })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers() {
        assert_eq!(parse_int("3"), Some(3));
        assert_eq!(parse_int("  -7x"), Some(-7));
        assert_eq!(parse_int("+12"), Some(12));
        assert_eq!(parse_int("x"), None);
        assert_eq!(parse_int(""), None);
        assert_eq!(parse_int("-"), None);
        assert_eq!(parse_int("99999999999999999999999"), None);
    }

    #[test]
    fn collapsing() {
        assert_eq!(collapse("  a \n\t b  "), "a b");
        assert_eq!(collapse("a\u{A0} b"), "a\u{A0} b");
        assert_eq!(collapse("a\x1B[31mb"), "a[31mb");
        assert_eq!(collapse(" \n "), "");
    }
}
