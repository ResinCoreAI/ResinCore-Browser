//! DEFLATE, zlib and gzip decoder (sans-IO) for the ResinCore browser.
//!
//! Design: `docs/design/phase-1.md` §10.1, decision record `docs/decisions/0013-inflate-in-house.md`.
//!
//! - RFC 1951 (DEFLATE): stored, fixed-Huffman and dynamic-Huffman blocks.
//! - RFC 1950 (zlib): header check, Adler-32 trailer; a preset dictionary is rejected.
//! - RFC 1952 (gzip): FEXTRA/FNAME/FCOMMENT/FHCRC are skipped (FNAME and FCOMMENT are capped at
//!   64 KiB each), CRC-32 and ISIZE are checked, and only the first member is decoded.
//!
//! The decoder is strict: over-subscribed or incomplete Huffman codes (except the single
//! one-bit distance code and the empty distance code that RFC 1951 §3.2.7 allows), distances
//! reaching before the start of the stream, block type 3 and truncated streams are errors.
//!
//! [`Inflater`] allocates about 40 KiB once in [`Inflater::new`] and never again; it has no
//! output size limit of its own (that policy belongs to the caller) and never sizes anything by
//! a value read from the input.
//!
//! ```
//! use resincore_inflate::{Format, Inflater, Status};
//!
//! // zlib stream of b"hello"
//! let input = [0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x06, 0x2c, 0x02, 0x15];
//! let mut out = [0u8; 16];
//! let mut inf = Inflater::new(Format::Zlib);
//! let p = inf.inflate(&input, &mut out, true).unwrap();
//! assert_eq!(p.status, Status::Done);
//! assert_eq!(&out[..p.produced], b"hello");
//! ```

mod checksum;
mod huffman;

use core::fmt;

pub use checksum::{adler32, crc32};
use huffman::{Decoded, Huffman, Kind};

/// Container around the DEFLATE data.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    /// RFC 1952 gzip (`Content-Encoding: gzip`); only the first member is decoded.
    Gzip,
    /// RFC 1950 zlib (`Content-Encoding: deflate` as most servers send it).
    Zlib,
    /// Bare RFC 1951 DEFLATE data with no header or trailer.
    RawDeflate,
}

/// Why [`Inflater::inflate`] returned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// All of `input` was consumed and the stream is not finished; call again with more input.
    /// Never returned when `end_of_input` was true (that is [`InflateError::UnexpectedEof`]).
    NeedsInput,
    /// `output` is full; call again with more output space (and the unconsumed input).
    OutputFull,
    /// The stream (including any trailer) is complete and all output has been delivered.
    /// Bytes after the stream are left unconsumed; further calls return `Done` again.
    Done,
}

/// Result of one [`Inflater::inflate`] call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Progress {
    /// Bytes of `input` used. The caller must pass `input[consumed..]` again next time.
    pub consumed: usize,
    /// Bytes written to the start of `output`.
    pub produced: usize,
    /// Why the call returned.
    pub status: Status,
}

/// A malformed or truncated stream. After an error the [`Inflater`] keeps returning it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InflateError {
    /// Invalid zlib or gzip header (magic, method, flags, window size, preset dictionary,
    /// over-long FNAME/FCOMMENT).
    BadHeader,
    /// DEFLATE block type 3 (reserved).
    BadBlockType,
    /// Stored block whose LEN is not the one's complement of NLEN.
    BadStoredLength,
    /// Invalid dynamic-block header: too many symbols, bad repeat code, over-subscribed or
    /// incomplete Huffman code, or no end-of-block code.
    BadCodeLengths,
    /// A code that matches no symbol, or a reserved symbol (length 286/287, distance 30/31).
    BadSymbol,
    /// A back-reference reaching before the start of the stream.
    BadDistance,
    /// gzip CRC-32 or zlib Adler-32 does not match the decoded data.
    ChecksumMismatch,
    /// gzip ISIZE does not match the decoded length (mod 2^32).
    LengthMismatch,
    /// The stream ended (`end_of_input` was true) before it was complete.
    UnexpectedEof,
}

impl fmt::Display for InflateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BadHeader => "invalid zlib/gzip header",
            Self::BadBlockType => "invalid DEFLATE block type",
            Self::BadStoredLength => "stored block length mismatch",
            Self::BadCodeLengths => "invalid Huffman code lengths",
            Self::BadSymbol => "invalid Huffman symbol",
            Self::BadDistance => "distance before start of stream",
            Self::ChecksumMismatch => "checksum mismatch",
            Self::LengthMismatch => "decoded length mismatch",
            Self::UnexpectedEof => "unexpected end of compressed stream",
        })
    }
}

