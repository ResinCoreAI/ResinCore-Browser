//! A small, non-validating XML reader for SVG: elements, attributes, character data in the
//! few elements whose text matters (`<style>`, `<title>`), comments, CDATA, processing
//! instructions and a skipped `<!DOCTYPE>`.
//!
//! Not supported on purpose: DTD entity declarations (no entity expansion of any kind beyond
//! the five predefined entities and character references, so no "billion laughs"), external
//! entities, namespaces beyond dropping element prefixes. Malformed input is read leniently:
//! a mismatched end tag closes up to the nearest open element of that name, unclosed elements
//! close at the end. Every structure is bounded by [`Limits`].

use crate::{Limits, SvgError};

/// One element of the tree.
#[derive(Clone, Debug, Default)]
pub struct Element {
    /// Local name (any `prefix:` dropped), case kept (`linearGradient`).
    pub name: String,
    /// Attributes in source order: full name (`xlink:href` keeps its prefix) and decoded value.
    pub attrs: Vec<(String, String)>,
    /// Child elements (indices into [`Tree::elements`]).
    pub children: Vec<usize>,
    /// Character data, kept only for `<style>` and `<title>`.
    pub text: String,
}

impl Element {
    /// The value of attribute `name`.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// `href`, else `xlink:href`.
    pub fn href(&self) -> Option<&str> {
        self.attr("href").or_else(|| self.attr("xlink:href"))
    }
}

/// A parsed document: element 0 is the root element.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    /// Every element, parents before children.
    pub elements: Vec<Element>,
}

/// Elements whose character data is kept.
fn keeps_text(name: &str) -> bool {
    name == "style" || name == "title"
}

/// Most text kept per element.
const MAX_TEXT: usize = 256 << 10;

/// Parses `src` into a tree. Fails only when there is no root element or a limit is hit.
pub fn parse(src: &str, limits: &Limits) -> Result<Tree, SvgError> {
    let b = src.as_bytes();
    let mut tree = Tree::default();
    // Open elements: (index, name).
    let mut stack: Vec<usize> = Vec::new();
    let mut i = 0;
    let mut root_closed = false;
    while i < b.len() && !root_closed {
        if b[i] != b'<' {
            let end = memchr(b'<', b, i).unwrap_or(b.len());
            if let Some(&top) = stack.last() {
                push_text(&mut tree.elements[top], &decode(&src[i..end]));
            }
            i = end;
            continue;
        }
        let rest = &b[i..];
        if rest.starts_with(b"<!--") {
            i = find(b, i + 4, b"-->").map_or(b.len(), |e| e + 3);
        } else if rest.starts_with(b"<![CDATA[") {
            let end = find(b, i + 9, b"]]>").unwrap_or(b.len());
            if let Some(&top) = stack.last() {
                push_text(&mut tree.elements[top], &src[i + 9..end]);
            }
            i = (end + 3).min(b.len());
        } else if rest.starts_with(b"<?") {
            i = find(b, i + 2, b"?>").map_or(b.len(), |e| e + 2);
        } else if rest.starts_with(b"<!") {
            i = skip_declaration(b, i + 2);
        } else if rest.starts_with(b"</") {
            let (name, after) = read_name(src, i + 2);
            i = memchr(b'>', b, after).map_or(b.len(), |e| e + 1);
            let local = local_name(name);
            if let Some(pos) = stack.iter().rposition(|&e| tree.elements[e].name == local) {
                stack.truncate(pos);
                if stack.is_empty() {
                    root_closed = true;
                }
            }
        } else {
            let (name, after) = read_name(src, i + 1);
            if name.is_empty() {
                // A stray `<`: text.
                i += 1;
                continue;
            }
            let (attrs, self_closing, after) = read_attrs(src, after, limits)?;
            i = after;
            if tree.elements.len() >= limits.max_elements {
                return Err(SvgError::TooComplex);
            }
            if stack.len() >= limits.max_depth {
                return Err(SvgError::TooComplex);
            }
            let idx = tree.elements.len();
            tree.elements.push(Element {
                name: local_name(name).to_owned(),
                attrs,
                children: Vec::new(),
                text: String::new(),
            });
            match stack.last() {
                Some(&parent) => tree.elements[parent].children.push(idx),
                None if idx != 0 => {
                    // A second root element: ignore it and everything after.
                    tree.elements.pop();
                    break;
                }
                None => {}
            }
            if self_closing {
                if idx == 0 {
                    root_closed = true;
                }
            } else {
                stack.push(idx);
            }
        }
    }
    if tree.elements.is_empty() {
        return Err(SvgError::Malformed);
    }
    Ok(tree)
}

fn push_text(e: &mut Element, s: &str) {
    if keeps_text(&e.name) && e.text.len() + s.len() <= MAX_TEXT {
        e.text.push_str(s);
    }
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn memchr(c: u8, b: &[u8], from: usize) -> Option<usize> {
    b.get(from..)?
        .iter()
        .position(|&x| x == c)
        .map(|p| p + from)
}

fn find(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    b.get(from..)?
        .windows(pat.len())
        .position(|w| w == pat)
        .map(|p| p + from)
}

/// Skips `<!...>` (a DOCTYPE with an internal subset in brackets, or anything else), from just
/// after `<!`.
fn skip_declaration(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    let mut quote = 0u8;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b'[' => depth += 1,
                b']' => depth = depth.saturating_sub(1),
                b'>' if depth == 0 => return i + 1,
                _ => {}
            }
        }
        i += 1;
    }
    b.len()
}

