//! HPACK header compression (RFC 7541).
//!
//! The [`Decoder`] keeps the dynamic table the peer's encoder drives and
//! enforces hard limits while it decodes: the header list size (RFC 7541
//! §4.1 accounting, 32 bytes of overhead per field), the number of fields,
//! the dynamic table size we allow, and integer and string lengths. Decoded
//! size is checked before anything is copied, so a block of one-byte
//! references to a large table entry cannot make us allocate more than the
//! limit.
//!
//! The [`Encoder`] never inserts into the dynamic table: it emits static
//! table references and literals (Huffman-coded when shorter), so the peer's
//! table size setting never matters and no encoder state can go out of sync.

mod huffman_table;

use std::sync::OnceLock;

use huffman_table::CODES;

/// The HPACK static table (RFC 7541 Appendix A), 1-based in the protocol.
pub const STATIC_TABLE: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

/// Per-entry overhead in table and header list size accounting.
const ENTRY_OVERHEAD: usize = 32;

/// Why a header block could not be decoded. Every variant is a
/// `COMPRESSION_ERROR` for the connection (RFC 7541 §2.3.3, RFC 9113
/// §4.3), except [`HpackError::ListTooLarge`], after which the table is
/// still in sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HpackError {
    /// The block ended inside a representation.
    Truncated,
    /// An integer is longer than any we accept.
    IntegerOverflow,
    /// Index 0, or an index past the end of the tables.
    BadIndex,
    /// Invalid Huffman data (EOS symbol, or bad padding).
    BadHuffman,
    /// A dynamic table size update above the allowed maximum, or one that
    /// is not at the start of the block.
    BadTableSizeUpdate,
    /// A string longer than the header list limit allows.
    StringTooLong,
    /// The decoded header list exceeds the size or field-count limit. The
    /// whole block was still processed, so the dynamic table is in sync.
    ListTooLarge,
}

/// Decoder limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecoderLimits {
    /// The dynamic table size we allow the peer's encoder to use (our
    /// `SETTINGS_HEADER_TABLE_SIZE`).
    pub max_table_size: usize,
    /// Maximum decoded header list size, RFC 7541 §4.1 accounting (our
    /// `SETTINGS_MAX_HEADER_LIST_SIZE`).
    pub max_list_size: usize,
    /// Maximum number of fields in one block.
    pub max_fields: usize,
}

impl Default for DecoderLimits {
    fn default() -> Self {
        DecoderLimits {
            max_table_size: 4096,
            max_list_size: 64 * 1024,
            max_fields: 128,
        }
    }
}

/// The HPACK dynamic table: newest entry first.
#[derive(Debug, Default)]
struct DynamicTable {
    entries: std::collections::VecDeque<(Vec<u8>, Vec<u8>)>,
    size: usize,
    max_size: usize,
}

impl DynamicTable {
    fn evict_to(&mut self, limit: usize) {
        while self.size > limit {
            let Some((n, v)) = self.entries.pop_back() else {
                break;
            };
            self.size -= n.len() + v.len() + ENTRY_OVERHEAD;
        }
    }

    fn set_max(&mut self, max: usize) {
        self.max_size = max;
        self.evict_to(max);
    }

    fn insert(&mut self, name: Vec<u8>, value: Vec<u8>) {
        let size = name.len() + value.len() + ENTRY_OVERHEAD;
        if size > self.max_size {
            // RFC 7541 §4.4: an entry larger than the table empties it.
            self.entries.clear();
            self.size = 0;
            return;
        }
        self.evict_to(self.max_size - size);
        self.size += size;
        self.entries.push_front((name, value));
    }
}

/// A decoded field: name and value as raw bytes.
pub type Field = (Vec<u8>, Vec<u8>);

/// HPACK decoder state for one connection direction.
#[derive(Debug)]
pub struct Decoder {
    table: DynamicTable,
    limits: DecoderLimits,
}

/// A field as referenced inside a block, before copying.
enum Source<'a> {
    Bytes(&'a [u8]),
    Owned(Vec<u8>),
}

impl Source<'_> {
    fn len(&self) -> usize {
        match self {
            Source::Bytes(b) => b.len(),
            Source::Owned(v) => v.len(),
        }
    }
    fn into_vec(self) -> Vec<u8> {
        match self {
            Source::Bytes(b) => b.to_vec(),
            Source::Owned(v) => v,
        }
    }
}

