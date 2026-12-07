//! Deterministic benchmark corpus (phase-1 design §11.5).
//!
//! [`bench_1m`] concatenates the `<body>` contents of the UTF-8 static-10 pages inside one
//! `<html>` document until it reaches 1,048,576 bytes, cutting at an element boundary.

use std::path::Path;

/// Target corpus size in bytes.
pub const CORPUS_BYTES: usize = 1_048_576;

/// SHA-256 of [`bench_1m`] (checked by a unit test and recorded with every benchmark run).
pub const CORPUS_SHA256: &str = "d80cbff62ab2448f56918e87f7fb038539efafb00e25fa4f3103e1ee65844850";

/// UTF-8 pages of static-10 used for the corpus, in a fixed order.
pub const UTF8_PAGES: &[&str] = &[
    "th-news.html",
    "th-wiki.html",
    "th-literature.html",
    "th-docs.html",
    "en-article.html",
    "en-reference.html",
    "en-forms-misc.html",
];

/// Build the 1 MiB corpus from `tests/data/static-10/`. Panics if the pages are missing.
pub fn bench_1m() -> Vec<u8> {
    try_bench_1m().unwrap_or_else(|e| panic!("{e}"))
}

/// [`bench_1m`] that reports a missing or unreadable page as an error instead of panicking.
pub fn try_bench_1m() -> Result<Vec<u8>, String> {
    try_build(&crate::data_path("tests/data/static-10"), CORPUS_BYTES)
}

/// Build a corpus of at most `limit` bytes from the pages in `dir`. Panics if a page is
/// missing.
pub fn build(dir: &Path, limit: usize) -> Vec<u8> {
    try_build(dir, limit).unwrap_or_else(|e| panic!("{e}"))
}

/// [`build`] that returns an error for a missing or unreadable page.
pub fn try_build(dir: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let mut bodies: Vec<String> = Vec::with_capacity(UTF8_PAGES.len());
    for name in UTF8_PAGES {
        let path = dir.join(name);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        bodies.push(body_of(&text).to_string());
    }
    let head = "<!DOCTYPE html><html lang=\"th\"><head><meta charset=\"utf-8\"><title>corpus</title></head><body>\n";
    let tail = "</body></html>\n";
    let mut out = String::from(head);
    let budget = limit.saturating_sub(tail.len());
    'outer: loop {
        let before = out.len();
        for body in &bodies {
            for piece in split_at_tags(body) {
                if out.len() + piece.len() > budget {
                    break 'outer;
                }
                out.push_str(piece);
            }
        }
        if out.len() == before {
            break;
        }
    }
    out.push_str(tail);
    Ok(out.into_bytes())
}

/// Inner HTML of `<body …>` … `</body>` (ASCII case-insensitive search); whole text if absent.
fn body_of(html: &str) -> &str {
    let lower = html.to_ascii_lowercase();
    let start = lower
        .find("<body")
        .and_then(|i| lower[i..].find('>').map(|j| i + j + 1))
        .unwrap_or(0);
    let end = lower
        .rfind("</body>")
        .filter(|&e| e >= start)
        .unwrap_or(html.len());
    &html[start..end]
}

/// Split before every `<` so that pieces end at element boundaries.
fn split_at_tags(s: &str) -> impl Iterator<Item = &str> {
    let mut rest = s;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        // Search bytes (not `&rest[1..]`): the first piece may start with a multi-byte
        // character, and a `<` byte is always a character boundary.
        let cut = rest
            .bytes()
            .skip(1)
            .position(|b| b == b'<')
            .map(|i| i + 1)
            .unwrap_or(rest.len());
        let (piece, tail) = rest.split_at(cut);
        rest = tail;
        Some(piece)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_extraction() {
        assert_eq!(
            body_of("<HTML><BODY class=x>hi<p>yo</p></BODY></HTML>"),
            "hi<p>yo</p>"
        );
        assert_eq!(
            split_at_tags("a<b>c</b>").collect::<Vec<_>>(),
            vec!["a", "<b>c", "</b>"]
        );
        assert_eq!(
            split_at_tags("ไทย<b>").collect::<Vec<_>>(),
            vec!["ไทย", "<b>"]
        );
    }

    /// The corpus is pinned: benchmark baselines (`benches/baselines/phase-1.json`) are only
    /// comparable while these bytes stay the same. If a static-10 page or the builder changes
    /// on purpose, update `CORPUS_SHA256` and the baselines in the same PR.
    #[test]
    fn bench_1m_is_stable() {
        let a = bench_1m();
        assert!(a.len() <= CORPUS_BYTES, "{} bytes", a.len());
        assert!(a.len() > CORPUS_BYTES - 4096, "{} bytes", a.len());
        assert!(std::str::from_utf8(&a).is_ok());
        assert_eq!(crate::sha256::sha256_hex(&a), CORPUS_SHA256);
        assert_eq!(bench_1m(), a);
    }
}
