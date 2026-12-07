//! HTML tokenizer (HTML Standard §13.2.5), streaming and allocation-free per token.
//!
//! Feed text with [`Tokenizer::feed`] in chunks of any size (chunk boundaries are always on
//! code point boundaries because the input is `&str`) and end with [`Tokenizer::finish`].
//! Tokens are delivered to a [`TokenSink`]; they borrow either the input chunk or the
//! tokenizer's reusable buffers, so a sink must copy what it wants to keep.
//!
//! The token sequence (after merging adjacent [`Token::Characters`] / [`Token::NullCharacter`])
//! and the parse errors are identical however the input is split.
//!
//! Input stream preprocessing (CR LF and lone CR become LF; control characters,
//! noncharacters are reported) happens inside the tokenizer.
//!
//! This module depends on nothing outside `std` (no DOM, no interning): the tree builder
//! interns names itself.

mod charref;
mod entities_generated;
mod error;
mod machine;

use std::collections::hash_map::RandomState;

pub use error::ParseError;

/// Tokenizer states (HTML Standard §13.2.5.1–§13.2.5.85), in the order of the standard.
///
/// Besides the 80 states of the standard before processing instructions, this includes the
/// five processing instruction states (`ProcessingInstructionOpen` …
/// `ProcessingInstructionQuestionable`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum State {
    /// Data state.
    Data,
    /// RCDATA state.
    Rcdata,
    /// RAWTEXT state.
    Rawtext,
    /// Script data state.
    ScriptData,
    /// PLAINTEXT state.
    Plaintext,
    /// Tag open state.
    TagOpen,
    /// End tag open state.
    EndTagOpen,
    /// Tag name state.
    TagName,
    /// RCDATA less-than sign state.
    RcdataLessThanSign,
    /// RCDATA end tag open state.
    RcdataEndTagOpen,
    /// RCDATA end tag name state.
    RcdataEndTagName,
    /// RAWTEXT less-than sign state.
    RawtextLessThanSign,
    /// RAWTEXT end tag open state.
    RawtextEndTagOpen,
    /// RAWTEXT end tag name state.
    RawtextEndTagName,
    /// Script data less-than sign state.
    ScriptDataLessThanSign,
    /// Script data end tag open state.
    ScriptDataEndTagOpen,
    /// Script data end tag name state.
    ScriptDataEndTagName,
    /// Script data escape start state.
    ScriptDataEscapeStart,
    /// Script data escape start dash state.
    ScriptDataEscapeStartDash,
    /// Script data escaped state.
    ScriptDataEscaped,
    /// Script data escaped dash state.
    ScriptDataEscapedDash,
    /// Script data escaped dash dash state.
    ScriptDataEscapedDashDash,
    /// Script data escaped less-than sign state.
    ScriptDataEscapedLessThanSign,
    /// Script data escaped end tag open state.
    ScriptDataEscapedEndTagOpen,
    /// Script data escaped end tag name state.
    ScriptDataEscapedEndTagName,
    /// Script data double escape start state.
    ScriptDataDoubleEscapeStart,
    /// Script data double escaped state.
    ScriptDataDoubleEscaped,
    /// Script data double escaped dash state.
    ScriptDataDoubleEscapedDash,
    /// Script data double escaped dash dash state.
    ScriptDataDoubleEscapedDashDash,
    /// Script data double escaped less-than sign state.
    ScriptDataDoubleEscapedLessThanSign,
    /// Script data double escape end state.
    ScriptDataDoubleEscapeEnd,
    /// Before attribute name state.
    BeforeAttributeName,
    /// Attribute name state.
    AttributeName,
    /// After attribute name state.
    AfterAttributeName,
    /// Before attribute value state.
    BeforeAttributeValue,
    /// Attribute value (double-quoted) state.
    AttributeValueDoubleQuoted,
    /// Attribute value (single-quoted) state.
    AttributeValueSingleQuoted,
    /// Attribute value (unquoted) state.
    AttributeValueUnquoted,
    /// After attribute value (quoted) state.
    AfterAttributeValueQuoted,
    /// Self-closing start tag state.
    SelfClosingStartTag,
    /// Bogus comment state.
    BogusComment,
    /// Markup declaration open state.
    MarkupDeclarationOpen,
    /// Comment start state.
    CommentStart,
    /// Comment start dash state.
    CommentStartDash,
    /// Comment state.
    Comment,
    /// Comment less-than sign state.
    CommentLessThanSign,
    /// Comment less-than sign bang state.
    CommentLessThanSignBang,
    /// Comment less-than sign bang dash state.
    CommentLessThanSignBangDash,
    /// Comment less-than sign bang dash dash state.
    CommentLessThanSignBangDashDash,
    /// Comment end dash state.
    CommentEndDash,
    /// Comment end state.
    CommentEnd,
    /// Comment end bang state.
    CommentEndBang,
    /// DOCTYPE state.
    Doctype,
    /// Before DOCTYPE name state.
    BeforeDoctypeName,
    /// DOCTYPE name state.
    DoctypeName,
    /// After DOCTYPE name state.
    AfterDoctypeName,
    /// After DOCTYPE public keyword state.
    AfterDoctypePublicKeyword,
    /// Before DOCTYPE public identifier state.
    BeforeDoctypePublicIdentifier,
    /// DOCTYPE public identifier (double-quoted) state.
    DoctypePublicIdentifierDoubleQuoted,
    /// DOCTYPE public identifier (single-quoted) state.
    DoctypePublicIdentifierSingleQuoted,
    /// After DOCTYPE public identifier state.
    AfterDoctypePublicIdentifier,
    /// Between DOCTYPE public and system identifiers state.
    BetweenDoctypePublicAndSystemIdentifiers,
    /// After DOCTYPE system keyword state.
    AfterDoctypeSystemKeyword,
    /// Before DOCTYPE system identifier state.
    BeforeDoctypeSystemIdentifier,
    /// DOCTYPE system identifier (double-quoted) state.
    DoctypeSystemIdentifierDoubleQuoted,
    /// DOCTYPE system identifier (single-quoted) state.
    DoctypeSystemIdentifierSingleQuoted,
    /// After DOCTYPE system identifier state.
    AfterDoctypeSystemIdentifier,
    /// Bogus DOCTYPE state.
    BogusDoctype,
    /// CDATA section state.
    CdataSection,
    /// CDATA section bracket state.
    CdataSectionBracket,
    /// CDATA section end state.
    CdataSectionEnd,
    /// Processing instruction open state.
    ProcessingInstructionOpen,
    /// Processing instruction target state.
    ProcessingInstructionTarget,
    /// After processing instruction target state.
    AfterProcessingInstructionTarget,
    /// Processing instruction data state.
    ProcessingInstructionData,
    /// Processing instruction questionable state.
    ProcessingInstructionQuestionable,
    /// Character reference state.
    CharacterReference,
    /// Named character reference state.
    NamedCharacterReference,
    /// Ambiguous ampersand state.
    AmbiguousAmpersand,
    /// Numeric character reference state.
    NumericCharacterReference,
    /// Hexadecimal character reference start state.
    HexadecimalCharacterReferenceStart,
    /// Decimal character reference start state.
    DecimalCharacterReferenceStart,
    /// Hexadecimal character reference state.
    HexadecimalCharacterReference,
    /// Decimal character reference state.
    DecimalCharacterReference,
    /// Numeric character reference end state.
    NumericCharacterReferenceEnd,
}