impl std::error::Error for InflateError {}

/// History window (the largest DEFLATE distance).
const WINDOW: usize = 1 << 15;
const WMASK: usize = WINDOW - 1;
/// Longest match.
const MAX_MATCH: usize = 258;
/// Matches up to this length are copied byte by byte in one pass (cheaper than memmove).
const SHORT_MATCH: usize = 32;
/// Cap on each zero-terminated gzip header field (FNAME, FCOMMENT), terminator included.
const MAX_GZIP_FIELD: u32 = 1 << 16;

const GZ_FHCRC: u8 = 0x02;
const GZ_FEXTRA: u8 = 0x04;
const GZ_FNAME: u8 = 0x08;
const GZ_FCOMMENT: u8 = 0x10;
const GZ_RESERVED: u8 = 0xe0;

/// (base, extra bits) for length symbols 257..=285.
const LEN_CODES: [(u16, u32); 29] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
];

/// (base, extra bits) for distance symbols 0..=29.
const DIST_CODES: [(u16, u32); 30] = [
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 1),
    (7, 1),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 4),
    (49, 4),
    (65, 5),
    (97, 5),
    (129, 6),
    (193, 6),
    (257, 7),
    (385, 7),
    (513, 8),
    (769, 8),
    (1025, 9),
    (1537, 9),
    (2049, 10),
    (3073, 10),
    (4097, 11),
    (6145, 11),
    (8193, 12),
    (12289, 12),
    (16385, 13),
    (24577, 13),
];

/// Order in which code-length code lengths are sent (RFC 1951 §3.2.7).
const CLEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Decoder position. Every state transition happens only once all the bits it needs are in
/// the bit buffer, so a call can stop (and later resume) at any byte boundary.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    ZlibHeader,
    /// Fixed 10-byte gzip header; `i` = next byte index.
    GzipFixed {
        i: u8,
        flags: u8,
    },
    GzipXlen {
        flags: u8,
    },
    GzipExtra {
        flags: u8,
        remaining: u16,
    },
    GzipName {
        flags: u8,
        seen: u32,
    },
    GzipComment {
        flags: u8,
        seen: u32,
    },
    GzipHcrc,
    BlockHeader,
    StoredLen,
    Stored {
        remaining: u16,
    },
    DynCounts,
    DynClen {
        i: u8,
    },
    DynLens {
        i: u16,
    },
    Codes,
    /// gzip CRC-32 or zlib Adler-32.
    TrailerCheck,
    /// gzip ISIZE.
    TrailerSize,
    Done,
}

/// One decoded literal/length symbol together with its distance.
#[derive(Clone, Copy)]
enum Sym {
    Lit(u8),
    Match { len: usize, dist: usize },
    End,
}

/// Heap part of the decoder (allocated once).
struct Tables {
    window: [u8; WINDOW],
    lit: Huffman,
    dist: Huffman,
    clen: Huffman,
    /// Literal/length then distance code lengths of a dynamic block (at most 286 + 30).
    lengths: [u8; 286 + 30],
    clen_lengths: [u8; 19],
}

/// Per-call input/output cursors.
struct Cx<'a> {
    input: &'a [u8],
    pos: usize,
    out: &'a mut [u8],
    opos: usize,
    /// Output before this index is already folded into the running checksum.
    ck_mark: usize,
}

/// Exit of the symbol-decoding loop.
enum CodesExit {
    EndOfBlock,
    Starved,
    OutputFull,
}

/// Streaming DEFLATE/zlib/gzip decoder.
///
/// Feed input and output buffers of any size to [`Inflater::inflate`]; the result is the same
/// however the stream is split.
pub struct Inflater {
    format: Format,
    state: State,
    tables: Box<Tables>,
    /// Bit buffer, LSB-first; bits above `bitcnt` are always zero.
    bitbuf: u64,
    bitcnt: u32,
    /// Next write position in the window ring.
    wpos: usize,
    /// Total bytes decoded into the window.
    decoded: u64,
    /// Bytes at the end of the window not yet copied to the caller (at most one match).
    pending: usize,
    last_block: bool,
    fixed_loaded: bool,
    hlit: u16,
    hdist: u16,
    hclen: u8,
    /// Running CRC-32 (gzip) or Adler-32 (zlib) of the output.
    check: u32,
    total_in: u64,
    total_out: u64,
    failed: Option<InflateError>,
}

