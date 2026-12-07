//! Encoding declared by a `<meta>` start tag seen by the tree builder (HTML Standard
//! §13.2.6.4.4 "in head", `meta`; §2.6 "extracting a character encoding from a meta element").

use resincore_encoding::Encoding;

use crate::tokenizer::Tag;

use super::tags::is_ws;

/// The encoding a `<meta>` tag declares: its `charset` attribute, or else an
/// `http-equiv="Content-Type"` with a `content` attribute that names a charset.
pub(crate) fn declared_encoding(tag: &Tag<'_>) -> Option<&'static Encoding> {
    if let Some(cs) = tag.attr("charset") {
        if let Some(e) = Encoding::for_label(cs.as_bytes()) {
            return Some(e);
        }
    }
    let equiv = tag.attr("http-equiv")?;
    if !equiv.eq_ignore_ascii_case("content-type") {
        return None;
    }
    extract_from_content(tag.attr("content")?.as_bytes())
}

/// "Extracting a character encoding from a meta element" applied to a `content` value.
/// Every iteration of the loop moves `pos` forward, so it ends after at most `s.len()` steps.
pub(crate) fn extract_from_content(s: &[u8]) -> Option<&'static Encoding> {
    let mut pos = 0usize;
    loop {
        // Find "charset" (ASCII case-insensitive) at or after `pos`.
        let rest = s.get(pos..)?;
        let found = rest
            .windows(7)
            .position(|w| w.eq_ignore_ascii_case(b"charset"))?;
        let mut i = pos + found + 7;
        while s.get(i).is_some_and(|&b| is_ws(b)) {
            i += 1;
        }
        if s.get(i) != Some(&b'=') {
            pos = pos + found + 7;
            continue;
        }
        i += 1;
        while s.get(i).is_some_and(|&b| is_ws(b)) {
            i += 1;
        }
        let first = *s.get(i)?;
        if first == b'"' || first == b'\'' {
            let body = s.get(i + 1..)?;
            let end = body.iter().position(|&b| b == first)?;
            return Encoding::for_label(body.get(..end)?);
        }
        let body = s.get(i..)?;
        let end = body
            .iter()
            .position(|&b| is_ws(b) || b == b';')
            .unwrap_or(body.len());
        return Encoding::for_label(body.get(..end)?);
    }
}

#[cfg(test)]
mod tests {
    use super::extract_from_content;

    #[test]
    fn content_values() {
        let name = |s: &str| extract_from_content(s.as_bytes()).map(|e| e.name());
        assert_eq!(name("text/html; charset=tis-620"), Some("windows-874"));
        assert_eq!(name("text/html; CHARSET = \"koi8-r\""), Some("KOI8-R"));
        assert_eq!(name("charset='utf-8"), None);
        assert_eq!(name("charsetcharset=utf-8"), Some("UTF-8"));
        assert_eq!(name("text/html"), None);
        assert_eq!(name("charset"), None);
    }
}