/// A token produced by the tokenizer. Borrows the input chunk or the tokenizer's buffers.
#[derive(Clone, Copy, Debug)]
pub enum Token<'a> {
    /// A DOCTYPE token.
    Doctype(Doctype<'a>),
    /// A start tag token.
    StartTag(Tag<'a>),
    /// An end tag token.
    EndTag(Tag<'a>),
    /// A comment token with its data.
    Comment(&'a str),
    /// A processing instruction (only when enabled with
    /// [`Tokenizer::set_processing_instructions`]).
    ProcessingInstruction {
        /// The target (case preserved), e.g. `xml-model`.
        target: &'a str,
        /// The data after the target and its following whitespace, without the closing `?`.
        data: &'a str,
    },
    /// A run of characters (never contains U+0000); one run may be split over several tokens.
    Characters(&'a str),
    /// A U+0000 character that the standard emits as a character token (the tree builder
    /// decides what to do with it by insertion mode).
    NullCharacter,
    /// End of input.
    Eof,
}

/// A DOCTYPE token.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Doctype<'a> {
    /// The name (lowercased), or `None` when missing.
    pub name: Option<&'a str>,
    /// The public identifier, or `None` when missing.
    pub public_id: Option<&'a str>,
    /// The system identifier, or `None` when missing.
    pub system_id: Option<&'a str>,
    /// The force-quirks flag.
    pub force_quirks: bool,
}

/// Where one attribute lives in the tag's attribute buffer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct AttrSpan {
    name_start: u32,
    name_end: u32,
    value_end: u32,
}

/// A start or end tag token.
#[derive(Clone, Copy)]
pub struct Tag<'a> {
    /// The tag name, ASCII-lowercased.
    pub name: &'a str,
    /// The self-closing flag.
    pub self_closing: bool,
    attrs: &'a [AttrSpan],
    buf: &'a str,
}

impl<'a> Tag<'a> {
    /// The attributes in source order. Duplicates have already been removed (the first
    /// occurrence wins, as the standard requires). Names are ASCII-lowercased.
    pub fn attrs(&self) -> impl Iterator<Item = Attribute<'a>> + '_ {
        let buf = self.buf;
        self.attrs.iter().map(move |s| span_attr(buf, s))
    }

    /// The value of the attribute named `name` (compare with a lowercase name).
    pub fn attr(&self, name: &str) -> Option<&'a str> {
        let buf = self.buf;
        self.attrs
            .iter()
            .map(|s| span_attr(buf, s))
            .find(|a| a.name == name)
            .map(|a| a.value)
    }

    /// The number of attributes (after duplicate removal).
    pub fn attr_count(&self) -> usize {
        self.attrs.len()
    }
}

