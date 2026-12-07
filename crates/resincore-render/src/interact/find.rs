//! Find in page (design §8): every match in the text model (matches never cross a block),
//! case-insensitive with simple case folding unless `match_case`, Thai compared code point by
//! code point, and a match must start and end on a cluster boundary. All matches are
//! highlighted and the current one differently; the page is scrolled to reveal it.

use resincore_ipc::renderer::FindOptions;

use super::hit::cluster_bounds;
use super::selection::Pos;
use super::text::ModelPos;
use crate::output::PageOutput;
use crate::page::{Page, PxRect};

/// Most matches kept; the count saturates here.
pub(crate) const MAX_MATCHES: usize = 100_000;

/// Matches of the current search.
#[derive(Debug, Default)]
pub(crate) struct FindState {
    pub query: String,
    pub match_case: bool,
    /// Document version and style epoch of the matches.
    pub key: Option<(u64, u64)>,
    pub matches: Vec<(Pos, Pos)>,
    pub current: Option<usize>,
}

/// Simple case folding: the lowercase mapping when it is a single character.
fn fold(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// `s` folded, with the byte offset in `s` of every byte boundary of the result.
fn fold_map(s: &str, match_case: bool) -> (String, Vec<u32>) {
    let mut out = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len() + 1);
    for (i, c) in s.char_indices() {
        let f = if match_case { c } else { fold(c) };
        for _ in 0..f.len_utf8() {
            map.push(i as u32);
        }
        out.push(f);
    }
    map.push(s.len() as u32);
    (out, map)
}

impl Page {
    /// Find `text` (empty clears). Searching the same text again moves to the next match
    /// (the previous one with `options.backwards`).
    pub fn find(&mut self, text: &str, options: FindOptions) -> Vec<PageOutput> {
        self.refresh_indexes();
        let redraw =
            PageOutput::Redraw(PxRect::new(0, 0, self.viewport.width, self.viewport.height));
        if text.is_empty() {
            self.interact.find = super::find::FindState::default();
            return vec![
                PageOutput::FindResult {
                    matches: 0,
                    current: 0,
                },
                redraw,
            ];
        }
        let key = Some((self.doc.version(), self.interact.epoch));
        let same = {
            let f = &self.interact.find;
            f.query == text && f.match_case == options.match_case && f.key == key
        };
        if same && !self.interact.find.matches.is_empty() {
            let n = self.interact.find.matches.len();
            let cur = self.interact.find.current.unwrap_or(0);
            self.interact.find.current = Some(if options.backwards {
                (cur + n - 1) % n
            } else {
                (cur + 1) % n
            });
        } else {
            let matches = self.find_all(text, options.match_case);
            let top = (self.interact.scroll_y.max(0) as i64) * 64;
            let current = if matches.is_empty() {
                None
            } else {
                // The first match at or below the top of the viewport.
                let first = matches
                    .iter()
                    .position(|m| self.pos_y(m.0).is_some_and(|y| i64::from(y) >= top));
                Some(first.unwrap_or(0))
            };
            self.interact.find = FindState {
                query: text.to_owned(),
                match_case: options.match_case,
                key,
                matches,
                current,
            };
        }
        let f = &self.interact.find;
        let mut out = vec![PageOutput::FindResult {
            matches: f.matches.len().min(u32::MAX as usize) as u32,
            current: f.current.map_or(0, |c| c as u32 + 1),
        }];
        if let Some(m) = f.current.and_then(|c| f.matches.get(c)).copied() {
            if let Some(y) = self.pos_y(m.0) {
                let y_px = y / 64;
                let vh = self.viewport.height as i32;
                let s = self.interact.scroll_y;
                if y_px < s || y_px >= s.saturating_add(vh) {
                    let to = y_px.saturating_sub(vh / 3).max(0);
                    self.interact.scroll_y = to;
                    out.push(PageOutput::ScrollTo(to));
                }
            }
        }
        out.push(redraw);
        out
    }

    /// Every match of `query` in document order.
    fn find_all(&self, query: &str, match_case: bool) -> Vec<(Pos, Pos)> {
        let model = self.text_model();
        let (q, _) = fold_map(query, match_case);
        let mut out = Vec::new();
        if q.is_empty() {
            return out;
        }
        for (bi, blk) in model.blocks.iter().enumerate() {
            let (t, map) = fold_map(&blk.text, match_case);
            let mut bounds: Option<Vec<u32>> = None;
            let mut from = 0;
            while let Some(i) = t.get(from..).and_then(|r| r.find(q.as_str())) {
                let s = from + i;
                let e = s + q.len();
                from = s + t
                    .get(s..)
                    .and_then(|r| r.chars().next())
                    .map_or(1, char::len_utf8);
                let (Some(&os), Some(&oe)) = (map.get(s), map.get(e)) else {
                    continue;
                };
                let b = bounds.get_or_insert_with(|| cluster_bounds(&blk.text));
                if b.binary_search(&os).is_err() || b.binary_search(&oe).is_err() {
                    continue;
                }
                let a = model.to_dom(ModelPos {
                    block: bi as u32,
                    off: os,
                });
                let z = model.to_dom(ModelPos {
                    block: bi as u32,
                    off: oe,
                });
                if let (Some(a), Some(z)) = (a, z) {
                    out.push((a, z));
                    from = e;
                }
                if out.len() >= MAX_MATCHES {
                    return out;
                }
            }
        }
        out
    }

    /// Document y (1/64 px) of the top of the line holding DOM position `p`.
    pub(crate) fn pos_y(&self, p: Pos) -> Option<i32> {
        let idx = &self.interact.layout;
        let list = idx.by_node.get(&p.0)?;
        let mut best = None;
        for &k in list {
            let t = idx.text(k)?;
            if t.start <= p.1 || best.is_none() {
                best = Some(t.top);
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding() {
        assert_eq!(fold('A'), 'a');
        assert_eq!(fold('ก'), 'ก');
        // İ lowercases to two characters: not a simple folding, kept.
        assert_eq!(fold('İ'), 'İ');
        let (s, m) = fold_map("\u{212A}x", false); // KELVIN SIGN folds to k (3 → 1 byte)
        assert_eq!(s, "kx");
        assert_eq!(m, vec![0, 3, 4]);
    }
}
