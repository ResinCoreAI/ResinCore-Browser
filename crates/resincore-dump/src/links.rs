//! Link numbering and URL resolution (phase-1 design §9.2, row "Link").

use std::collections::HashMap;

use resincore_common::atoms;
use resincore_dom::{Document, NodeRef};
use resincore_url::Url;

use crate::roles::{eq_ignore_case, is_ascii_ws, is_control};

/// Most distinct numbered links; later new URLs get no number (and the output is marked
/// truncated).
pub(crate) const MAX_LINKS: u32 = 1 << 20;

/// Numbers in order of first use; a URL seen again keeps its number.
#[derive(Debug, Default)]
pub(crate) struct Links {
    numbers: HashMap<String, u32>,
    urls: Vec<String>,
    /// Set when [`MAX_LINKS`] refused a URL.
    pub(crate) full: bool,
}

impl Links {
    /// The number of `url`, assigning the next one on first use.
    pub(crate) fn number(&mut self, url: &str) -> Option<u32> {
        if let Some(&n) = self.numbers.get(url) {
            return Some(n);
        }
        if self.urls.len() >= MAX_LINKS as usize {
            self.full = true;
            return None;
        }
        self.urls.push(url.to_owned());
        let n = self.urls.len() as u32;
        self.numbers.insert(url.to_owned(), n);
        Some(n)
    }

    /// URLs in number order (number = index + 1).
    pub(crate) fn urls(&self) -> &[String] {
        &self.urls
    }
}

/// The base URL of `doc`: the first `<base href>` in tree order resolved against
/// `document_url`, or `document_url` when there is none or it does not parse.
pub(crate) fn base_url(doc: &Document, document_url: Option<&Url>) -> Option<Url> {
    let href = doc.get(doc.root()).and_then(|root| {
        root.descendants()
            .find(|n| n.is_html(atoms::BASE) && n.attr(atoms::HREF).is_some())
            .and_then(|n| n.attr(atoms::HREF))
    });
    match (href, document_url) {
        (Some(h), Some(u)) => u.join(h).ok().or_else(|| Some(u.clone())),
        (Some(h), None) => Url::parse(h).ok(),
        (None, u) => u.cloned(),
    }
}

/// The URL to list for the link `a`: absolute when it resolves, the `href` as written when it
/// does not. `None` for `javascript:` links (no number).
pub(crate) fn link_target(a: NodeRef<'_>, base: Option<&Url>) -> Option<String> {
    let href = a.attr(atoms::HREF)?;
    let trimmed = href.trim_matches(|c: char| is_ascii_ws(c) || is_control(c));
    if trimmed
        .get(..11)
        .is_some_and(|s| eq_ignore_case(s, "javascript:"))
    {
        return None;
    }
    let resolved = match base {
        Some(b) => b.join(href),
        None => Url::parse(href),
    };
    match resolved {
        Ok(u) if u.scheme() == "javascript" => None,
        Ok(u) => Some(u.as_str().to_owned()),
        Err(_) => Some(href.chars().filter(|&c| !is_control(c)).collect()),
    }
}