fn span_attr<'a>(buf: &'a str, s: &AttrSpan) -> Attribute<'a> {
    let (ns, ne, ve) = (
        s.name_start as usize,
        s.name_end as usize,
        s.value_end as usize,
    );
    Attribute {
        name: buf.get(ns..ne).unwrap_or(""),
        value: buf.get(ne..ve).unwrap_or(""),
    }
}

impl core::fmt::Debug for Tag<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Tag")
            .field("name", &self.name)
            .field("self_closing", &self.self_closing)
            .field("attrs", &self.attrs().collect::<Vec<_>>())
            .finish()
    }
}

impl PartialEq for Tag<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.self_closing == other.self_closing
            && self.attrs().eq(other.attrs())
    }
}

impl Eq for Tag<'_> {}

/// One attribute of a tag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Attribute<'a> {
    /// The name, ASCII-lowercased.
    pub name: &'a str,
    /// The value with character references decoded.
    pub value: &'a str,
}

/// A position in the input: 1-based line and column, 0-based byte offset.
///
/// Columns count UTF-16 code units (as html5lib and the DOM do: a character outside the BMP
/// is two columns). CR LF and lone CR count as one line break. Offsets are byte offsets into the text passed to
/// [`Tokenizer::feed`] (before newline normalization), saturating at `u32::MAX`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SourcePos {
    /// 1-based line.
    pub line: u32,
    /// 1-based column in UTF-16 code units.
    pub column: u32,
    /// 0-based byte offset.
    pub offset: u32,
}

/// What the sink wants the tokenizer to do after a token.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SinkResult {
    /// Keep going in the current state.
    Continue,
    /// Switch to this state before the next input character (e.g. RCDATA after `<title>`).
    SwitchTo(State),
}

/// Receives tokens and parse errors from a [`Tokenizer`].
pub trait TokenSink {
    /// One token. `pos` is where the token starts (the `<` of a tag, comment or DOCTYPE, the
    /// first character of a character run, the `&` of a character reference).
    fn token(&mut self, token: Token<'_>, pos: SourcePos) -> SinkResult;

    /// One parse error at `pos`. The default ignores it.
    fn parse_error(&mut self, _error: ParseError, _pos: SourcePos) {}

    /// Used to decide `<![CDATA[`: return `false` when there is an adjusted current node and
    /// it is not an element in the HTML namespace. The default is `true` (HTML content).
    fn in_html_namespace(&self) -> bool {
        true
    }
}

/// The HTML tokenizer. Reusable buffers make the steady state allocation-free.
pub struct Tokenizer {
    state: State,
    return_state: State,
    processing_instructions: bool,

    // Input stream preprocessing.
    /// The previous chunk ended with a CR: drop a leading LF of the next chunk.
    skip_lf: bool,
    /// Byte index in the current chunk below which input-stream errors were reported.
    checked: usize,

    // Position cursor (lazy: advanced only when a position is needed).
    line: u32,
    column: u32,
    cursor: usize,
    cursor_after_cr: bool,
    base_offset: u64,
    /// Start of the token being built.
    token_pos: SourcePos,
    /// Position of the `&` that started the current character reference.
    charref_pos: SourcePos,

    // Tag under construction.
    tag_name: String,
    tag_is_end: bool,
    self_closing: bool,
    attr_buf: String,
    attrs: Vec<AttrSpan>,
    attr_open: bool,
    attr_dropped: bool,
    attr_table: Vec<u32>,
    attr_table_len: usize,
    hasher: RandomState,
    last_start_tag: String,

    // Comment, DOCTYPE, processing instruction.
    comment: String,
    doctype_name: String,
    doctype_public: String,
    doctype_system: String,
    has_name: bool,
    has_public: bool,
    has_system: bool,
    force_quirks: bool,
    pi_data: String,

    /// The standard's temporary buffer.
    temp: String,
    /// Numeric character reference code.
    char_ref_code: u32,

    // Named character reference matching (range narrowing).
    nref_lo: u16,
    nref_hi: u16,
    /// Longest full match so far: (length in bytes of the name, table index).
    nref_best: Option<(u8, u16)>,
    nref_best_pos: SourcePos,

