//! HTML Standard tokenizer and tree builder for the ResinCore browser.
//!
//! Design: `docs/design/phase-1.md` (§6 tokenizer, §8 tree builder).
//!
//! Entry points:
//! - [`parse_bytes`]: sniff the encoding (§5.3), decode in 64 KiB chunks and parse; a late
//!   `<meta>` that changes a tentative encoding restarts the parse once;
//! - [`parse_str`]: parse text that is already decoded;
//! - [`parse_fragment`]: the HTML fragment parsing algorithm (`innerHTML`-style);
//! - [`Parser`]: streaming over `&str` chunks.
//!
//! - [`DocumentParser`]: a document parse that pauses after every `<script>` end tag so the
//!   caller (the renderer's event loop) can run it; [`preload_scan`] lists external scripts
//!   and style sheets ahead of the parser.
//!
//! The parser itself never runs scripts: `<script>` is an ordinary element whose content is
//! text, and the scripting flag ([`ParseOptions::scripting`]) only selects how `<noscript>`
//! is parsed.

mod script;
mod serialize;
pub mod tokenizer;
mod tree;

use resincore_dom::{Document, DomLimits, Namespace, QuirksMode};
use resincore_encoding::{Confidence, Encoding, SniffInput, Source, UTF_8, WINDOWS_1252};

pub use script::{
    DocumentParser, MAX_PRELOADS, ParseStep, Preload, ScriptKind, is_js_mime, preload_scan,
    script_kind,
};
pub use serialize::{MAX_SERIALIZED_BYTES, serialize_children, serialize_node};
pub use tokenizer::ParseError;
use tokenizer::{SourcePos, Tokenizer};
use tree::{BuilderOptions, FragmentSetup, TreeBuilder};

/// Limits of one parse (phase-1 design §8.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseLimits {
    /// Input bytes (for [`parse_bytes`]) or UTF-8 bytes of text (for [`Parser::feed`]) that
    /// are read; the rest is ignored and the output is marked truncated. Default 64 MiB.
    pub max_input_bytes: usize,
    /// Depth of the stack of open elements. An element that would be deeper is inserted as a
    /// sibling at this depth (the output is marked truncated). Default 512.
    pub max_depth: u32,
    /// Parse errors kept in [`ParseOutput::errors`] (all are counted). Default 1,000.
    pub max_errors: u32,
    /// Limits of the document being built (`max_nodes` 4,000,000, …). A DOM limit stops the
    /// parser and marks the output truncated; attributes beyond `max_attrs_per_element` are
    /// dropped.
    pub dom: DomLimits,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 << 20,
            max_depth: 512,
            max_errors: 1_000,
            dom: DomLimits::default(),
        }
    }
}

/// Options of a parse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParseOptions {
    /// The scripting flag: `true` parses `<noscript>` content as raw text (as a browser that
    /// runs scripts would), `false` parses it as markup (`resincore dump` uses `false`).
    pub scripting: bool,
    /// Limits.
    pub limits: ParseLimits,
    /// Keep parse errors in [`ParseOutput::errors`]; `false` only counts them.
    pub collect_errors: bool,
}

/// Bytes to parse and the information the encoding sniffer uses (phase-1 design §5.3).
#[derive(Clone, Copy, Debug, Default)]
pub struct ByteInput<'a> {
    /// The whole document.
    pub bytes: &'a [u8],
    /// User override label (`--charset`).
    pub override_label: Option<&'a [u8]>,
    /// Charset label from the transport layer (the `charset` parameter of `Content-Type`).
    pub transport_label: Option<&'a [u8]>,
    /// ASCII host of the document URL (TLD default).
    pub host: Option<&'a str>,
    /// BCP 47 locale such as `"th"` (locale default).
    pub locale: Option<&'a str>,
}