impl fmt::Debug for Inflater {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inflater")
            .field("format", &self.format)
            .field("state", &self.state)
            .field("total_in", &self.total_in)
            .field("total_out", &self.total_out)
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl Inflater {
    /// A decoder for `format`. Allocates its window and tables (about 40 KiB) once.
    pub fn new(format: Format) -> Self {
        let state = match format {
            Format::Gzip => State::GzipFixed { i: 0, flags: 0 },
            Format::Zlib => State::ZlibHeader,
            Format::RawDeflate => State::BlockHeader,
        };
        Self {
            format,
            state,
            tables: Box::new(Tables {
                window: [0; WINDOW],
                lit: Huffman::new(),
                dist: Huffman::new(),
                clen: Huffman::new(),
                lengths: [0; 286 + 30],
                clen_lengths: [0; 19],
            }),
            bitbuf: 0,
            bitcnt: 0,
            wpos: 0,
            decoded: 0,
            pending: 0,
            last_block: false,
            fixed_loaded: false,
            hlit: 0,
            hdist: 0,
            hclen: 0,
            check: if format == Format::Zlib { 1 } else { 0 },
            total_in: 0,
            total_out: 0,
            failed: None,
        }
    }

    /// sans-IO: use as much of `input` as possible and write as much as fits into `output`.
    ///
    /// Set `end_of_input` when `input` holds the last bytes the caller has; a stream that is
    /// still incomplete then fails with [`InflateError::UnexpectedEof`] instead of returning
    /// [`Status::NeedsInput`]. Output written by a call that returns an error is unspecified.
    pub fn inflate(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        end_of_input: bool,
    ) -> Result<Progress, InflateError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        let mut cx = Cx {
            input,
            pos: 0,
            out: output,
            opos: 0,
            ck_mark: 0,
        };
        match self.run(&mut cx, end_of_input) {
            Ok(status) => {
                self.sync_check(&mut cx);
                if status != Status::NeedsInput {
                    self.unread(&mut cx);
                }
                self.total_in += cx.pos as u64;
                self.total_out += cx.opos as u64;
                Ok(Progress {
                    consumed: cx.pos,
                    produced: cx.opos,
                    status,
                })
            }
            Err(e) => {
                self.failed = Some(e);
                Err(e)
            }
        }
    }

    /// Total input bytes consumed so far.
    pub fn total_in(&self) -> u64 {
        self.total_in
    }

    /// Total output bytes produced so far.
    pub fn total_out(&self) -> u64 {
        self.total_out
    }

