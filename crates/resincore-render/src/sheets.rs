//! Author style sheets of a document: `<style>` elements and `<link rel=stylesheet>`, in tree
//! order (phase-2 design §1).

use resincore_common::atoms;
use resincore_dom::{Document, NodeKind};

/// Fetches linked resources for a page. The pipeline itself never touches the network or the
/// file system; the shell resolves `href` against the page's address and loads it.
pub trait ResourceLoader {
    /// The text of the style sheet at `href` (as written in the document), or `None`.
    fn stylesheet(&self, href: &str) -> Option<String>;
}

/// A loader that loads nothing (`<link rel=stylesheet>` is ignored).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoResources;

impl ResourceLoader for NoResources {
    fn stylesheet(&self, _href: &str) -> Option<String> {
        None
    }
}

/// Most style sheets taken from one document.
pub const MAX_SHEETS: usize = 256;
/// Most bytes of style sheet text taken from one document (the `CssLimits` stylesheet size).
pub const MAX_SHEET_BYTES: usize = 16 << 20;

/// `true` if a `media` attribute value can apply to a screen (`print`-only sheets are skipped;
/// queries are otherwise left to the cascade's `@media` support).
fn media_applies(media: Option<&str>) -> bool {
    let Some(m) = media else {
        return true;
    };
    let m = m.trim().to_ascii_lowercase();
    m.is_empty() || m.contains("screen") || m.contains("all") || !m.contains("print")
}

/// `true` if the whitespace-separated `rel` value has `stylesheet` and not `alternate`.
fn is_stylesheet_rel(rel: &str) -> bool {
    let mut sheet = false;
    for t in rel.split_ascii_whitespace() {
        if t.eq_ignore_ascii_case("stylesheet") {
            sheet = true;
        } else if t.eq_ignore_ascii_case("alternate") {
            return false;
        }
    }
    sheet
}

/// The author style sheets of `doc` in tree order, within [`MAX_SHEETS`] and
/// [`MAX_SHEET_BYTES`].
pub fn collect(doc: &Document, loader: &dyn ResourceLoader) -> Vec<String> {
    collect_sheets(doc, loader)
        .into_iter()
        .map(|s| s.css)
        .collect()
}

/// One author style sheet of [`collect_sheets`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectedSheet {
    /// `href` of a `<link>` sheet as written (URLs inside it resolve against it); `None` for
    /// `<style>`.
    pub href: Option<String>,
    /// The style sheet text.
    pub css: String,
}

/// Like [`collect`], keeping where each sheet came from.
pub fn collect_sheets(doc: &Document, loader: &dyn ResourceLoader) -> Vec<CollectedSheet> {
    let mut out = Vec::new();
    let mut bytes = 0usize;
    let Some(root) = doc.get(doc.root()) else {
        return out;
    };
    for node in root.descendants() {
        if out.len() >= MAX_SHEETS || bytes >= MAX_SHEET_BYTES {
            break;
        }
        let mut sheet_href = None;
        let css = if node.is_html(atoms::STYLE) {
            if !media_applies(node.attr(atoms::MEDIA)) {
                continue;
            }
            if node
                .attr(atoms::TYPE)
                .is_some_and(|t| !t.trim().is_empty() && !t.trim().eq_ignore_ascii_case("text/css"))
            {
                continue;
            }
            let mut text = String::new();
            for c in node.children() {
                if c.kind() == NodeKind::Text {
                    text.push_str(c.text().unwrap_or(""));
                }
            }
            text
        } else if node.is_html(atoms::LINK) {
            if !node.attr(atoms::REL).is_some_and(is_stylesheet_rel)
                || !media_applies(node.attr(atoms::MEDIA))
            {
                continue;
            }
            let Some(href) = node
                .attr(atoms::HREF)
                .map(str::trim)
                .filter(|h| !h.is_empty())
            else {
                continue;
            };
            sheet_href = Some(href.to_owned());
            match loader.stylesheet(href) {
                Some(t) => t,
                None => continue,
            }
        } else {
            continue;
        };
        let room = MAX_SHEET_BYTES - bytes;
        let css = if css.len() > room {
            let mut end = room;
            while end > 0 && !css.is_char_boundary(end) {
                end -= 1;
            }
            css[..end].to_owned()
        } else {
            css
        };
        bytes += css.len();
        out.push(CollectedSheet {
            href: sheet_href,
            css,
        });
    }
    out
}

