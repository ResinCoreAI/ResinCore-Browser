#![no_main]
//! Fuzz target `dump_render` (phase-1 design §13).
//!
//! Input: byte 0 picks the wrap width, byte 1 the options (link mode, scripting, a small
//! output limit, a small depth limit, a base URL), the rest is HTML (lossy UTF-8).
//!
//! The document is built from the tokenizer's tokens by a minimal stack builder (open on
//! start tag, pop to the matching element on end tag, void elements never opened, depth
//! capped at 512) through the public `patina-dom` API. Replace it with
//! `patina_html::parse_str` once the tree builder (WP-E) lands; the invariants stay.
//!
//! Invariants: `render_text` finishes; the output is UTF-8, has no control characters other
//! than `\n` and `\t`, ends with `\n` when non-empty, and its size matches `RenderStats` and
//! stays within `max_output_bytes`; rendering twice gives the same bytes; `write_tree`
//! finishes.

use libfuzzer_sys::fuzz_target;
use patina_dom::{Document, Namespace, NodeId};
use patina_dump::{LinkMode, TextOptions, render_text, write_tree};
use patina_html::tokenizer::{SinkResult, SourcePos, State, Token, TokenSink, Tokenizer};

const MAX_DEPTH: usize = 512;

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

struct Builder {
    doc: Document,
    stack: Vec<(NodeId, String)>,
}

impl Builder {
    fn current(&self) -> NodeId {
        self.stack.last().map_or(self.doc.root(), |(id, _)| *id)
    }

    fn append(&mut self, child: NodeId) {
        let parent = self.current();
        let _ = self.doc.append_child(parent, child);
    }

    fn text(&mut self, s: &str) {
        if let Ok(id) = self.doc.create_text(s) {
            self.append(id);
        }
    }
}

impl TokenSink for Builder {
    fn token(&mut self, token: Token<'_>, _pos: SourcePos) -> SinkResult {
        match token {
            Token::StartTag(tag) => {
                let ns = if tag.name == "svg" {
                    Namespace::Svg
                } else if tag.name == "math" {
                    Namespace::MathMl
                } else {
                    Namespace::Html
                };
                let Ok(atom) = self.doc.intern(tag.name) else {
                    return SinkResult::Continue;
                };
                let Ok(el) = self.doc.create_element(ns, atom) else {
                    return SinkResult::Continue;
                };
                for a in tag.attrs() {
                    if let Ok(name) = self.doc.intern(a.name) {
                        let _ = self.doc.set_attribute(el, Namespace::None, name, a.value);
                    }
                }
                self.append(el);
                let void = VOID.contains(&tag.name) || tag.self_closing;
                if !void && self.stack.len() < MAX_DEPTH {
                    self.stack.push((el, tag.name.to_owned()));
                    return match tag.name {
                        "title" | "textarea" => SinkResult::SwitchTo(State::Rcdata),
                        "style" | "xmp" | "iframe" | "noembed" | "noframes" => {
                            SinkResult::SwitchTo(State::Rawtext)
                        }
                        "script" => SinkResult::SwitchTo(State::ScriptData),
                        "plaintext" => SinkResult::SwitchTo(State::Plaintext),
                        _ => SinkResult::Continue,
                    };
                }
            }
            Token::EndTag(tag) => {
                if let Some(i) = self.stack.iter().rposition(|(_, n)| n == tag.name) {
                    self.stack.truncate(i);
                }
            }
            Token::Characters(s) => self.text(s),
            Token::NullCharacter => self.text("\u{FFFD}"),
            Token::Comment(c) => {
                if let Ok(id) = self.doc.create_comment(c) {
                    self.append(id);
                }
            }
            Token::Doctype(d) => {
                if let Ok(id) = self.doc.create_doctype(
                    d.name.unwrap_or(""),
                    d.public_id.unwrap_or(""),
                    d.system_id.unwrap_or(""),
                ) {
                    self.append(id);
                }
            }
            Token::ProcessingInstruction { .. } | Token::Eof => {}
        }
        SinkResult::Continue
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let width = u16::from(data[0]);
    let flags = data[1];
    let html = String::from_utf8_lossy(&data[2..]);

    let mut b = Builder {
        doc: Document::new(),
        stack: Vec::new(),
    };
    let mut tok = Tokenizer::new();
    tok.feed(&html, &mut b);
    tok.finish(&mut b);
    let doc = b.doc;

    let options = TextOptions {
        width,
        links: if flags & 1 != 0 {
            LinkMode::None
        } else {
            LinkMode::Numbered
        },
        base_url: (flags & 2 != 0)
            .then(|| patina_url::Url::parse("https://example.com/a/b.html").ok())
            .flatten(),
        max_output_bytes: if flags & 4 != 0 { 512 } else { 1 << 20 },
        scripting: flags & 8 != 0,
        max_depth: if flags & 16 != 0 { 8 } else { 4096 },
    };
    let mut out = Vec::new();
    let stats = render_text(&doc, &options, &mut out).expect("Vec never fails");
    assert_eq!(stats.bytes, out.len() as u64);
    assert!(stats.bytes <= options.max_output_bytes);
    assert_eq!(
        stats.lines,
        out.iter().filter(|&&b| b == b'\n').count() as u64
    );
    let text = std::str::from_utf8(&out).expect("output is UTF-8");
    assert!(text.is_empty() || text.ends_with('\n'));
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n' && c != '\t'),
        "control character in output"
    );

    let mut again = Vec::new();
    let stats2 = render_text(&doc, &options, &mut again).expect("Vec never fails");
    assert_eq!(out, again);
    assert_eq!(stats, stats2);

    let mut tree = Vec::new();
    write_tree(&doc, &mut tree).expect("Vec never fails");
});