    fn run(&mut self, cx: &mut Cx<'_>, eoi: bool) -> Result<Status, InflateError> {
        loop {
            if self.pending > 0 {
                self.flush_pending(cx);
                if self.pending > 0 {
                    return Ok(Status::OutputFull);
                }
            }
            match self.state {
                State::Done => return Ok(Status::Done),
                State::ZlibHeader => {
                    if !self.need(cx, 16) {
                        return starve(eoi);
                    }
                    let cmf = self.take(8);
                    let flg = self.take(8);
                    if cmf & 0x0f != 8
                        || cmf >> 4 > 7
                        || flg & 0x20 != 0
                        || (cmf << 8 | flg) % 31 != 0
                    {
                        return Err(InflateError::BadHeader);
                    }
                    self.state = State::BlockHeader;
                }
                State::GzipFixed { i, flags } => {
                    if !self.need(cx, 8) {
                        return starve(eoi);
                    }
                    let b = self.take(8) as u8;
                    let ok = match i {
                        0 => b == 0x1f,
                        1 => b == 0x8b,
                        2 => b == 8,
                        3 => b & GZ_RESERVED == 0,
                        _ => true, // MTIME, XFL, OS
                    };
                    if !ok {
                        return Err(InflateError::BadHeader);
                    }
                    let flags = if i == 3 { b } else { flags };
                    self.state = if i == 9 {
                        gzip_after(flags, GZ_DONE_FIXED)
                    } else {
                        State::GzipFixed { i: i + 1, flags }
                    };
                }
                State::GzipXlen { flags } => {
                    if !self.need(cx, 16) {
                        return starve(eoi);
                    }
                    let xlen = self.take(16) as u16;
                    self.state = if xlen == 0 {
                        gzip_after(flags, GZ_DONE_EXTRA)
                    } else {
                        State::GzipExtra {
                            flags,
                            remaining: xlen,
                        }
                    };
                }
                State::GzipExtra { flags, remaining } => {
                    let mut remaining = usize::from(remaining);
                    while remaining > 0 && self.bitcnt >= 8 {
                        self.take(8);
                        remaining -= 1;
                    }
                    let n = remaining.min(cx.input.len() - cx.pos);
                    cx.pos += n;
                    remaining -= n;
                    if remaining > 0 {
                        // `remaining` only shrinks from a u16.
                        self.state = State::GzipExtra {
                            flags,
                            remaining: remaining as u16,
                        };
                        return starve(eoi);
                    }
                    self.state = gzip_after(flags, GZ_DONE_EXTRA);
                }
                State::GzipName { flags, seen } | State::GzipComment { flags, seen } => {
                    let is_name = matches!(self.state, State::GzipName { .. });
                    let mut seen = seen;
                    loop {
                        if !self.need(cx, 8) {
                            self.state = if is_name {
                                State::GzipName { flags, seen }
                            } else {
                                State::GzipComment { flags, seen }
                            };
                            return starve(eoi);
                        }
                        let b = self.take(8);
                        seen += 1;
                        if seen > MAX_GZIP_FIELD {
                            return Err(InflateError::BadHeader);
                        }
                        if b == 0 {
                            break;
                        }
                    }
                    self.state = gzip_after(
                        flags,
                        if is_name {
                            GZ_DONE_NAME
                        } else {
                            GZ_DONE_COMMENT
                        },
                    );
                }
                State::GzipHcrc => {
                    // Header CRC is skipped, not verified (design §10.1).
                    if !self.need(cx, 16) {
                        return starve(eoi);
                    }
                    self.take(16);
                    self.state = State::BlockHeader;
                }
                State::BlockHeader => {
                    if !self.need(cx, 3) {
                        return starve(eoi);
                    }
                    self.last_block = self.take(1) == 1;
                    match self.take(2) {
                        0 => {
                            self.align();
                            self.state = State::StoredLen;
                        }
                        1 => {
                            if !self.fixed_loaded {
                                self.load_fixed();
                            }
                            self.state = State::Codes;
                        }
                        2 => self.state = State::DynCounts,
                        _ => return Err(InflateError::BadBlockType),
                    }
                }
                State::StoredLen => {
                    if !self.need(cx, 32) {
                        return starve(eoi);
                    }
                    let len = self.take(16) as u16;
                    let nlen = self.take(16) as u16;
                    if len != !nlen {
                        return Err(InflateError::BadStoredLength);
                    }
                    if len == 0 {
                        self.end_block();
                    } else {
                        self.state = State::Stored { remaining: len };
                    }
                }
                State::Stored { remaining } => {
                    if let Some(status) = self.stored(cx, remaining, eoi)? {
                        return Ok(status);
                    }
                }
                State::DynCounts => {
                    if !self.need(cx, 14) {
                        return starve(eoi);
                    }
                    self.hlit = self.take(5) as u16 + 257;
                    self.hdist = self.take(5) as u16 + 1;
                    self.hclen = self.take(4) as u8 + 4;
                    if self.hlit > 286 || self.hdist > 30 {
                        return Err(InflateError::BadCodeLengths);
                    }
                    self.tables.clen_lengths = [0; 19];
                    self.state = State::DynClen { i: 0 };
                }
                State::DynClen { i } => {
                    let mut i = i;
                    while i < self.hclen {
                        if !self.need(cx, 3) {
                            self.state = State::DynClen { i };
                            return starve(eoi);
                        }
                        let len = self.take(3) as u8;
                        if let Some(slot) = CLEN_ORDER
                            .get(usize::from(i))
                            .and_then(|&s| self.tables.clen_lengths.get_mut(s))
                        {
                            *slot = len;
                        }
                        i += 1;
                    }
                    let t = &mut *self.tables;
                    t.clen
                        .build(&t.clen_lengths, Kind::CodeLengths)
                        .map_err(|()| InflateError::BadCodeLengths)?;
                    self.state = State::DynLens { i: 0 };
                }
                State::DynLens { i } => {
                    if let Some(status) = self.dyn_lens(cx, i, eoi)? {
                        return Ok(status);
                    }
                }
                State::Codes => match self.codes(cx)? {
                    CodesExit::EndOfBlock => self.end_block(),
                    CodesExit::Starved => return starve(eoi),
                    CodesExit::OutputFull => {} // pending > 0: reported at the loop top
                },
                State::TrailerCheck => {
                    if !self.need(cx, 32) {
                        return starve(eoi);
                    }
                    let raw = self.take(32);
                    let expected = if self.format == Format::Zlib {
                        raw.swap_bytes() // zlib stores Adler-32 big-endian
                    } else {
                        raw
                    };
                    self.sync_check(cx);
                    if expected != self.check {
                        return Err(InflateError::ChecksumMismatch);
                    }
                    self.state = if self.format == Format::Gzip {
                        State::TrailerSize
                    } else {
                        State::Done
                    };
                }
                State::TrailerSize => {
                    if !self.need(cx, 32) {
                        return starve(eoi);
                    }
                    // `pending` is 0 here, so `decoded` is the full output length.
                    if self.take(32) != self.decoded as u32 {
                        return Err(InflateError::LengthMismatch);
                    }
                    self.state = State::Done;
                }
            }
        }
    }