impl Decoder {
    /// A decoder with an empty table.
    pub fn new(limits: DecoderLimits) -> Decoder {
        Decoder {
            table: DynamicTable {
                max_size: limits.max_table_size,
                ..DynamicTable::default()
            },
            limits,
        }
    }

    /// Current dynamic table size (RFC 7541 §4.1).
    pub fn table_size(&self) -> usize {
        self.table.size
    }

    /// Decode one complete header block into `out` (cleared first).
    ///
    /// On [`HpackError::ListTooLarge`] the block has been fully processed
    /// (the table is in sync) and `out` holds only the fields that fitted.
    /// Any other error leaves the table in an unknown state: the connection
    /// must be closed.
    pub fn decode(&mut self, block: &[u8], out: &mut Vec<Field>) -> Result<(), HpackError> {
        out.clear();
        let mut list_size = 0usize;
        let mut too_large = false;
        let mut pos = 0usize;
        let mut fields_seen = false;
        while pos < block.len() {
            let b = block[pos];
            if b & 0x80 != 0 {
                // Indexed field (§6.1).
                let idx = decode_int(block, &mut pos, 7)?;
                let (name, value) = self.lookup(idx)?;
                fields_seen = true;
                let add = name.len() + value.len() + ENTRY_OVERHEAD;
                if self.account(&mut list_size, add, out.len(), &mut too_large) {
                    out.push((name.to_vec(), value.to_vec()));
                }
            } else if b & 0xe0 == 0x20 {
                // Dynamic table size update (§6.3): only before the first field.
                if fields_seen {
                    return Err(HpackError::BadTableSizeUpdate);
                }
                let size = decode_int(block, &mut pos, 5)?;
                if size > self.limits.max_table_size {
                    return Err(HpackError::BadTableSizeUpdate);
                }
                self.table.set_max(size);
            } else {
                // Literal (§6.2): with incremental indexing (01), without
                // indexing (0000) or never indexed (0001).
                let (prefix, index) = if b & 0xc0 == 0x40 {
                    (6, true)
                } else {
                    (4, false)
                };
                let name_idx = decode_int(block, &mut pos, prefix)?;
                fields_seen = true;
                let name = if name_idx == 0 {
                    self.read_string(block, &mut pos)?
                } else {
                    Source::Owned(self.lookup(name_idx)?.0.to_vec())
                };
                let value = self.read_string(block, &mut pos)?;
                let add = name.len() + value.len() + ENTRY_OVERHEAD;
                let keep = self.account(&mut list_size, add, out.len(), &mut too_large);
                match (index, keep) {
                    (true, true) => {
                        let (n, v) = (name.into_vec(), value.into_vec());
                        out.push((n.clone(), v.clone()));
                        self.table.insert(n, v);
                    }
                    (true, false) => self.table.insert(name.into_vec(), value.into_vec()),
                    (false, true) => out.push((name.into_vec(), value.into_vec())),
                    (false, false) => {}
                }
            }
        }
        if too_large {
            return Err(HpackError::ListTooLarge);
        }
        Ok(())
    }

    /// Add `add` to the list size; whether the field is kept.
    fn account(&self, size: &mut usize, add: usize, count: usize, over: &mut bool) -> bool {
        *size = size.saturating_add(add);
        if *size > self.limits.max_list_size || count >= self.limits.max_fields {
            *over = true;
        }
        !*over
    }

    fn lookup(&self, idx: usize) -> Result<(&[u8], &[u8]), HpackError> {
        match idx {
            0 => Err(HpackError::BadIndex),
            1..=61 => {
                let (n, v) = STATIC_TABLE[idx - 1];
                Ok((n.as_bytes(), v.as_bytes()))
            }
            _ => self
                .table
                .entries
                .get(idx - 62)
                .map(|(n, v)| (n.as_slice(), v.as_slice()))
                .ok_or(HpackError::BadIndex),
        }
    }