fn is_name_byte(c: u8) -> bool {
    !matches!(
        c,
        b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/' | b'=' | b'<' | b'"' | b'\''
    )
}

fn read_name(src: &str, from: usize) -> (&str, usize) {
    let b = src.as_bytes();
    let mut end = from;
    while end < b.len() && is_name_byte(b[end]) {
        end += 1;
    }
    // `from..end` only contains whole UTF-8 sequences: the stop bytes are ASCII.
    (src.get(from..end).unwrap_or(""), end)
}

type Attrs = Vec<(String, String)>;

/// Reads attributes up to and including `>`; returns them, whether the tag ended with `/>`,
/// and the position after it.
fn read_attrs(src: &str, mut i: usize, limits: &Limits) -> Result<(Attrs, bool, usize), SvgError> {
    let b = src.as_bytes();
    let mut attrs = Vec::new();
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            return Ok((attrs, false, i));
        }
        match b[i] {
            b'>' => return Ok((attrs, false, i + 1)),
            b'/' => {
                if b.get(i + 1) == Some(&b'>') {
                    return Ok((attrs, true, i + 2));
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        let (name, after) = read_name(src, i);
        if name.is_empty() {
            i += 1;
            continue;
        }
        i = after;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if b.get(i) == Some(&b'=') {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            match b.get(i) {
                Some(&q @ (b'"' | b'\'')) => {
                    let end = memchr(q, b, i + 1).unwrap_or(b.len());
                    value = decode(&src[i + 1..end]);
                    i = (end + 1).min(b.len());
                }
                _ => {
                    let start = i;
                    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                        i += 1;
                    }
                    value = decode(&src[start..i]);
                }
            }
        }
        if value.len() > limits.max_attr_bytes {
            return Err(SvgError::TooComplex);
        }
        if attrs.len() < MAX_ATTRS && !attrs.iter().any(|(n, _)| n == name) {
            attrs.push((name.to_owned(), value));
        }
    }
}

/// Attributes kept per element (more are ignored).
const MAX_ATTRS: usize = 64;

/// Decodes the predefined entities and character references; anything else stays as written.
fn decode(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let end = rest.find(';').filter(|&e| e <= 12);
        let rep = end.and_then(|e| {
            let ent = &rest[1..e];
            let c = match ent {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let n = if let Some(h) = ent.strip_prefix("#x").or(ent.strip_prefix("#X")) {
                        u32::from_str_radix(h, 16).ok()?
                    } else {
                        ent.strip_prefix('#')?.parse().ok()?
                    };
                    char::from_u32(n).filter(|&c| c != '\0')?
                }
            };
            Some((c, e + 1))
        });
        match rep {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Tree {
        parse(s, &Limits::default()).expect("parse")
    }

    #[test]
    fn elements_attributes_and_entities() {
        let t = p(r#"<?xml version="1.0"?>
            <!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "x" [ <!ENTITY a "b"> ]>
            <!-- c --><svg:svg xmlns:svg='http://www.w3.org/2000/svg' width="10">
              <g id=a><path d="M0 0&#x4c;1 1&amp;" /></g><style><![CDATA[.a{fill:red}]]></style>
              <title>T &lt;1&gt;</title>
            </svg:svg><svg/>"#);
        assert_eq!(t.elements.len(), 5);
        assert_eq!(t.elements[0].name, "svg");
        assert_eq!(t.elements[0].attr("width"), Some("10"));
        assert_eq!(t.elements[1].attr("id"), Some("a"));
        assert_eq!(t.elements[2].attr("d"), Some("M0 0L1 1&"));
        assert_eq!(t.elements[3].text, ".a{fill:red}");
        assert_eq!(t.elements[4].text, "T <1>");
        assert_eq!(t.elements[0].children, vec![1, 3, 4]);
    }

    #[test]
    fn lenient_on_bad_input() {
        let t = p("<svg><g><rect></g><circle/>&bogus; &#0; < x</svg>");
        assert_eq!(t.elements.len(), 4);
        assert_eq!(t.elements[0].children, vec![1, 3]);
        assert!(parse("just text", &Limits::default()).is_err());
        assert!(parse("", &Limits::default()).is_err());
        let t = p("<svg");
        assert_eq!(t.elements[0].name, "svg");
    }

    #[test]
    fn limits_hold() {
        let l = Limits {
            max_elements: 3,
            max_depth: 2,
            ..Limits::default()
        };
        assert!(parse("<svg><g/><g/></svg>", &l).is_ok());
        assert!(parse("<svg><g/><g/><g/></svg>", &l).is_err());
        assert!(parse("<svg><g><g/></g></svg>", &l).is_err());
        let deep = "<g>".repeat(100_000);
        assert!(parse(&deep, &Limits::default()).is_err());
    }

    #[test]
    fn decode_leaves_unknown_references() {
        assert_eq!(
            decode("a&b;&#65;&#x1F600;&#xD800;&"),
            "a&b;A\u{1F600}&#xD800;&"
        );
    }
}