    /// Copy a stored block's bytes. `Some(status)` = return to the caller.
    fn stored(
        &mut self,
        cx: &mut Cx<'_>,
        remaining: u16,
        eoi: bool,
    ) -> Result<Option<Status>, InflateError> {
        let mut remaining = usize::from(remaining);
        while remaining > 0 {
            if cx.opos == cx.out.len() {
                self.state = State::Stored {
                    remaining: remaining as u16,
                };
                return Ok(Some(Status::OutputFull));
            }
            if self.bitcnt >= 8 {
                // Whole bytes left in the bit buffer (it is byte-aligned here).
                let b = self.take(8) as u8;
                self.window_write(&[b]);
                if let Some(o) = cx.out.get_mut(cx.opos) {
                    *o = b;
                }
                cx.opos += 1;
                remaining -= 1;
                continue;
            }
            let n = remaining
                .min(cx.input.len() - cx.pos)
                .min(cx.out.len() - cx.opos);
            if n == 0 {
                self.state = State::Stored {
                    remaining: remaining as u16,
                };
                return starve(eoi).map(Some);
            }
            let src = &cx.input[cx.pos..cx.pos + n];
            cx.out[cx.opos..cx.opos + n].copy_from_slice(src);
            self.window_write(src);
            cx.pos += n;
            cx.opos += n;
            remaining -= n;
        }
        self.end_block();
        Ok(None)
    }

    /// Read the literal/length and distance code lengths of a dynamic block, then build the
    /// tables. `Some(status)` = return to the caller.
    fn dyn_lens(
        &mut self,
        cx: &mut Cx<'_>,
        i: u16,
        eoi: bool,
    ) -> Result<Option<Status>, InflateError> {
        let total = usize::from(self.hlit + self.hdist);
        let mut i = usize::from(i);
        while i < total {
            let (sym, len) = match self.tables.clen.decode(self.bitbuf, self.bitcnt) {
                Decoded::Sym(s, l) => (s, l),
                Decoded::NeedMore => {
                    if !self.pull(cx) {
                        self.state = State::DynLens { i: i as u16 };
                        return starve(eoi).map(Some);
                    }
                    continue;
                }
                Decoded::Invalid => return Err(InflateError::BadCodeLengths),
            };
            let extra = match sym {
                0..=15 => 0,
                16 => 2,
                17 => 3,
                18 => 7,
                _ => return Err(InflateError::BadCodeLengths),
            };
            if len + extra > self.bitcnt {
                if !self.pull(cx) {
                    self.state = State::DynLens { i: i as u16 };
                    return starve(eoi).map(Some);
                }
                continue;
            }
            self.drop_bits(len);
            let x = self.take(extra) as usize;
            let (value, count) = match sym {
                0..=15 => (sym as u8, 1),
                16 => match i.checked_sub(1).and_then(|p| self.tables.lengths.get(p)) {
                    Some(&prev) => (prev, 3 + x),
                    None => return Err(InflateError::BadCodeLengths),
                },
                17 => (0, 3 + x),
                _ => (0, 11 + x),
            };
            if i + count > total {
                return Err(InflateError::BadCodeLengths);
            }
            match self.tables.lengths.get_mut(i..i + count) {
                Some(dst) => dst.fill(value),
                None => return Err(InflateError::BadCodeLengths),
            }
            i += count;
        }

        let hlit = usize::from(self.hlit);
        let t = &mut *self.tables;
        let (lit_lengths, rest) = t.lengths.split_at(hlit.min(t.lengths.len()));
        let dist_lengths = rest.get(..total - hlit).unwrap_or(&[]);
        if lit_lengths.get(256).copied().unwrap_or(0) == 0 {
            return Err(InflateError::BadCodeLengths); // no end-of-block code
        }
        t.lit
            .build(lit_lengths, Kind::LitLen)
            .map_err(|()| InflateError::BadCodeLengths)?;
        t.dist
            .build(dist_lengths, Kind::Distance)
            .map_err(|()| InflateError::BadCodeLengths)?;
        self.fixed_loaded = false;
        self.state = State::Codes;
        Ok(None)
    }

