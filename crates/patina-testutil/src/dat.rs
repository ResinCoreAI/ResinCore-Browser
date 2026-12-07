//! Parser for the html5lib `.dat` format.
//!
//! A file is a sequence of tests. Each test starts with a line `#data` and consists of sections
//! introduced by header lines (`#errors`, `#new-errors`, `#document-fragment`, `#script-on`,
//! `#script-off`, `#document`, `#encoding`). The blank line that separates two tests is not part
//! of the preceding section. Bodies are raw bytes because encoding tests hold non-UTF-8 data.

/// Header names recognised as section starts.
const HEADERS: &[&str] = &[
    "data",
    "errors",
    "new-errors",
    "document-fragment",
    "script-on",
    "script-off",
    "document",
    "encoding",
];

/// One test: its sections in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Test {
    /// 1-based line number of the `#data` line.
    pub line: usize,
    /// `(header, body)` pairs; body lines are joined with `\n` without a trailing newline.
    pub sections: Vec<(String, Vec<u8>)>,
}

impl Test {
    /// Body of the first section with this header, as UTF-8 (panics if it is not UTF-8;
    /// use [`Test::section_bytes`] for encoding tests).
    pub fn section(&self, name: &str) -> Option<&str> {
        self.section_bytes(name)
            .map(|b| std::str::from_utf8(b).expect("section is not UTF-8; use section_bytes"))
    }
    /// Raw bytes of the first section with this header.
    pub fn section_bytes(&self, name: &str) -> Option<&[u8]> {
        self.sections
            .iter()
            .find(|(h, _)| h == name)
            .map(|(_, b)| b.as_slice())
    }
    /// Whether a header is present (e.g. `script-on`).
    pub fn has(&self, name: &str) -> bool {
        self.sections.iter().any(|(h, _)| h == name)
    }
    /// The `#data` body as UTF-8.
    pub fn data(&self) -> &str {
        self.section("data").unwrap_or("")
    }
}

/// Parse the text of a `.dat` file.
pub fn parse(text: &str) -> Vec<Test> {
    parse_bytes(text.as_bytes())
}

/// Parse the raw bytes of a `.dat` file.
pub fn parse_bytes(text: &[u8]) -> Vec<Test> {
    let mut tests: Vec<Test> = Vec::new();
    let mut lines: Vec<&[u8]> = Vec::new();
    let mut current: Option<Test> = None;
    let mut header: Option<String> = None;

    fn close_section(test: &mut Test, header: &mut Option<String>, lines: &mut Vec<&[u8]>) {
        if let Some(h) = header.take() {
            test.sections.push((h, lines.join(&b'\n')));
        }
        lines.clear();
    }

    fn close_test(
        tests: &mut Vec<Test>,
        current: &mut Option<Test>,
        header: &mut Option<String>,
        lines: &mut Vec<&[u8]>,
    ) {
        if let Some(mut t) = current.take() {
            // Drop the blank separator line that ends the last section.
            if lines.last().is_some_and(|l| l.is_empty()) {
                lines.pop();
            }
            close_section(&mut t, header, lines);
            tests.push(t);
        }
        lines.clear();
    }

    // Splitting on LF keeps CR bytes inside lines, which the format needs.
    let body = text.strip_suffix(b"\n").unwrap_or(text);
    for (n, line) in body.split(|&b| b == b'\n').enumerate() {
        let header_name = line
            .strip_prefix(b"#")
            .and_then(|h| std::str::from_utf8(h).ok())
            .filter(|h| HEADERS.contains(h));
        if let Some(name) = header_name {
            if name == "data" {
                close_test(&mut tests, &mut current, &mut header, &mut lines);
                current = Some(Test {
                    line: n + 1,
                    sections: Vec::new(),
                });
            } else if let Some(t) = current.as_mut() {
                close_section(t, &mut header, &mut lines);
            }
            header = Some(name.to_string());
            continue;
        }
        lines.push(line);
    }
    close_test(&mut tests, &mut current, &mut header, &mut lines);
    tests
}

/// Read and parse a `.dat` file (test helper; panics on I/O error).
pub fn parse_file(path: &std::path::Path) -> Vec<Test> {
    let bytes =
        std::fs::read(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    parse_bytes(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_tests() {
        let t = parse(
            "#data\nTest\n#errors\n(1,0): x\n#document\n| <html>\n|   \"a\n\nb\"\n\n#data\n<p>\n#errors\n#document-fragment\ntd\n#document\n| <p>\n",
        );
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].data(), "Test");
        assert_eq!(t[0].section("document"), Some("| <html>\n|   \"a\n\nb\""));
        assert_eq!(t[1].section("errors"), Some(""));
        assert_eq!(t[1].section("document-fragment"), Some("td"));
        assert_eq!(t[1].section("document"), Some("| <p>"));
    }

    #[test]
    fn keeps_cr_and_bytes() {
        let t = parse_bytes(b"#data\na\rb\xE9\n#encoding\nwindows-1252\n");
        assert_eq!(t[0].section_bytes("data"), Some(&b"a\rb\xE9"[..]));
        assert_eq!(t[0].section("encoding"), Some("windows-1252"));
    }
}
