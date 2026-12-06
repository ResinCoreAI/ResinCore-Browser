//! Unit tests for the tokenizer internals; the conformance suite is `tests/tokenizer.rs`.

use super::*;

/// Records tokens as strings, merging adjacent character tokens.
#[derive(Default)]
struct Rec {
    out: Vec<String>,
    text: String,
    errors: Vec<(ParseError, SourcePos)>,
}

impl Rec {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.out.push(format!("Char({})", self.text));
            self.text.clear();
        }
    }
}

impl TokenSink for Rec {
    fn token(&mut self, token: Token<'_>, _pos: SourcePos) -> SinkResult {
        match token {
            Token::Characters(s) => self.text.push_str(s),
            Token::NullCharacter => self.text.push('\0'),
            other => {
                self.flush();
                let s = match other {
                    Token::StartTag(t) => {
                        let attrs: Vec<String> = t
                            .attrs()
                            .map(|a| format!("{}={}", a.name, a.value))
                            .collect();
                        let sc = if t.self_closing { "/" } else { "" };
                        format!("<{} {}{sc}>", t.name, attrs.join(" "))
                    }
                    Token::EndTag(t) => format!("</{}>", t.name),
                    Token::Comment(c) => format!("Comment({c})"),
                    Token::Doctype(d) => format!("{d:?}"),
                    Token::ProcessingInstruction { target, data } => {
                        format!("PI({target},{data})")
                    }
                    Token::Eof => "EOF".to_string(),
                    Token::Characters(_) | Token::NullCharacter => String::new(),
                };
                self.out.push(s);
            }
        }
        SinkResult::Continue
    }
    fn parse_error(&mut self, error: ParseError, pos: SourcePos) {
        self.errors.push((error, pos));
    }
}

fn run(chunks: &[&str]) -> Rec {
    let mut t = Tokenizer::new();
    let mut r = Rec::default();
    for c in chunks {
        t.feed(c, &mut r);
    }
    t.finish(&mut r);
    r
}

#[test]
fn basic_tokens() {
    let r = run(&["<!DOCTYPE html><p class=a CLASS=b id='x&amp;y'>Hi &copy there</p><!--c-->"]);
    assert_eq!(
        r.out,
        vec![
            "Doctype { name: Some(\"html\"), public_id: None, system_id: None, force_quirks: false }",
            "<p class=a id=x&y>",
            "Char(Hi \u{a9} there)",
            "</p>",
            "Comment(c)",
            "EOF",
        ]
    );
    let codes: Vec<&str> = r.errors.iter().map(|e| e.0.code()).collect();
    assert_eq!(
        codes,
        [
            "duplicate-attribute",
            "missing-semicolon-after-character-reference"
        ]
    );
}

#[test]
fn newline_normalization_across_chunks() {
    let r = run(&["a\r", "\nb\rc\r\n", "d\r"]);
    assert_eq!(r.out, vec!["Char(a\nb\nc\nd\n)", "EOF"]);
}

#[test]
fn split_everywhere_matches_whole() {
    let input = "<!DOCTYPE html PUBLIC \"x\" 'y'><a href=\"&notin;&notit;&amp\">x&#x41;&#65\r\n\
                 <![CDATA[z]]><!-- a -- b --!><script><!--<script>-->--></script></a>&zz;<?pi x?>\u{1}\u{FFFF}";
    let whole = run(&[input]);
    let idx: Vec<usize> = input
        .char_indices()
        .map(|(i, _)| i)
        .chain([input.len()])
        .collect();
    for &i in &idx {
        let r = run(&[&input[..i], &input[i..]]);
        assert_eq!(r.out, whole.out, "split at {i}");
        let a: Vec<ParseError> = r.errors.iter().map(|e| e.0).collect();
        let b: Vec<ParseError> = whole.errors.iter().map(|e| e.0).collect();
        assert_eq!(a, b, "errors, split at {i}");
        let pa: Vec<SourcePos> = r.errors.iter().map(|e| e.1).collect();
        let pb: Vec<SourcePos> = whole.errors.iter().map(|e| e.1).collect();
        assert_eq!(pa, pb, "error positions, split at {i}");
    }
    let one: Vec<&str> = idx.windows(2).map(|w| &input[w[0]..w[1]]).collect();
    assert_eq!(run(&one).out, whole.out);
}