    fn read_string<'a>(&self, block: &'a [u8], pos: &mut usize) -> Result<Source<'a>, HpackError> {
        let huffman = *block.get(*pos).ok_or(HpackError::Truncated)? & 0x80 != 0;
        let len = decode_int(block, pos, 7)?;
        // A string can never be useful past the list limit; refuse before
        // decoding (Huffman output is at most 8/5 of its input).
        if len > self.limits.max_list_size {
            return Err(HpackError::StringTooLong);
        }
        let end = pos.checked_add(len).ok_or(HpackError::Truncated)?;
        let raw = block.get(*pos..end).ok_or(HpackError::Truncated)?;
        *pos = end;
        if huffman {
            let mut out = Vec::with_capacity(len * 8 / 5 + 1);
            huffman_decode(raw, &mut out)?;
            Ok(Source::Owned(out))
        } else {
            Ok(Source::Bytes(raw))
        }
    }
}

/// Decode an HPACK integer with an `n`-bit prefix at `block[*pos]`.
/// Values past 2^28 are refused (no legitimate length or index is that big).
fn decode_int(block: &[u8], pos: &mut usize, n: u8) -> Result<usize, HpackError> {
    let max_prefix = (1usize << n) - 1;
    let first = *block.get(*pos).ok_or(HpackError::Truncated)?;
    *pos += 1;
    let mut value = usize::from(first) & max_prefix;
    if value < max_prefix {
        return Ok(value);
    }
    let mut shift = 0u32;
    loop {
        let b = *block.get(*pos).ok_or(HpackError::Truncated)?;
        *pos += 1;
        if shift > 21 {
            return Err(HpackError::IntegerOverflow);
        }
        value += usize::from(b & 0x7f) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            break;
        }
    }
    if value > 1 << 28 {
        return Err(HpackError::IntegerOverflow);
    }
    Ok(value)
}