    /// Decode literal/length symbols of the current block.
    fn codes(&mut self, cx: &mut Cx<'_>) -> Result<CodesExit, InflateError> {
        let t = &mut *self.tables;
        let input = cx.input;
        let out = &mut *cx.out;
        let mut pos = cx.pos;
        let mut opos = cx.opos;
        let mut bitbuf = self.bitbuf;
        let mut bitcnt = self.bitcnt;
        let mut wpos = self.wpos;
        let mut decoded = self.decoded;
        let mut pending = 0usize;

        let result = loop {
            // Fast path: enough input to top the bit buffer up to 57+ bits (one whole symbol
            // needs at most 48) and room for the longest match.
            let fast = input.len() - pos >= 8 && out.len() - opos >= MAX_MATCH;
            if fast && bitcnt <= 56 {
                // Branch-free refill: add 8 bytes, keep the whole ones (57..=63 bits after).
                let mut word = [0u8; 8];
                word.copy_from_slice(&input[pos..pos + 8]);
                bitbuf |= u64::from_le_bytes(word) << bitcnt;
                let whole = (63 - bitcnt) >> 3;
                pos += whole as usize;
                bitcnt += whole << 3;
                bitbuf &= low_mask(bitcnt);
            }
            let (sym, used) = match decode_sym(&t.lit, &t.dist, bitbuf, bitcnt) {
                Ok(Some(s)) => s,
                Ok(None) => {
                    if bitcnt > 56 {
                        // Unreachable: every symbol fits in 48 bits.
                        break Err(InflateError::BadSymbol);
                    }
                    match input.get(pos) {
                        Some(&b) => {
                            bitbuf |= u64::from(b) << bitcnt;
                            pos += 1;
                            bitcnt += 8;
                            continue;
                        }
                        None => break Ok(CodesExit::Starved),
                    }
                }
                Err(e) => break Err(e),
            };
            bitbuf >>= used;
            bitcnt -= used;
            match sym {
                Sym::Lit(b) => {
                    t.window[wpos] = b;
                    wpos = (wpos + 1) & WMASK;
                    decoded += 1;
                    match out.get_mut(opos) {
                        Some(o) => {
                            *o = b;
                            opos += 1;
                        }
                        None => {
                            pending = 1;
                            break Ok(CodesExit::OutputFull);
                        }
                    }
                }
                Sym::Match { len, dist } => {
                    if dist as u64 > decoded {
                        break Err(InflateError::BadDistance);
                    }
                    decoded += len as u64;
                    let room = out.len() - opos >= len;
                    if let (true, Some(dst)) =
                        (len <= SHORT_MATCH && room, out.get_mut(opos..opos + len))
                    {
                        // Short match with room: one pass writes window and output.
                        let mut s = (wpos + WINDOW - dist) & WMASK;
                        for o in dst {
                            let b = t.window[s];
                            t.window[wpos] = b;
                            *o = b;
                            s = (s + 1) & WMASK;
                            wpos = (wpos + 1) & WMASK;
                        }
                        opos += len;
                        continue;
                    }
                    let start = wpos;
                    copy_match(&mut t.window, wpos, len, dist);
                    wpos = (wpos + len) & WMASK;
                    let n = len.min(out.len() - opos);
                    copy_from_window(&t.window, start, &mut out[opos..opos + n]);
                    opos += n;
                    if n < len {
                        pending = len - n;
                        break Ok(CodesExit::OutputFull);
                    }
                }
                Sym::End => break Ok(CodesExit::EndOfBlock),
            }
        };

        cx.pos = pos;
        cx.opos = opos;
        self.bitbuf = bitbuf;
        self.bitcnt = bitcnt;
        self.wpos = wpos;
        self.decoded = decoded;
        self.pending = pending;
        result
    }

