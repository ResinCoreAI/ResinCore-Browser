//! The address bar: a one-line text field, and what its text means (design §15).
//!
//! Phase 3 has no default search engine (owner default, design §23 item 9): text that is a
//! URL (or a host name, which is a URL without its scheme) is opened; any other text makes the
//! browser ask whether to open `https://<text>` ([`Typed::Ask`]).

use resincore_url::Url;

/// Most characters the field holds.
pub const MAX_ADDRESS_CHARS: usize = 8192;

/// The address field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddressBar {
    /// The text.
    pub text: String,
    /// Caret: a byte offset on a character boundary.
    pub cursor: usize,
    /// Keyboard focus.
    pub focused: bool,
    /// All of the text is selected (typing replaces it).
    pub all_selected: bool,
}

/// An editing key of the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKey {
    /// Delete before the caret.
    Backspace,
    /// Delete after the caret.
    Delete,
    /// Caret left.
    Left,
    /// Caret right.
    Right,
    /// Caret to the start.
    Home,
    /// Caret to the end.
    End,
}

impl AddressBar {
    /// Show `text` without focus.
    pub fn set(&mut self, text: &str) {
        self.text = text.chars().take(MAX_ADDRESS_CHARS).collect();
        self.cursor = self.text.len();
        self.focused = false;
        self.all_selected = false;
    }

    /// Focus and select everything.
    pub fn focus_all(&mut self) {
        self.focused = true;
        self.all_selected = !self.text.is_empty();
        self.cursor = self.text.len();
    }

    /// Remove the selection if all text is selected; `true` if it did.
    fn take_selection(&mut self) -> bool {
        if self.all_selected {
            self.all_selected = false;
            self.text.clear();
            self.cursor = 0;
            true
        } else {
            false
        }
    }

    /// The selected text (everything when all is selected, else nothing).
    pub fn selected_text(&self) -> &str {
        if self.all_selected { &self.text } else { "" }
    }

    /// Insert `s` at the caret, replacing a full selection (control characters dropped).
    pub fn insert(&mut self, s: &str) {
        self.take_selection();
        let room = MAX_ADDRESS_CHARS.saturating_sub(self.text.chars().count());
        let clean: String = s.chars().filter(|c| !c.is_control()).take(room).collect();
        let at = self.cursor.min(self.text.len());
        if self.text.is_char_boundary(at) {
            self.text.insert_str(at, &clean);
            self.cursor = at + clean.len();
        }
    }

    /// Cut a full selection; returns the text removed.
    pub fn cut(&mut self) -> String {
        if !self.all_selected {
            return String::new();
        }
        let t = std::mem::take(&mut self.text);
        self.take_selection();
        t
    }

    fn prev_boundary(&self) -> usize {
        self.text
            .get(..self.cursor)
            .and_then(|s| s.char_indices().next_back())
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self) -> usize {
        self.text
            .get(self.cursor..)
            .and_then(|s| s.chars().next())
            .map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    /// Apply an editing key.
    pub fn key(&mut self, key: EditKey) {
        match key {
            EditKey::Backspace => {
                if !self.take_selection() && self.cursor > 0 {
                    let p = self.prev_boundary();
                    self.text.replace_range(p..self.cursor, "");
                    self.cursor = p;
                }
            }
            EditKey::Delete => {
                if !self.take_selection() && self.cursor < self.text.len() {
                    let n = self.next_boundary();
                    self.text.replace_range(self.cursor..n, "");
                }
            }
            EditKey::Left => {
                self.all_selected = false;
                self.cursor = self.prev_boundary();
            }
            EditKey::Right => {
                self.all_selected = false;
                self.cursor = self.next_boundary();
            }
            EditKey::Home => {
                self.all_selected = false;
                self.cursor = 0;
            }
            EditKey::End => {
                self.all_selected = false;
                self.cursor = self.text.len();
            }
        }
    }
}

/// What typed address-bar text means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    /// Nothing to do (empty text).
    Nothing,
    /// Open this URL.
    Open(String),
    /// Not a URL: ask whether to open this `https://` URL (no search engine in phase 3).
    Ask(String),
    /// Has a scheme but does not parse.
    Invalid,
}

/// Schemes the address bar opens as typed.
const SCHEMES: &[&str] = &["http", "https", "file", "about", "data", "resincore"];

/// `true` for text that names a host, optionally with a port and path: `example.com`,
/// `localhost:8000/x`, `127.0.0.1`, `[::1]:80`.
fn host_like(t: &str) -> bool {
    if t.contains(char::is_whitespace) || t.contains('\\') {
        return false;
    }
    let host_port = t.split(['/', '?', '#']).next().unwrap_or("");
    if host_port.starts_with('[') {
        return host_port.contains(']');
    }
    let host = host_port.split(':').next().unwrap_or("");
    if let Some(port) = host_port.split(':').nth(1) {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
        return false;
    }
    labels.iter().all(|l| {
        l.chars()
            .all(|c| c.is_alphanumeric() || c == '-' || !c.is_ascii())
    })
}

/// Classify address-bar text (see the module docs).
pub fn classify(input: &str) -> Typed {
    let t = input.trim();
    if t.is_empty() {
        return Typed::Nothing;
    }
    if let Some((scheme, _)) = t.split_once(':') {
        if SCHEMES.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
            return match Url::parse(t) {
                Ok(u) => Typed::Open(u.as_str().to_owned()),
                Err(_) => Typed::Invalid,
            };
        }
    }
    let guess = format!("https://{t}");
    if host_like(t) {
        if let Ok(u) = Url::parse(&guess) {
            return Typed::Open(u.as_str().to_owned());
        }
    }
    Typed::Ask(guess)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_text() {
        assert_eq!(classify("  "), Typed::Nothing);
        assert_eq!(
            classify("https://example.com"),
            Typed::Open("https://example.com/".into())
        );
        assert_eq!(classify("about:blank"), Typed::Open("about:blank".into()));
        assert_eq!(
            classify("example.com/a?b"),
            Typed::Open("https://example.com/a?b".into())
        );
        assert_eq!(
            classify("localhost:8000"),
            Typed::Open("https://localhost:8000/".into())
        );
        assert_eq!(
            classify("ตัวอย่าง.ไทย"),
            Typed::Open("https://xn--72c1a1bt4awk9o.xn--o3cw4h/".into())
        );
        assert_eq!(
            classify("hello world"),
            Typed::Ask("https://hello world".into())
        );
        assert_eq!(classify("intranet"), Typed::Ask("https://intranet".into()));
        assert_eq!(classify("a..b"), Typed::Ask("https://a..b".into()));
        assert_eq!(classify("http://[bad"), Typed::Invalid);
    }

    #[test]
    fn editing() {
        let mut a = AddressBar::default();
        a.set("abc");
        a.focus_all();
        a.insert("ไท");
        assert_eq!(a.text, "ไท");
        a.key(EditKey::Backspace);
        assert_eq!((a.text.as_str(), a.cursor), ("ไ", 3));
        a.key(EditKey::Home);
        a.insert("x\n");
        assert_eq!(a.text, "xไ");
        a.key(EditKey::Delete);
        assert_eq!(a.text, "x");
        a.key(EditKey::Right);
        a.key(EditKey::Right);
        assert_eq!(a.cursor, 1);
        a.focus_all();
        assert_eq!(a.selected_text(), "x");
        assert_eq!(a.cut(), "x");
        assert!(a.text.is_empty());
        a.insert(&"y".repeat(MAX_ADDRESS_CHARS + 5));
        assert_eq!(a.text.len(), MAX_ADDRESS_CHARS);
    }
}
