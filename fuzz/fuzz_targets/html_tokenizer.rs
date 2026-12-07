#![no_main]
//! Fuzz target `html_tokenizer` (phase-1 design §13).
//!
//! Input: byte 0 picks the initial state and whether processing instructions are enabled,
//! bytes 1..3 pick a split point, the rest is the text (lossy UTF-8).
//! Invariants: tokenizing ends with exactly one `Eof`; feeding in two chunks or one code
//! point at a time gives the same tokens (after merging character tokens) and the same parse
//! errors as feeding the whole text; the total size of the tokens is bounded by the input.

use libfuzzer_sys::fuzz_target;
use resincore_html::ParseError;
use resincore_html::tokenizer::{SinkResult, SourcePos, State, Token, TokenSink, Tokenizer};

#[derive(Default)]
struct Record {
    tokens: Vec<String>,
    text: String,
    errors: Vec<(ParseError, SourcePos)>,
    bytes: usize,
    eofs: usize,
}

impl Record {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.tokens.push(format!("C{}", self.text));
            self.text.clear();
        }
    }
}

impl TokenSink for Record {
    fn token(&mut self, token: Token<'_>, _pos: SourcePos) -> SinkResult {
        match token {
            Token::Characters(s) => {
                self.bytes += s.len();
                self.text.push_str(s);
                return SinkResult::Continue;
            }
            Token::NullCharacter => {
                self.bytes += 1;
                self.text.push('\0');
                return SinkResult::Continue;
            }
            _ => {}
        }
        self.flush();
        let s = match token {
            Token::StartTag(t) | Token::EndTag(t) => {
                let mut s = format!("T{}{}", t.name, t.self_closing);
                self.bytes += t.name.len();
                for a in t.attrs() {
                    self.bytes += a.name.len() + a.value.len();
                    s.push_str(&format!(" {}={:?}", a.name, a.value));
                }
                s
            }
            Token::Comment(c) => {
                self.bytes += c.len();
                format!("M{c}")
            }
            Token::Doctype(d) => {
                self.bytes += d.name.map_or(0, str::len)
                    + d.public_id.map_or(0, str::len)
                    + d.system_id.map_or(0, str::len);
                format!("D{d:?}")
            }
            Token::ProcessingInstruction { target, data } => {
                self.bytes += target.len() + data.len();
                format!("P{target} {data}")
            }
            Token::Eof => {
                self.eofs += 1;
                "E".to_string()
            }
            Token::Characters(_) | Token::NullCharacter => String::new(),
        };
        self.tokens.push(s);
        SinkResult::Continue
    }

    fn parse_error(&mut self, error: ParseError, pos: SourcePos) {
        self.errors.push((error, pos));
    }
}

fn run(chunks: &[&str], state: State, pi: bool) -> Record {
    let mut t = Tokenizer::new();
    t.set_state(state);
    t.set_processing_instructions(pi);
    t.set_last_start_tag("script");
    let mut r = Record::default();
    for c in chunks {
        t.feed(c, &mut r);
    }
    t.finish(&mut r);
    r
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 3 {
        return;
    }
    let state = match data[0] % 8 {
        0 | 6 | 7 => State::Data,
        1 => State::Rcdata,
        2 => State::Rawtext,
        3 => State::ScriptData,
        4 => State::Plaintext,
        _ => State::CdataSection,
    };
    let pi = data[0] & 0x80 != 0;
    let text = String::from_utf8_lossy(&data[3..]);
    let mut split = usize::from(u16::from_le_bytes([data[1], data[2]])) % (text.len() + 1);
    while !text.is_char_boundary(split) {
        split -= 1;
    }

    let whole = run(&[&text], state, pi);
    assert_eq!(whole.eofs, 1);
    assert!(whole.bytes <= 3 * text.len() + 16, "output too large");

    let halves = run(&[&text[..split], &text[split..]], state, pi);
    assert_eq!(whole.tokens, halves.tokens);
    assert_eq!(whole.errors, halves.errors);

    if text.len() <= 256 {
        let chars: Vec<&str> = text
            .char_indices()
            .map(|(i, c)| &text[i..i + c.len_utf8()])
            .collect();
        let single = run(&chars, state, pi);
        assert_eq!(whole.tokens, single.tokens);
        assert_eq!(whole.errors, single.errors);
    }
});