/// `css` with every `url()` resolved against `base` (the style sheet's own URL), so the
/// values mean the same once the sheet's rules are applied to a document at another URL.
/// Comments and strings are skipped; `url(#fragment)` and unresolvable URLs stay as written.
/// Returns `css` unchanged if the result would be much larger.
pub fn absolutize_urls(css: &str, base: &resincore_url::Url) -> String {
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len() + css.len() / 8);
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = css[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
            }
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q && b[i] != b'\n' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'u' | b'U'
                if b.len() >= i + 4
                    && b[i..i + 4].eq_ignore_ascii_case(b"url(")
                    && (i == 0 || !is_ident_byte(b[i - 1])) =>
            {
                let start = i;
                let mut j = i + 4;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let (value, end) = match b.get(j) {
                    Some(&q @ (b'"' | b'\'')) => {
                        let Some(close) = css[j + 1..].find(q as char).map(|e| j + 1 + e) else {
                            break;
                        };
                        let mut k = close + 1;
                        while k < b.len() && b[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if b.get(k) != Some(&b')') {
                            i = j;
                            continue;
                        }
                        (&css[j + 1..close], k + 1)
                    }
                    _ => {
                        let Some(close) = css[j..].find(')').map(|e| j + e) else {
                            break;
                        };
                        (css[j..close].trim_end(), close + 1)
                    }
                };
                i = end;
                if value.starts_with('#') || value.contains('\\') || value.is_empty() {
                    continue;
                }
                let Ok(abs) = base.join(value) else {
                    continue;
                };
                out.push_str(&css[copied..start]);
                out.push_str("url(\"");
                for c in abs.as_str().chars() {
                    if matches!(c, '"' | '\\' | '\n' | '\r') {
                        out.push_str(&format!("\\{:x} ", c as u32));
                    } else {
                        out.push(c);
                    }
                }
                out.push_str("\")");
                copied = end;
                if out.len() > css.len().saturating_mul(2) + (64 << 10) {
                    return css.to_owned();
                }
            }
            _ => i += 1,
        }
    }
    out.push_str(&css[copied.min(css.len())..]);
    out
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_and_media() {
        assert!(is_stylesheet_rel("stylesheet"));
        assert!(is_stylesheet_rel(" StyleSheet  preload"));
        assert!(!is_stylesheet_rel("alternate stylesheet"));
        assert!(!is_stylesheet_rel("canonical"));
        assert!(media_applies(None));
        assert!(media_applies(Some("screen and (min-width: 600px)")));
        assert!(media_applies(Some("all")));
        assert!(!media_applies(Some("print")));
    }

    struct One;
    impl ResourceLoader for One {
        fn stylesheet(&self, href: &str) -> Option<String> {
            (href == "a.css").then(|| "p{color:red}".to_owned())
        }
    }

    #[test]
    fn tree_order() {
        let doc = resincore_html::parse_str(
            "<link rel=stylesheet href=a.css><style>b{}</style><link rel=stylesheet href=missing.css>\
             <style media=print>i{}</style><body><style type=text/foo>x</style>",
            &resincore_html::ParseOptions::default(),
        )
        .document;
        assert_eq!(collect(&doc, &One), ["p{color:red}", "b{}"]);
        assert_eq!(collect(&doc, &NoResources), ["b{}"]);
    }

    #[test]
    fn urls_resolve_against_the_sheet() {
        let base = resincore_url::Url::parse("https://a.test/css/site.css").unwrap();
        let css = "a{background:URL( ../img/x.svg )} /* url(c.png) */ b{content:'url(d.png)'}\
                   c{background-image:url(\"e f.png\"), url(#g), url(data:image/png;base64,AA)}\
                   @import url('/print.css');";
        let out = absolutize_urls(css, &base);
        assert!(out.contains("url(\"https://a.test/img/x.svg\")"), "{out}");
        assert!(out.contains("/* url(c.png) */"));
        assert!(out.contains("'url(d.png)'"));
        assert!(
            out.contains("url(\"https://a.test/css/e%20f.png\")"),
            "{out}"
        );
        assert!(out.contains("url(#g)"));
        assert!(out.contains("url(\"data:image/png;base64,AA\")"));
        assert!(out.contains("url(\"https://a.test/print.css\")"));
        assert_eq!(absolutize_urls("a{b:url(x", &base), "a{b:url(x");
        assert_eq!(absolutize_urls("x{y:nourl(a)}", &base), "x{y:nourl(a)}");
    }
}