#[test]
fn many_duplicate_attributes() {
    let mut s = String::from("<a");
    for i in 0..40 {
        s.push_str(&format!(" a{i}={i}"));
    }
    for i in 0..40 {
        s.push_str(&format!(" A{i}=x"));
    }
    s.push('>');
    let r = run(&[&s]);
    assert_eq!(r.errors.len(), 40);
    assert!(
        r.errors
            .iter()
            .all(|e| e.0 == ParseError::DuplicateAttribute)
    );
    struct Check(usize);
    impl TokenSink for Check {
        fn token(&mut self, token: Token<'_>, _: SourcePos) -> SinkResult {
            if let Token::StartTag(t) = token {
                self.0 = t.attr_count();
                assert_eq!(t.attr("a7"), Some("7"));
                assert_eq!(t.attr("a39"), Some("39"));
            }
            SinkResult::Continue
        }
    }
    let mut t = Tokenizer::new();
    let mut c = Check(0);
    t.feed(&s, &mut c);
    t.finish(&mut c);
    assert_eq!(c.0, 40);
}

#[test]
fn positions() {
    let r = run(&["ab\n<x\0"]);
    assert_eq!(r.errors[0].0, ParseError::UnexpectedNullCharacter);
    assert_eq!(
        r.errors[0].1,
        SourcePos {
            line: 2,
            column: 3,
            offset: 5
        }
    );
    assert_eq!(r.errors[1].0, ParseError::EofInTag);
    assert_eq!(
        r.errors[1].1,
        SourcePos {
            line: 2,
            column: 4,
            offset: 6
        }
    );
}

#[test]
fn processing_instruction_modes() {
    let r = run(&["<?xml-model a?><?xml v?>"]);
    assert_eq!(
        r.out,
        vec!["Comment(?xml-model a?)", "Comment(?xml v?)", "EOF"]
    );
    let mut t = Tokenizer::new();
    t.set_processing_instructions(true);
    let mut rec = Rec::default();
    t.feed("<?xml-model a?><?xml v?>", &mut rec);
    t.finish(&mut rec);
    assert_eq!(rec.out, vec!["PI(xml-model,a)", "Comment(?xml v?)", "EOF"]);
}

#[test]
fn sink_switches_state() {
    struct Title(Vec<String>);
    impl TokenSink for Title {
        fn token(&mut self, token: Token<'_>, _: SourcePos) -> SinkResult {
            match token {
                Token::StartTag(t) if t.name == "title" => {
                    self.0.push("<title>".into());
                    return SinkResult::SwitchTo(State::Rcdata);
                }
                Token::StartTag(t) => self.0.push(format!("<{}>", t.name)),
                Token::EndTag(t) => self.0.push(format!("</{}>", t.name)),
                Token::Characters(s) => self.0.push(s.to_string()),
                _ => {}
            }
            SinkResult::Continue
        }
    }
    let mut s = Title(Vec::new());
    let mut t = Tokenizer::new();
    t.feed("<title><b>&amp;</title><b>", &mut s);
    t.finish(&mut s);
    assert_eq!(s.0.concat(), "<title><b>&</title><b>");
}

#[test]
fn reusable_after_finish() {
    let mut t = Tokenizer::new();
    let mut r = Rec::default();
    t.feed("<a", &mut r);
    t.finish(&mut r);
    t.feed("<b>", &mut r);
    t.finish(&mut r);
    assert_eq!(r.out, vec!["EOF", "<b >", "EOF"]);
}

#[test]
fn every_state_survives_any_input() {
    // Starting in any state with odd input must not panic or hang.
    let states = [
        State::NamedCharacterReference,
        State::NumericCharacterReferenceEnd,
        State::AttributeValueDoubleQuoted,
        State::AfterDoctypeName,
        State::MarkupDeclarationOpen,
        State::ProcessingInstructionQuestionable,
        State::ScriptDataDoubleEscapeEnd,
        State::CdataSectionEnd,
    ];
    for s in states {
        for input in ["", "&amp;<x>", "\r", "\0\u{80}]]>", "PUBLIC\"a\""] {
            let mut t = Tokenizer::new();
            t.set_state(s);
            let mut r = Rec::default();
            t.feed(input, &mut r);
            t.finish(&mut r);
            assert_eq!(r.out.last().map(String::as_str), Some("EOF"));
        }
    }
}
