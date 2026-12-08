//! Parsing a document that runs scripts (phase-4 design §11, WP-W1).
//!
//! [`DocumentParser`] parses a whole document like [`crate::parse_bytes`], but stops after
//! every parser-inserted `<script>` end tag ([`ParseStep::Script`]) so the caller can run the
//! script, or wait for its source, before parsing goes on. The text is fed to the streaming
//! parser in pieces that end right after each `</script…>`; because the tree does not depend
//! on where the input is split, the result equals a parse in one piece.
//!
//! [`preload_scan`] lists the scripts and style sheets of a document without building a tree
//! (the preload scanner of design §11), so their requests can start before parsing reaches
//! them.

use resincore_dom::{Document, NodeId};
use resincore_encoding::{Confidence, Encoding, SniffInput};

use crate::tokenizer::{SinkResult, SourcePos, State, Token, TokenSink, Tokenizer};
use crate::{ByteInput, ParseOptions, ParseOutput, Parser, change_encoding};

/// What [`DocumentParser::run`] stopped at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParseStep {
    /// The end tag of this parser-inserted `<script>` was processed. Run (or prepare) it,
    /// then call [`DocumentParser::run`] again.
    Script(NodeId),
    /// All input is parsed; call [`DocumentParser::finish`].
    Done,
}

/// A document parse that pauses at scripts.
pub struct DocumentParser {
    parser: Parser,
    text: String,
    pos: usize,
    options: ParseOptions,
    /// The encoding the text was decoded with, and whether a late `<meta>` may still change
    /// it (only until the first script pause: a script may already have seen the tree).
    encoding: &'static Encoding,
    declared: &'static Encoding,
    unsupported: Option<&'static Encoding>,
    source: resincore_encoding::Source,
    tentative: bool,
    restarted: bool,
    cut: bool,
    bytes: Vec<u8>,
    paused: bool,
}

impl core::fmt::Debug for DocumentParser {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DocumentParser")
            .field("pos", &self.pos)
            .field("len", &self.text.len())
            .finish_non_exhaustive()
    }
}

/// Decode `bytes` (at most `limit`) with `encoding`, dropping a BOM.
fn decode(
    bytes: &[u8],
    encoding: &'static Encoding,
    limit: usize,
) -> (String, &'static Encoding, Option<&'static Encoding>, bool) {
    let (used, unsupported) = if encoding.has_decoder() {
        (encoding, None)
    } else {
        (&crate::WINDOWS_1252, Some(encoding))
    };
    let cut = bytes.len() > limit;
    let bytes = bytes.get(..limit).unwrap_or(bytes);
    let mut decoder = used.new_decoder_with_bom_removal();
    let mut text = String::new();
    decoder.decode_to_string(bytes, &mut text, true);
    (text, used, unsupported, cut)
}

impl DocumentParser {
    /// Sniff the encoding of `input` (phase-1 design §5.3), decode it and get ready to parse.
    pub fn new(input: &ByteInput<'_>, options: &ParseOptions) -> DocumentParser {
        let sniffed = resincore_encoding::sniff(&SniffInput {
            bytes: input.bytes,
            override_label: input.override_label,
            transport_label: input.transport_label,
            host: input.host,
            locale: input.locale,
        });
        let tentative = sniffed.confidence == Confidence::Tentative;
        let limit = options.limits.max_input_bytes;
        let (text, used, unsupported, cut) = decode(input.bytes, sniffed.encoding, limit);
        let mut parser = Parser::new(options);
        if tentative {
            parser.watch_meta();
        }
        DocumentParser {
            parser,
            text,
            pos: 0,
            options: *options,
            encoding: used,
            declared: sniffed.encoding,
            unsupported,
            source: sniffed.source,
            tentative,
            restarted: false,
            cut,
            // Kept only while a late `<meta>` can still restart the parse.
            bytes: if tentative {
                input.bytes.get(..limit).unwrap_or(input.bytes).to_vec()
            } else {
                Vec::new()
            },
            paused: false,
        }
    }