/// The result of a parse.
#[derive(Debug)]
pub struct ParseOutput {
    /// The document. For [`parse_fragment`], the Document node has one `<html>` element whose
    /// children are the parsed fragment.
    pub document: Document,
    /// The encoding the bytes were decoded with (windows-1252 when the detected encoding has
    /// no decoder). [`parse_str`], [`parse_fragment`] and [`Parser`] report UTF-8.
    pub encoding: &'static Encoding,
    /// Which sniffing step chose the encoding. After a restart caused by a late `<meta>` this
    /// is [`Source::MetaPrescan`] (a `<meta>` decided it). For already decoded text it is
    /// [`Source::Override`]: the caller decided the encoding.
    pub encoding_source: Source,
    /// The detected encoding when it has no decoder in this phase (the bytes were decoded as
    /// windows-1252 instead).
    pub encoding_unsupported: Option<&'static Encoding>,
    /// The parse was restarted because a `<meta>` after the prescan window changed a tentative
    /// encoding.
    pub restarted: bool,
    /// A limit was hit (input size, depth, node count, attributes per element, …): the
    /// document is incomplete.
    pub truncated: bool,
    /// Number of parse errors: tokenizer errors and tree construction errors.
    pub error_count: u32,
    /// Tokenizer parse errors with their positions (at most `limits.max_errors`, only when
    /// `collect_errors` is set). Tree construction errors have no codes in the standard and
    /// are only counted in `error_count`.
    pub errors: Vec<(ParseError, SourcePos)>,
}

/// The fragment parsing context element.
#[derive(Clone, Copy, Debug)]
pub struct FragmentContext<'a> {
    /// Namespace of the context element.
    pub namespace: Namespace,
    /// Local name of the context element (e.g. `"div"`, `"tr"`, `"path"`).
    pub local_name: &'a str,
    /// Quirks mode of the context element's document.
    pub quirks_mode: QuirksMode,
}

/// Streaming parser over text chunks.
///
/// Feeding a text in chunks split anywhere (on code point boundaries, which `&str`
/// guarantees) builds the same tree as feeding it whole.
pub struct Parser {
    tokenizer: Tokenizer,
    builder: TreeBuilder,
    max_input: usize,
    fed: usize,
    truncated: bool,
}

impl core::fmt::Debug for Parser {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Parser")
            .field("fed", &self.fed)
            .finish_non_exhaustive()
    }
}

impl Parser {
    /// A parser for a whole document.
    pub fn new(options: &ParseOptions) -> Self {
        let doc = Document::with_limits(options.limits.dom);
        Self {
            tokenizer: Tokenizer::new(),
            builder: TreeBuilder::new(doc, builder_options(options)),
            max_input: options.limits.max_input_bytes,
            fed: 0,
            truncated: false,
        }
    }

    /// A streaming parser for the fragment case (the HTML fragment parsing algorithm) with
    /// `context` as the context element; [`parse_fragment`] in chunks.
    pub fn new_fragment(options: &ParseOptions, context: &FragmentContext<'_>) -> Self {
        let mut p = Self::new(options);
        let state = p.builder.setup_fragment(&FragmentSetup {
            namespace: context.namespace,
            local_name: context.local_name,
            quirks_mode: context.quirks_mode,
        });
        // No "last start tag" is set: per the fragment algorithm an end tag such as
        // `</script>` in a `script` context is not an appropriate end tag.
        p.tokenizer.set_state(state);
        p
    }

    /// Parse one chunk of text.
    pub fn feed(&mut self, chunk: &str) {
        if self.builder.stopped {
            return;
        }
        let room = self.max_input.saturating_sub(self.fed);
        let chunk = if chunk.len() > room {
            self.truncated = true;
            let mut end = room;
            while end > 0 && !chunk.is_char_boundary(end) {
                end -= 1;
            }
            chunk.get(..end).unwrap_or("")
        } else {
            chunk
        };
        self.fed += chunk.len();
        if !chunk.is_empty() {
            self.tokenizer.feed(chunk, &mut self.builder);
        }
    }

    /// End of input: finish the tree and return it.
    pub fn finish(mut self) -> ParseOutput {
        if !self.builder.stopped {
            self.tokenizer.finish(&mut self.builder);
        }
        let mut b = self.builder;
        let truncated = self.truncated || b.truncated;
        let error_count = b.error_count;
        let errors = std::mem::take(&mut b.errors);
        ParseOutput {
            document: b.into_document(),
            encoding: &UTF_8,
            encoding_source: Source::Override,
            encoding_unsupported: None,
            restarted: false,
            truncated,
            error_count,
            errors,
        }
    }

    /// Ask the tree builder to report the first `<meta>` that declares an encoding.
    fn watch_meta(&mut self) {
        self.builder.watch_meta = true;
    }

    /// The encoding declared by a `<meta>` since the last call, if any.
    fn take_meta_encoding(&mut self) -> Option<&'static Encoding> {
        self.builder.meta_encoding.take()
    }

    fn stopped(&self) -> bool {
        self.builder.stopped
    }
}

fn builder_options(options: &ParseOptions) -> BuilderOptions {
    BuilderOptions {
        scripting: options.scripting,
        max_depth: options.limits.max_depth,
        collect_errors: options.collect_errors,
        max_errors: options.limits.max_errors,
    }
}