    fn end_block(&mut self) {
        if !self.last_block {
            self.state = State::BlockHeader;
            return;
        }
        self.align();
        self.state = match self.format {
            Format::RawDeflate => State::Done,
            Format::Zlib | Format::Gzip => State::TrailerCheck,
        };
    }

    fn load_fixed(&mut self) {
        let mut lengths = [0u8; 288];
        lengths[..144].fill(8);
        lengths[144..256].fill(9);
        lengths[256..280].fill(7);
        lengths[280..].fill(8);
        let t = &mut *self.tables;
        // Both fixed codes are complete, so building cannot fail.
        let lit_ok = t.lit.build(&lengths, Kind::LitLen).is_ok();
        let dist_ok = t.dist.build(&[5; 32], Kind::Distance).is_ok();
        self.fixed_loaded = lit_ok && dist_ok;
    }

    /// Copy pending window bytes to the caller's output.
    fn flush_pending(&mut self, cx: &mut Cx<'_>) {
        let n = self.pending.min(cx.out.len() - cx.opos);
        let start = self.wpos.wrapping_sub(self.pending) & WMASK;
        copy_from_window(
            &self.tables.window,
            start,
            &mut cx.out[cx.opos..cx.opos + n],
        );
        cx.opos += n;
        self.pending -= n;
    }

    /// Append bytes to the window (only the last 32 KiB matter).
    fn window_write(&mut self, bytes: &[u8]) {
        self.decoded += bytes.len() as u64;
        let tail = &bytes[bytes.len().saturating_sub(WINDOW)..];
        let first = tail.len().min(WINDOW - self.wpos);
        let (a, b) = tail.split_at(first);
        self.tables.window[self.wpos..self.wpos + first].copy_from_slice(a);
        self.tables.window[..b.len()].copy_from_slice(b);
        self.wpos = (self.wpos + tail.len()) & WMASK;
    }

    /// Fold this call's new output into the running checksum.
    fn sync_check(&mut self, cx: &mut Cx<'_>) {
        let data = &cx.out[cx.ck_mark..cx.opos];
        self.check = match self.format {
            Format::Gzip => crc32(self.check, data),
            Format::Zlib => adler32(self.check, data),
            Format::RawDeflate => self.check,
        };
        cx.ck_mark = cx.opos;
    }

    /// Give whole bytes of the bit buffer back to the caller's input, so that `consumed`
    /// stops at the last byte actually needed.
    fn unread(&mut self, cx: &mut Cx<'_>) {
        let n = (self.bitcnt / 8).min(u32::try_from(cx.pos).unwrap_or(u32::MAX));
        cx.pos -= n as usize;
        self.bitcnt -= 8 * n;
        self.bitbuf &= low_mask(self.bitcnt);
    }

    /// Ensure at least `n` (≤ 57) bits are buffered, reading input lazily. `false` = input
    /// exhausted first.
    fn need(&mut self, cx: &mut Cx<'_>, n: u32) -> bool {
        while self.bitcnt < n {
            if !self.pull(cx) {
                return false;
            }
        }
        true
    }

    /// Move one input byte into the bit buffer.
    fn pull(&mut self, cx: &mut Cx<'_>) -> bool {
        if self.bitcnt > 56 {
            return false;
        }
        match cx.input.get(cx.pos) {
            Some(&b) => {
                self.bitbuf |= u64::from(b) << self.bitcnt;
                self.bitcnt += 8;
                cx.pos += 1;
                true
            }
            None => false,
        }
    }

    /// Remove and return the low `n` (≤ 32) buffered bits; the caller checked availability.
    fn take(&mut self, n: u32) -> u32 {
        let v = (self.bitbuf & low_mask(n)) as u32;
        self.drop_bits(n);
        v
    }

    fn drop_bits(&mut self, n: u32) {
        let n = n.min(self.bitcnt);
        self.bitbuf = self.bitbuf.checked_shr(n).unwrap_or(0);
        self.bitcnt -= n;
    }