    /// The decoded source (for [`preload_scan`]).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Parse until the next script end tag or the end of input.
    pub fn run(&mut self) -> ParseStep {
        while self.pos < self.text.len() && !self.parser.stopped() {
            let end = next_split(&self.text, self.pos);
            let piece = self.text.get(self.pos..end).unwrap_or("");
            self.parser.feed(piece);
            self.pos = end;
            if self.tentative {
                if let Some(meta) = self.parser.take_meta_encoding() {
                    if let Some(next) = change_encoding(self.declared, meta) {
                        if !self.paused {
                            self.restart(next);
                            continue;
                        }
                    }
                }
            }
            if let Some(script) = self.parser.builder.pending_script.take() {
                if !self.paused {
                    // From now on the tree has been seen by script: no restart.
                    self.paused = true;
                    self.bytes = Vec::new();
                }
                return ParseStep::Script(script);
            }
        }
        ParseStep::Done
    }

    /// Start again with `encoding`, now certain (§13.2.3.4 "change the encoding").
    fn restart(&mut self, encoding: &'static Encoding) {
        let limit = self.options.limits.max_input_bytes;
        let (text, used, unsupported, cut) = decode(&self.bytes, encoding, limit);
        self.parser = Parser::new(&self.options);
        self.text = text;
        self.pos = 0;
        self.encoding = used;
        self.declared = encoding;
        self.unsupported = unsupported;
        self.cut |= cut;
        self.tentative = false;
        self.restarted = true;
        self.bytes = Vec::new();
    }

    /// The document so far (scripts read and change it while the parser is paused).
    pub fn document(&self) -> &Document {
        &self.parser.builder.doc
    }

    /// The document so far, to change.
    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.parser.builder.doc
    }

    /// `document.write` while paused at a script: `text` is parsed next, before the rest of
    /// the input (HTML §8.4.3 "insertion point").
    pub fn write(&mut self, text: &str) {
        let room = self
            .options
            .limits
            .max_input_bytes
            .saturating_sub(self.text.len());
        let mut end = text.len().min(room);
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(t) = text.get(..end) {
            self.text.insert_str(self.pos, t);
        }
    }

    /// The encoding the document was decoded with.
    pub fn encoding(&self) -> &'static Encoding {
        self.encoding
    }

    /// Parse whatever is left (without pausing) and return the tree.
    pub fn finish(mut self) -> ParseOutput {
        if let Some(rest) = self.text.get(self.pos..) {
            self.parser.feed(rest);
        }
        let mut out = self.parser.finish();
        out.encoding = self.encoding;
        out.encoding_source = if self.restarted {
            resincore_encoding::Source::MetaPrescan
        } else {
            self.source
        };
        out.encoding_unsupported = self.unsupported;
        out.restarted = self.restarted;
        out.truncated |= self.cut;
        out
    }
}

/// The end of the next piece to feed from `from`: just after the `>` that follows the next
/// `</script` (ASCII case-insensitive), or the end of the text. Splitting at other places
/// that only look like a script end tag (in a comment, an attribute) is harmless.
fn next_split(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = from;
    while let Some(off) = bytes
        .get(i..)
        .and_then(|b| b.iter().position(|&c| c == b'<'))
    {
        let at = i + off;
        let tag = bytes.get(at + 1..at + 8);
        if tag.is_some_and(|t| t.eq_ignore_ascii_case(b"/script")) {
            return match bytes
                .get(at + 8..)
                .and_then(|b| b.iter().position(|&c| c == b'>'))
            {
                Some(gt) => at + 8 + gt + 1,
                None => text.len(),
            };
        }
        i = at + 1;
    }
    text.len()
}

/// What the preload scanner found.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Preload {
    /// `<script src>` (classic or module).
    Script {
        /// The `src` attribute as written.
        src: String,
        /// `type=module`.
        module: bool,
    },
    /// `<link rel=stylesheet href>`.
    Stylesheet {
        /// The `href` attribute as written.
        href: String,
    },
}

/// Most entries [`preload_scan`] returns.
pub const MAX_PRELOADS: usize = 512;