/// Encode an integer with an `n`-bit prefix; `first` holds the flag bits.
fn encode_int(out: &mut Vec<u8>, first: u8, n: u8, mut value: usize) {
    let max_prefix = (1usize << n) - 1;
    if value < max_prefix {
        out.push(first | value as u8);
        return;
    }
    out.push(first | max_prefix as u8);
    value -= max_prefix;
    while value >= 0x80 {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

// ---------------------------------------------------------------------------
// Huffman

/// Binary decoding tree built from [`CODES`]: node `i` has children
/// `tree[i][bit]`; a child value with the top bit set is a leaf holding a
/// symbol, `0` means no child.
fn tree() -> &'static [[u16; 2]] {
    static TREE: OnceLock<Vec<[u16; 2]>> = OnceLock::new();
    TREE.get_or_init(|| {
        const LEAF: u16 = 0x8000;
        let mut t: Vec<[u16; 2]> = vec![[0, 0]];
        for (sym, &(code, len)) in CODES.iter().enumerate() {
            let mut node = 0usize;
            for i in (0..len).rev() {
                let bit = ((code >> i) & 1) as usize;
                if i == 0 {
                    t[node][bit] = LEAF | sym as u16;
                } else {
                    if t[node][bit] == 0 {
                        t.push([0, 0]);
                        t[node][bit] = (t.len() - 1) as u16;
                    }
                    node = usize::from(t[node][bit]);
                }
            }
        }
        t
    })
}

/// Decode Huffman-coded `input`, appending to `out` (RFC 7541 §5.2).
pub fn huffman_decode(input: &[u8], out: &mut Vec<u8>) -> Result<(), HpackError> {
    let t = tree();
    let mut node = 0usize;
    // Bits read since the last complete symbol, and whether all were 1.
    let mut depth = 0u32;
    let mut all_ones = true;
    for &byte in input {
        for i in (0..8).rev() {
            let bit = usize::from((byte >> i) & 1);
            depth += 1;
            all_ones &= bit == 1;
            let next = t[node][bit];
            if next & 0x8000 != 0 {
                let sym = next & 0x7fff;
                if sym == 256 {
                    return Err(HpackError::BadHuffman);
                }
                out.push(sym as u8);
                node = 0;
                depth = 0;
                all_ones = true;
            } else if next == 0 {
                return Err(HpackError::BadHuffman);
            } else {
                node = usize::from(next);
            }
        }
    }
    // Padding: fewer than 8 bits, all ones (an EOS prefix).
    if depth > 7 || !all_ones {
        return Err(HpackError::BadHuffman);
    }
    Ok(())
}

/// Length in bytes of `input` once Huffman-coded.
fn huffman_len(input: &[u8]) -> usize {
    let bits: usize = input
        .iter()
        .map(|&b| usize::from(CODES[b as usize].1))
        .sum();
    bits.div_ceil(8)
}

/// Huffman-code `input`, appending to `out`.
pub fn huffman_encode(input: &[u8], out: &mut Vec<u8>) {
    let mut acc: u64 = 0;
    let mut bits: u32 = 0;
    for &b in input {
        let (code, len) = CODES[b as usize];
        acc = (acc << len) | u64::from(code);
        bits += u32::from(len);
        while bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
        acc &= (1u64 << bits) - 1;
    }
    if bits > 0 {
        let pad = 8 - bits;
        out.push(((acc << pad) | ((1u64 << pad) - 1)) as u8);
    }
}

// ---------------------------------------------------------------------------
// Encoder

/// Stateless HPACK encoder (see the module documentation).
#[derive(Clone, Copy, Debug, Default)]
pub struct Encoder;

/// Fields whose values must never be indexed by intermediaries (RFC 7541 §7.1.3).
fn is_sensitive(name: &str) -> bool {
    matches!(name, "authorization" | "cookie" | "proxy-authorization")
}

fn encode_string(out: &mut Vec<u8>, s: &[u8]) {
    let hl = huffman_len(s);
    if hl < s.len() {
        encode_int(out, 0x80, 7, hl);
        huffman_encode(s, out);
    } else {
        encode_int(out, 0, 7, s.len());
        out.extend_from_slice(s);
    }
}

impl Encoder {
    /// Append the representation of one field. `name` must be lowercase.
    pub fn encode_field(&self, out: &mut Vec<u8>, name: &str, value: &str) {
        let mut name_idx = 0;
        for (i, (n, v)) in STATIC_TABLE.iter().enumerate() {
            if *n == name {
                if *v == value && !value.is_empty() {
                    encode_int(out, 0x80, 7, i + 1);
                    return;
                }
                if name_idx == 0 {
                    name_idx = i + 1;
                }
            }
        }
        // Literal without indexing (0000) or never indexed (0001).
        let flags = if is_sensitive(name) { 0x10 } else { 0x00 };
        encode_int(out, flags, 4, name_idx);
        if name_idx == 0 {
            encode_string(out, name.as_bytes());
        }
        encode_string(out, value.as_bytes());
    }

    /// Encode a whole list of fields into a new block.
    pub fn encode<'a>(&self, fields: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<u8> {
        let mut out = Vec::new();
        for (n, v) in fields {
            self.encode_field(&mut out, n, v);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn fields(f: &[Field]) -> Vec<(String, String)> {
        f.iter()
            .map(|(n, v)| {
                (
                    String::from_utf8(n.clone()).unwrap(),
                    String::from_utf8(v.clone()).unwrap(),
                )
            })
            .collect()
    }

    fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn integers_rfc7541_c1() {
        let mut out = Vec::new();
        encode_int(&mut out, 0, 5, 10);
        assert_eq!(out, [0x0a]);
        out.clear();
        encode_int(&mut out, 0, 5, 1337);
        assert_eq!(out, [0x1f, 0x9a, 0x0a]);
        out.clear();
        encode_int(&mut out, 0, 8, 42);
        assert_eq!(out, [0x2a]);
        let mut pos = 0;
        assert_eq!(decode_int(&[0x1f, 0x9a, 0x0a], &mut pos, 5), Ok(1337));
        assert_eq!(pos, 3);
        let mut pos = 0;
        assert_eq!(
            decode_int(&[0x1f, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01], &mut pos, 5),
            Err(HpackError::IntegerOverflow)
        );
        let mut pos = 0;
        assert_eq!(
            decode_int(&[0x1f, 0x80], &mut pos, 5),
            Err(HpackError::Truncated)
        );
    }

    /// RFC 7541 C.3: requests without Huffman coding, one decoder.
    #[test]
    fn rfc7541_c3() {
        let mut d = Decoder::new(DecoderLimits::default());
        let mut out = Vec::new();
        d.decode(&hex("828684410f7777772e6578616d706c652e636f6d"), &mut out)
            .unwrap();
        assert_eq!(
            fields(&out),
            pairs(&[
                (":method", "GET"),
                (":scheme", "http"),
                (":path", "/"),
                (":authority", "www.example.com")
            ])
        );
        assert_eq!(d.table_size(), 57);
        d.decode(&hex("828684be58086e6f2d6361636865"), &mut out)
            .unwrap();
        assert_eq!(out[4], (b"cache-control".to_vec(), b"no-cache".to_vec()));
        assert_eq!(d.table_size(), 110);
        d.decode(
            &hex("828785bf400a637573746f6d2d6b65790c637573746f6d2d76616c7565"),
            &mut out,
        )
        .unwrap();
        assert_eq!(
            fields(&out),
            pairs(&[
                (":method", "GET"),
                (":scheme", "https"),
                (":path", "/index.html"),
                (":authority", "www.example.com"),
                ("custom-key", "custom-value")
            ])
        );
        assert_eq!(d.table_size(), 164);
    }

    /// RFC 7541 C.4: the same requests with Huffman coding.
    #[test]
    fn rfc7541_c4() {
        let mut d = Decoder::new(DecoderLimits::default());
        let mut out = Vec::new();
        d.decode(&hex("828684418cf1e3c2e5f23a6ba0ab90f4ff"), &mut out)
            .unwrap();
        assert_eq!(out[3].1, b"www.example.com");
        d.decode(&hex("828684be5886a8eb10649cbf"), &mut out)
            .unwrap();
        assert_eq!(out[4].1, b"no-cache");
        d.decode(
            &hex("828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf"),
            &mut out,
        )
        .unwrap();
        assert_eq!(out[4], (b"custom-key".to_vec(), b"custom-value".to_vec()));
        assert_eq!(d.table_size(), 164);
    }

    /// RFC 7541 C.6: responses with Huffman coding and eviction (table 256).
    #[test]
    fn rfc7541_c6() {
        let mut d = Decoder::new(DecoderLimits {
            max_table_size: 256,
            ..DecoderLimits::default()
        });
        let mut out = Vec::new();
        d.decode(
            &hex(
                "488264025885aec3771a4b6196d07abe941054d444a8200595040b8166e082a62d1bff6e919d29ad171863c78f0b97c8e9ae82ae43d3",
            ),
            &mut out,
        )
        .unwrap();
        assert_eq!(
            fields(&out),
            pairs(&[
                (":status", "302"),
                ("cache-control", "private"),
                ("date", "Mon, 21 Oct 2013 20:13:21 GMT"),
                ("location", "https://www.example.com")
            ])
        );
        assert_eq!(d.table_size(), 222);
        d.decode(&hex("4883640effc1c0bf"), &mut out).unwrap();
        assert_eq!(out[0].1, b"307");
        assert_eq!(d.table_size(), 222);
        d.decode(
            &hex(
                "88c16196d07abe941054d444a8200595040b8166e084a62d1bffc05a839bd9ab77ad94e7821dd7f2e6c7b335dfdfcd5b3960d5af27087f3672c1ab270fb5291f9587316065c003ed4ee5b1063d5007",
            ),
            &mut out,
        )
        .unwrap();
        assert_eq!(
            fields(&out),
            pairs(&[
                (":status", "200"),
                ("cache-control", "private"),
                ("date", "Mon, 21 Oct 2013 20:13:22 GMT"),
                ("location", "https://www.example.com"),
                ("content-encoding", "gzip"),
                (
                    "set-cookie",
                    "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1"
                )
            ])
        );
        assert_eq!(d.table_size(), 215);
    }

    #[test]
    fn huffman_round_trip_every_byte() {
        let all: Vec<u8> = (0..=255).collect();
        let mut enc = Vec::new();
        huffman_encode(&all, &mut enc);
        assert_eq!(enc.len(), huffman_len(&all));
        let mut dec = Vec::new();
        huffman_decode(&enc, &mut dec).unwrap();
        assert_eq!(dec, all);
        let mut enc = Vec::new();
        huffman_encode(b"www.example.com", &mut enc);
        assert_eq!(enc, hex("f1e3c2e5f23a6ba0ab90f4ff"));
    }

    #[test]
    fn huffman_rejects_bad_padding_and_eos() {
        let mut out = Vec::new();
        // 'a' is 00011 (5 bits); padding with zeros is invalid.
        assert_eq!(
            huffman_decode(&[0b0001_1000], &mut out),
            Err(HpackError::BadHuffman)
        );
        // Valid: 'a' then 111 padding.
        out.clear();
        huffman_decode(&[0b0001_1111], &mut out).unwrap();
        assert_eq!(out, b"a");
        // A whole byte of ones is padding longer than 7 bits.
        assert_eq!(
            huffman_decode(&[0b0001_1111, 0xff], &mut out),
            Err(HpackError::BadHuffman)
        );
        // EOS (30 ones) explicitly.
        assert_eq!(
            huffman_decode(&[0xff, 0xff, 0xff, 0xfc], &mut out),
            Err(HpackError::BadHuffman)
        );
    }

    #[test]
    fn bad_indices_and_size_updates() {
        let mut d = Decoder::new(DecoderLimits::default());
        let mut out = Vec::new();
        assert_eq!(d.decode(&[0x80], &mut out), Err(HpackError::BadIndex));
        assert_eq!(d.decode(&[0xbe], &mut out), Err(HpackError::BadIndex));
        // Size update above SETTINGS_HEADER_TABLE_SIZE.
        assert_eq!(
            d.decode(&[0x3f, 0xe2, 0x1f], &mut out),
            Err(HpackError::BadTableSizeUpdate)
        );
        // Size update after a field.
        assert_eq!(
            d.decode(&[0x82, 0x20], &mut out),
            Err(HpackError::BadTableSizeUpdate)
        );
        // Two updates at the start are fine.
        d.decode(&[0x20, 0x3f, 0xe1, 0x1f, 0x82], &mut out).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            d.decode(&[0x00, 0x05, b'a'], &mut out),
            Err(HpackError::Truncated)
        );
    }

    #[test]
    fn list_size_limit_keeps_table_in_sync() {
        let limits = DecoderLimits {
            max_list_size: 100,
            ..DecoderLimits::default()
        };
        let mut d = Decoder::new(limits);
        let mut out = Vec::new();
        // Insert "x-big: <60 bytes>" (97 bytes accounted) then reference it
        // twice: the second reference crosses the limit.
        let mut block = vec![0x40, 0x05];
        block.extend_from_slice(b"x-big");
        block.push(60);
        block.extend_from_slice(&[b'v'; 60]);
        block.extend_from_slice(&[0xbe, 0xbe]);
        assert_eq!(d.decode(&block, &mut out), Err(HpackError::ListTooLarge));
        assert_eq!(out.len(), 1);
        // The table still holds the entry: the next block can use it.
        let mut d2 = Decoder::new(DecoderLimits::default());
        d2.decode(&block, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(d.table_size(), d2.table_size());
    }

    #[test]
    fn field_count_limit() {
        let mut d = Decoder::new(DecoderLimits {
            max_fields: 3,
            ..DecoderLimits::default()
        });
        let mut out = Vec::new();
        assert_eq!(
            d.decode(&[0x82; 4], &mut out),
            Err(HpackError::ListTooLarge)
        );
        d.decode(&[0x82; 3], &mut out).unwrap();
    }

    #[test]
    fn encoder_round_trip() {
        let e = Encoder;
        let list = [
            (":method", "GET"),
            (":scheme", "https"),
            (":path", "/a/b?c=d"),
            (":authority", "example.com"),
            ("accept-encoding", "gzip, deflate, br"),
            ("cookie", "a=b"),
            ("x-custom", "\u{e9}t\u{e9}"),
            ("x-empty", ""),
        ];
        let block = e.encode(list.iter().copied());
        assert_eq!(block[0], 0x82, ":method GET is fully indexed");
        let mut d = Decoder::new(DecoderLimits::default());
        let mut out = Vec::new();
        d.decode(&block, &mut out).unwrap();
        assert_eq!(fields(&out), pairs(&list));
        assert_eq!(d.table_size(), 0, "the encoder never indexes");
        // The cookie is never-indexed (0001 prefix with name index 32).
        let mut one = Vec::new();
        e.encode_field(&mut one, "cookie", "a=b");
        assert_eq!(one[0], 0x1f);
    }

    #[test]
    fn table_eviction_and_oversized_entry() {
        let mut t = DynamicTable {
            max_size: 100,
            ..DynamicTable::default()
        };
        t.insert(b"a".to_vec(), vec![b'x'; 30]); // 63
        t.insert(b"b".to_vec(), vec![b'y'; 4]); // 37 -> 100
        assert_eq!(t.entries.len(), 2);
        t.insert(b"c".to_vec(), Vec::new()); // 33: evicts "a"
        assert_eq!(t.size, 70);
        t.insert(b"d".to_vec(), vec![0; 200]); // larger than the table
        assert_eq!((t.size, t.entries.len()), (0, 0));
    }
}