    /// Skip to the next byte boundary.
    fn align(&mut self) {
        self.drop_bits(self.bitcnt % 8);
    }
}

/// Input ran out: `NeedsInput`, or `UnexpectedEof` if the caller has no more.
fn starve(eoi: bool) -> Result<Status, InflateError> {
    if eoi {
        Err(InflateError::UnexpectedEof)
    } else {
        Ok(Status::NeedsInput)
    }
}

/// gzip header stages, in header order.
const GZ_DONE_FIXED: u8 = 0;
const GZ_DONE_EXTRA: u8 = 1;
const GZ_DONE_NAME: u8 = 2;
const GZ_DONE_COMMENT: u8 = 3;

/// Next gzip header state once stage `done` is finished.
fn gzip_after(flags: u8, done: u8) -> State {
    if done < GZ_DONE_EXTRA && flags & GZ_FEXTRA != 0 {
        State::GzipXlen { flags }
    } else if done < GZ_DONE_NAME && flags & GZ_FNAME != 0 {
        State::GzipName { flags, seen: 0 }
    } else if done < GZ_DONE_COMMENT && flags & GZ_FCOMMENT != 0 {
        State::GzipComment { flags, seen: 0 }
    } else if flags & GZ_FHCRC != 0 {
        State::GzipHcrc
    } else {
        State::BlockHeader
    }
}

const fn low_mask(n: u32) -> u64 {
    if n >= 64 { u64::MAX } else { (1u64 << n) - 1 }
}

/// Decode one complete symbol (literal, end of block, or length + distance) from the low
/// `avail` bits. `Ok(None)` = more bits needed; nothing is consumed in that case.
#[inline(always)]
fn decode_sym(
    lit: &Huffman,
    dist: &Huffman,
    bits: u64,
    avail: u32,
) -> Result<Option<(Sym, u32)>, InflateError> {
    let (s, mut used) = match lit.decode(bits, avail) {
        Decoded::Sym(s, l) => (s, l),
        Decoded::NeedMore => return Ok(None),
        Decoded::Invalid => return Err(InflateError::BadSymbol),
    };
    if s < 256 {
        return Ok(Some((Sym::Lit(s as u8), used)));
    }
    if s == 256 {
        return Ok(Some((Sym::End, used)));
    }
    let Some(&(base, extra)) = LEN_CODES.get(usize::from(s - 257)) else {
        return Err(InflateError::BadSymbol); // 286, 287
    };
    if used + extra > avail {
        return Ok(None);
    }
    let len = usize::from(base) + ((bits >> used) & low_mask(extra)) as usize;
    used += extra;

    let (ds, dl) = match dist.decode(bits >> used, avail - used) {
        Decoded::Sym(s, l) => (s, l),
        Decoded::NeedMore => return Ok(None),
        Decoded::Invalid => return Err(InflateError::BadSymbol),
    };
    used += dl;
    let Some(&(dbase, dextra)) = DIST_CODES.get(usize::from(ds)) else {
        return Err(InflateError::BadSymbol); // 30, 31
    };
    if used + dextra > avail {
        return Ok(None);
    }
    let d = usize::from(dbase) + ((bits >> used) & low_mask(dextra)) as usize;
    used += dextra;
    Ok(Some((Sym::Match { len, dist: d }, used)))
}

/// Append `len` bytes copied from `dist` back to the window at `wpos`.
#[inline(always)]
fn copy_match(win: &mut [u8; WINDOW], wpos: usize, len: usize, dist: usize) {
    let src = (wpos + WINDOW - dist) & WMASK;
    if dist >= len && src + len <= WINDOW && wpos + len <= WINDOW {
        win.copy_within(src..src + len, wpos);
        return;
    }
    let mut s = src;
    let mut d = wpos;
    for _ in 0..len {
        win[d] = win[s];
        s = (s + 1) & WMASK;
        d = (d + 1) & WMASK;
    }
}

/// Fill `out` from the window ring starting at `start`.
#[inline(always)]
fn copy_from_window(win: &[u8; WINDOW], start: usize, out: &mut [u8]) {
    let n = out.len().min(WINDOW);
    let first = n.min(WINDOW - start);
    let (a, b) = out.split_at_mut(first);
    a.copy_from_slice(&win[start..start + first]);
    let rest = n - first;
    if let (Some(dst), Some(src)) = (b.get_mut(..rest), win.get(..rest)) {
        dst.copy_from_slice(src);
    }
}