/// The external scripts and style sheets of `text` in document order, found by the
/// tokenizer alone (no tree). Scripts whose `type` is not JavaScript or a module are left
/// out, as are `<script>` and `<link>` inside `<template>` (approximately: the scanner does
/// not track templates).
pub fn preload_scan(text: &str) -> Vec<Preload> {
    struct Scan {
        out: Vec<Preload>,
    }
    impl TokenSink for Scan {
        fn token(&mut self, token: Token<'_>, _pos: SourcePos) -> SinkResult {
            let Token::StartTag(tag) = token else {
                return SinkResult::Continue;
            };
            let attr = |name: &str| tag.attr(name).map(str::to_owned);
            match tag.name {
                "script" => {
                    let kind = script_kind(attr("type").as_deref(), attr("language").as_deref());
                    if let (Some(src), Some(kind)) = (attr("src"), kind) {
                        if self.out.len() < MAX_PRELOADS && !src.trim().is_empty() {
                            self.out.push(Preload::Script {
                                src,
                                module: kind == ScriptKind::Module,
                            });
                        }
                    }
                    SinkResult::SwitchTo(State::ScriptData)
                }
                "link" => {
                    let sheet = attr("rel").is_some_and(|r| {
                        r.split_ascii_whitespace()
                            .any(|t| t.eq_ignore_ascii_case("stylesheet"))
                    });
                    if let (true, Some(href)) = (sheet, attr("href")) {
                        if self.out.len() < MAX_PRELOADS {
                            self.out.push(Preload::Stylesheet { href });
                        }
                    }
                    SinkResult::Continue
                }
                "style" | "xmp" | "iframe" | "noembed" | "noframes" => {
                    SinkResult::SwitchTo(State::Rawtext)
                }
                "title" | "textarea" => SinkResult::SwitchTo(State::Rcdata),
                "plaintext" => SinkResult::SwitchTo(State::Plaintext),
                _ => SinkResult::Continue,
            }
        }
    }
    let mut t = Tokenizer::new();
    let mut scan = Scan { out: Vec::new() };
    t.feed(text, &mut scan);
    t.finish(&mut scan);
    scan.out
}

/// The kind of a `<script>` element (HTML §4.12.1.1 "the type of the script").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScriptKind {
    /// A classic script.
    Classic,
    /// `type=module`.
    Module,
}

/// The script kind for the `type` and `language` attributes, or `None` for a data block
/// (`application/json`, `text/template`, …) that is never run.
pub fn script_kind(type_: Option<&str>, language: Option<&str>) -> Option<ScriptKind> {
    let ty = match type_ {
        Some(t) if !t.is_empty() => t.trim_matches(|c: char| c.is_ascii_whitespace()),
        Some(_) => return Some(ScriptKind::Classic),
        None => match language {
            Some(l) if !l.is_empty() => {
                return is_js_mime(&format!("text/{l}")).then_some(ScriptKind::Classic);
            }
            _ => return Some(ScriptKind::Classic),
        },
    };
    if ty.eq_ignore_ascii_case("module") {
        Some(ScriptKind::Module)
    } else if is_js_mime(ty) {
        Some(ScriptKind::Classic)
    } else {
        None
    }
}