    /// Characters matched so far by a multi-character lookahead (`--`, `DOCTYPE`, `[CDATA[`,
    /// `PUBLIC`, `SYSTEM`).
    lookahead: String,
}

impl Default for Tokenizer {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for Tokenizer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Tokenizer")
            .field("state", &self.state)
            .field("processing_instructions", &self.processing_instructions)
            .finish_non_exhaustive()
    }
}

impl Tokenizer {
    /// A tokenizer in the data state with no last start tag.
    pub fn new() -> Self {
        Tokenizer {
            state: State::Data,
            return_state: State::Data,
            processing_instructions: false,
            skip_lf: false,
            checked: 0,
            line: 1,
            column: 1,
            cursor: 0,
            cursor_after_cr: false,
            base_offset: 0,
            token_pos: START_POS,
            charref_pos: START_POS,
            tag_name: String::new(),
            tag_is_end: false,
            self_closing: false,
            attr_buf: String::new(),
            attrs: Vec::new(),
            attr_open: false,
            attr_dropped: false,
            attr_table: Vec::new(),
            attr_table_len: 0,
            hasher: RandomState::new(),
            last_start_tag: String::new(),
            comment: String::new(),
            doctype_name: String::new(),
            doctype_public: String::new(),
            doctype_system: String::new(),
            has_name: false,
            has_public: false,
            has_system: false,
            force_quirks: false,
            pi_data: String::new(),
            temp: String::new(),
            char_ref_code: 0,
            nref_lo: 0,
            nref_hi: 0,
            nref_best: None,
            nref_best_pos: START_POS,
            lookahead: String::new(),
        }
    }

    /// Switch to `state` before the next input character (used by the tree builder and by
    /// tests to start in RCDATA, RAWTEXT, script data, PLAINTEXT or CDATA section).
    pub fn set_state(&mut self, state: State) {
        self.state = state;
        self.lookahead.clear();
        if state == State::NamedCharacterReference {
            self.start_named_ref();
        }
    }

    /// The current state.
    pub fn state(&self) -> State {
        self.state
    }

    /// Set "the tag name of the last start tag to have been emitted" (used for the
    /// appropriate end tag check in RCDATA, RAWTEXT and script data). Start tags emitted by
    /// the tokenizer update it automatically.
    pub fn set_last_start_tag(&mut self, name: &str) {
        self.last_start_tag.clear();
        self.last_start_tag.push_str(name);
    }

    /// Enable or disable processing instructions (`<?target data?>`).
    ///
    /// Enabled: the current HTML Standard, which has the five processing instruction states
    /// and emits [`Token::ProcessingInstruction`] (the html5lib tokenizer tests at the
    /// vendored revision expect this).
    ///
    /// Disabled (the default): `<?` is an `unexpected-question-mark-instead-of-tag-name`
    /// parse error and starts a bogus comment, as in the standard before processing
    /// instructions were added. The DOM of phase 1 has no processing instruction nodes and the
    /// vendored tree-construction tests expect this behaviour.
    pub fn set_processing_instructions(&mut self, enabled: bool) {
        self.processing_instructions = enabled;
    }

    /// Tokenize one chunk. Tokens that are complete are delivered to `sink`; an incomplete
    /// token at the end of the chunk is kept until the next call.
    pub fn feed<S: TokenSink>(&mut self, chunk: &str, sink: &mut S) {
        let mut input = machine::Input::new(chunk, false);
        self.run(&mut input, sink);
        self.end_chunk(&input);
    }

    /// End of input: deliver the pending token (if any), the parse errors that the end of
    /// input causes, and [`Token::Eof`]. The tokenizer is then reset to its initial state
    /// (processing instruction setting kept) and can be reused.
    pub fn finish<S: TokenSink>(&mut self, sink: &mut S) {
        let mut input = machine::Input::new("", true);
        self.run(&mut input, sink);
        let pi = self.processing_instructions;
        let tag = std::mem::take(&mut self.last_start_tag);
        *self = Self {
            tag_name: std::mem::take(&mut self.tag_name),
            attr_buf: std::mem::take(&mut self.attr_buf),
            attrs: std::mem::take(&mut self.attrs),
            attr_table: std::mem::take(&mut self.attr_table),
            comment: std::mem::take(&mut self.comment),
            temp: std::mem::take(&mut self.temp),
            ..Self::new()
        };
        self.processing_instructions = pi;
        self.last_start_tag = tag;
        self.last_start_tag.clear();
        self.tag_name.clear();
        self.attr_buf.clear();
        self.attrs.clear();
        self.comment.clear();
        self.temp.clear();
    }
}

const START_POS: SourcePos = SourcePos {
    line: 1,
    column: 1,
    offset: 0,
};

#[cfg(test)]
mod tests;