/// Parse text that is already decoded.
pub fn parse_str(html: &str, options: &ParseOptions) -> ParseOutput {
    let mut p = Parser::new(options);
    p.feed(html);
    p.finish()
}

/// The HTML fragment parsing algorithm with `context` as the context element. The result's
/// Document node has one `<html>` element; its children are the fragment.
pub fn parse_fragment(
    html: &str,
    context: &FragmentContext<'_>,
    options: &ParseOptions,
) -> ParseOutput {
    let mut p = Parser::new_fragment(options, context);
    p.feed(html);
    p.finish()
}

/// Bytes decoded per step of [`parse_bytes`].
const CHUNK: usize = 64 << 10;

/// Outcome of one decoding pass of [`parse_bytes`].
enum Pass {
    Done(Box<ParseOutput>),
    /// A late `<meta>` asks for this encoding.
    Restart(&'static Encoding),
}

/// "Change the encoding" (§13.2.3.4) for a `<meta>` that declares `declared` while `current`
/// is in use with tentative confidence: the encoding to restart with, if any.
fn change_encoding(
    current: &'static Encoding,
    declared: &'static Encoding,
) -> Option<&'static Encoding> {
    use resincore_encoding::{UTF_16BE, UTF_16LE, X_USER_DEFINED};
    if current == &UTF_16BE || current == &UTF_16LE {
        return None;
    }
    let declared = if declared == &UTF_16BE || declared == &UTF_16LE {
        &UTF_8
    } else if declared == &X_USER_DEFINED {
        &WINDOWS_1252
    } else {
        declared
    };
    (declared != current).then_some(declared)
}

fn decode_pass(
    bytes: &[u8],
    declared: &'static Encoding,
    tentative: bool,
    options: &ParseOptions,
) -> Pass {
    let (used, unsupported) = if declared.has_decoder() {
        (declared, None)
    } else {
        (&WINDOWS_1252, Some(declared))
    };
    let mut parser = Parser::new(options);
    if tentative {
        parser.watch_meta();
    }
    let limit = options.limits.max_input_bytes;
    let (bytes, cut) = if bytes.len() > limit {
        (bytes.get(..limit).unwrap_or(bytes), true)
    } else {
        (bytes, false)
    };
    let mut decoder = used.new_decoder_with_bom_removal();
    let mut text = String::new();
    let mut chunks = bytes.chunks(CHUNK).peekable();
    if bytes.is_empty() {
        decoder.decode_to_string(&[], &mut text, true);
        parser.feed(&text);
    }
    while let Some(chunk) = chunks.next() {
        text.clear();
        decoder.decode_to_string(chunk, &mut text, chunks.peek().is_none());
        parser.feed(&text);
        if let Some(meta) = parser.take_meta_encoding() {
            if let Some(next) = change_encoding(declared, meta) {
                return Pass::Restart(next);
            }
        }
        if parser.stopped() {
            break;
        }
    }
    let mut out = parser.finish();
    out.encoding = used;
    out.encoding_unsupported = unsupported;
    out.truncated |= cut;
    Pass::Done(Box::new(out))
}

/// Parse a document from bytes: sniff the encoding (phase-1 design §5.3), decode in 64 KiB
/// chunks and feed the parser without building a `String` of the whole document.
///
/// When the sniffed encoding is tentative and the tree builder meets a `<meta>` that declares
/// a different encoding (one that came after the 1024-byte prescan window), the parse starts
/// again once with that encoding, now certain ([`ParseOutput::restarted`]).
pub fn parse_bytes(input: &ByteInput<'_>, options: &ParseOptions) -> ParseOutput {
    let sniffed = resincore_encoding::sniff(&SniffInput {
        bytes: input.bytes,
        override_label: input.override_label,
        transport_label: input.transport_label,
        host: input.host,
        locale: input.locale,
    });
    let tentative = sniffed.confidence == Confidence::Tentative;
    match decode_pass(input.bytes, sniffed.encoding, tentative, options) {
        Pass::Done(mut out) => {
            out.encoding_source = sniffed.source;
            *out
        }
        Pass::Restart(next) => match decode_pass(input.bytes, next, false, options) {
            Pass::Done(mut out) => {
                out.encoding_source = Source::MetaPrescan;
                out.restarted = true;
                *out
            }
            // Not reached: the second pass does not watch `<meta>`.
            Pass::Restart(_) => parse_str("", options),
        },
    }
}