/// A JavaScript MIME type essence (MIME Sniffing §4.6), compared ASCII case-insensitively.
pub fn is_js_mime(t: &str) -> bool {
    const JS: &[&str] = &[
        "application/ecmascript",
        "application/javascript",
        "application/x-ecmascript",
        "application/x-javascript",
        "text/ecmascript",
        "text/javascript",
        "text/javascript1.0",
        "text/javascript1.1",
        "text/javascript1.2",
        "text/javascript1.3",
        "text/javascript1.4",
        "text/javascript1.5",
        "text/jscript",
        "text/livescript",
        "text/x-ecmascript",
        "text/x-javascript",
    ];
    JS.iter().any(|j| j.eq_ignore_ascii_case(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use resincore_dom::NodeKind;

    fn parser(html: &str) -> DocumentParser {
        DocumentParser::new(
            &ByteInput {
                bytes: html.as_bytes(),
                transport_label: Some(b"utf-8"),
                ..ByteInput::default()
            },
            &ParseOptions {
                scripting: true,
                ..ParseOptions::default()
            },
        )
    }

    fn dump(doc: &Document) -> String {
        let mut s = String::new();
        for n in doc.get(doc.root()).unwrap().descendants() {
            s.push_str(&format!(
                "{:?} {} {:?}
",
                n.kind(),
                n.local_name(),
                n.text()
            ));
        }
        s
    }

    fn text_of(doc: &Document, n: NodeId) -> String {
        let mut s = String::new();
        for c in doc.get(n).unwrap().children() {
            if c.kind() == NodeKind::Text {
                s.push_str(c.text().unwrap_or(""));
            }
        }
        s
    }

    #[test]
    fn pauses_after_each_script() {
        let html = "<p>a</p><script>one</script><p>b</p><SCRIPT type=x>two</SCRIPT x><p>c";
        let mut p = parser(html);
        let ParseStep::Script(s1) = p.run() else {
            panic!("no pause")
        };
        assert_eq!(text_of(p.document(), s1), "one");
        // The paragraph after the script is not parsed yet.
        let paras = |d: &Document| {
            d.get(d.root())
                .unwrap()
                .descendants()
                .filter(|n| n.local_name() == "p")
                .count()
        };
        assert_eq!(paras(p.document()), 1);
        let ParseStep::Script(s2) = p.run() else {
            panic!("no second pause")
        };
        assert_eq!(text_of(p.document(), s2), "two");
        assert_eq!(paras(p.document()), 2);
        assert_eq!(p.run(), ParseStep::Done);
        let out = p.finish();
        assert_eq!(paras(&out.document), 3);
    }

    #[test]
    fn split_points_do_not_change_the_tree() {
        let html = "<!-- </script> --><title>x</script></title><div a='</script>'>\
                    <script>if (a</script) {}</script><textarea></script></textarea>";
        let mut p = parser(html);
        let mut pauses = 0;
        while let ParseStep::Script(_) = p.run() {
            pauses += 1;
        }
        assert_eq!(pauses, 1);
        let ours = p.finish().document;
        let whole = crate::parse_str(
            html,
            &ParseOptions {
                scripting: true,
                ..ParseOptions::default()
            },
        )
        .document;
        assert_eq!(dump(&ours), dump(&whole), "same tree as an unsplit parse");
    }

    #[test]
    fn write_inserts_at_the_insertion_point() {
        let mut p = parser("<script>w</script><p>after");
        assert!(matches!(p.run(), ParseStep::Script(_)));
        p.write("<p>written</p>");
        assert_eq!(p.run(), ParseStep::Done);
        let doc = p.finish().document;
        let texts: Vec<String> = doc
            .get(doc.root())
            .unwrap()
            .descendants()
            .filter(|n| n.local_name() == "p")
            .map(|n| text_of(&doc, n.id()))
            .collect();
        assert_eq!(texts, ["written", "after"]);
    }

    #[test]
    fn script_at_eof_does_not_pause() {
        let mut p = parser("<script>unterminated");
        assert_eq!(p.run(), ParseStep::Done);
    }

    #[test]
    fn late_meta_restarts_before_the_first_script() {
        let mut html = String::from("<!doctype html><title>");
        html.push_str(&"x".repeat(1100));
        html.push_str("</title><meta charset=windows-1252><p>\u{e9}</p><script>s</script>");
        let mut p = DocumentParser::new(
            &ByteInput {
                bytes: html.as_bytes(),
                ..ByteInput::default()
            },
            &ParseOptions::default(),
        );
        assert!(matches!(p.run(), ParseStep::Script(_)));
        assert_eq!(p.encoding().name(), "windows-1252");
    }

    #[test]
    fn preload_scanner_finds_scripts_and_sheets() {
        let html = r#"<link rel="preload stylesheet" href=a.css><script src=a.js></script>
            <script type=module src=m.js></script><script type=application/json src=d.json>
            </script><!-- <script src=c.js></script> --><style><script src=s.js></style>
            <script>var x = "<script src=i.js>";</script><script src=" "></script>"#;
        assert_eq!(
            preload_scan(html),
            [
                Preload::Stylesheet {
                    href: "a.css".into()
                },
                Preload::Script {
                    src: "a.js".into(),
                    module: false
                },
                Preload::Script {
                    src: "m.js".into(),
                    module: true
                },
            ]
        );
    }

    #[test]
    fn script_kinds() {
        assert_eq!(script_kind(None, None), Some(ScriptKind::Classic));
        assert_eq!(script_kind(Some(""), None), Some(ScriptKind::Classic));
        assert_eq!(
            script_kind(Some(" TEXT/JavaScript "), None),
            Some(ScriptKind::Classic)
        );
        assert_eq!(script_kind(Some("module"), None), Some(ScriptKind::Module));
        assert_eq!(script_kind(Some("application/json"), None), None);
        assert_eq!(
            script_kind(None, Some("javascript")),
            Some(ScriptKind::Classic)
        );
        assert_eq!(script_kind(None, Some("vbscript")), None);
    }
}
