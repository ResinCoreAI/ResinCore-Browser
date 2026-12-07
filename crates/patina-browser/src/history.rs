//! Per-tab session history (back/forward list).

/// One visited page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// Committed URL.
    pub url: String,
    /// Title when last seen.
    pub title: String,
}

/// The back/forward list of one tab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionHistory {
    entries: Vec<HistoryEntry>,
    index: usize,
}

impl SessionHistory {
    /// Most entries kept; the oldest are dropped first.
    pub const MAX: usize = 1000;

    /// The current entry.
    pub fn current(&self) -> Option<&HistoryEntry> {
        self.entries.get(self.index)
    }

    /// Index of the current entry.
    pub fn index(&self) -> usize {
        self.index
    }

    /// All entries, oldest first.
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// The entry at `index`.
    pub fn get(&self, index: usize) -> Option<&HistoryEntry> {
        self.entries.get(index)
    }

    /// A new page became current: forward entries are dropped.
    pub fn push(&mut self, url: &str, title: &str) {
        if !self.entries.is_empty() {
            self.entries.truncate(self.index + 1);
        }
        self.entries.push(HistoryEntry {
            url: url.to_owned(),
            title: title.to_owned(),
        });
        if self.entries.len() > Self::MAX {
            self.entries.remove(0);
        }
        self.index = self.entries.len() - 1;
    }

    /// Entry `index` became current again (back/forward committed); its URL and title are
    /// updated (redirects).
    pub fn go_to(&mut self, index: usize, url: &str, title: &str) {
        if let Some(e) = self.entries.get_mut(index) {
            e.url = url.to_owned();
            e.title = title.to_owned();
            self.index = index;
        } else {
            self.push(url, title);
        }
    }

    /// Update the current entry (reload, title change).
    pub fn replace_current(&mut self, url: Option<&str>, title: &str) {
        if let Some(e) = self.entries.get_mut(self.index) {
            if let Some(u) = url {
                e.url = u.to_owned();
            }
            e.title = title.to_owned();
        }
    }

    /// Whether there is an entry before the current one.
    pub fn can_back(&self) -> bool {
        self.index > 0 && !self.entries.is_empty()
    }

    /// Whether there is an entry after the current one.
    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_forward_and_truncate() {
        let mut h = SessionHistory::default();
        assert!(!h.can_back() && !h.can_forward());
        h.push("a", "A");
        h.push("b", "B");
        h.push("c", "C");
        assert!(h.can_back());
        h.go_to(1, "b2", "B");
        assert_eq!(h.current().map(|e| e.url.as_str()), Some("b2"));
        assert!(h.can_forward());
        h.push("d", "D");
        let urls: Vec<_> = h.entries().iter().map(|e| e.url.as_str()).collect();
        assert_eq!(urls, ["a", "b2", "d"]);
        for i in 0..SessionHistory::MAX + 10 {
            h.push(&i.to_string(), "");
        }
        assert_eq!(h.entries().len(), SessionHistory::MAX);
        assert_eq!(h.index(), SessionHistory::MAX - 1);
    }
}
