//! Web font containers: WOFF 1.0 and WOFF 2.0 decoded to a plain sfnt (TrueType/OpenType)
//! file that [`super::Font::parse`] reads.
//!
//! - **WOFF 1.0** (W3C, 2012): each table zlib-compressed on its own (`resincore-inflate`).
//! - **WOFF 2.0** (W3C, 2024 edition): one brotli stream (`resincore-brotli`) holding all
//!   tables, with the `glyf`/`loca` transform (§5.1–5.3) and the `hmtx` transform (§5.4)
//!   reversed. Font collections (`ttcf` flavor) are rejected.
//! - **sfnt** (`0x00010000`, `true`, `OTTO`, `ttcf`): copied unchanged.
//!
//! Everything is bounded by `max_bytes`: the decompressed table data and the rebuilt sfnt never
//! pass it, and no buffer is sized from a length in the file before that length was checked
//! against it. Nothing here panics on hostile input (fuzz target `woff2`).

use super::FontError;

/// Container of a web font file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebFontFormat {
    /// A plain sfnt: TrueType, OpenType/CFF or a collection.
    Sfnt,
    /// WOFF 1.0.
    Woff,
    /// WOFF 2.0.
    Woff2,
}

/// The container of `bytes`, from its first four bytes.
pub fn sniff_web_font(bytes: &[u8]) -> Option<WebFontFormat> {
    match bytes.get(..4)? {
        b"wOFF" => Some(WebFontFormat::Woff),
        b"wOF2" => Some(WebFontFormat::Woff2),
        [0, 1, 0, 0] | b"true" | b"OTTO" | b"ttcf" => Some(WebFontFormat::Sfnt),
        _ => None,
    }
}

/// Decodes a web font file (WOFF, WOFF2 or sfnt) into sfnt bytes of at most `max_bytes`.
pub fn decode_web_font(bytes: &[u8], max_bytes: usize) -> Result<Vec<u8>, FontError> {
    match sniff_web_font(bytes) {
        Some(WebFontFormat::Sfnt) => {
            if bytes.len() > max_bytes {
                return Err(FontError::TooLarge);
            }
            Ok(bytes.to_vec())
        }
        Some(WebFontFormat::Woff) => decode_woff1(bytes, max_bytes),
        Some(WebFontFormat::Woff2) => decode_woff2(bytes, max_bytes),
        None => Err(FontError::Unsupported("not a font file")),
    }
}

const fn bad(what: &'static str) -> FontError {
    FontError::Malformed(what)
}

/// Most tables in a web font.
const MAX_TABLES: usize = 512;

/// A forward-only big-endian reader.
#[derive(Clone, Copy)]
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Cursor<'a> {
        Cursor { data, pos: 0 }
    }

    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], FontError> {
        let end = self.pos.checked_add(n).ok_or(bad(what))?;
        let s = self.data.get(self.pos..end).ok_or(bad(what))?;
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self, what: &'static str) -> Result<u8, FontError> {
        Ok(self.take(1, what)?[0])
    }

    fn u16(&mut self, what: &'static str) -> Result<u16, FontError> {
        let b = self.take(2, what)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn i16(&mut self, what: &'static str) -> Result<i16, FontError> {
        Ok(self.u16(what)? as i16)
    }

    fn u32(&mut self, what: &'static str) -> Result<u32, FontError> {
        let b = self.take(4, what)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// WOFF2 `UIntBase128`.
    fn base128(&mut self, what: &'static str) -> Result<u32, FontError> {
        let mut v: u32 = 0;
        for i in 0..5 {
            let b = self.u8(what)?;
            if i == 0 && b == 0x80 {
                return Err(bad(what)); // leading zeros
            }
            if v & 0xFE00_0000 != 0 {
                return Err(bad(what)); // overflow
            }
            v = (v << 7) | u32::from(b & 0x7F);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(bad(what))
    }

    /// WOFF2 `255UInt16`.
    fn u255(&mut self, what: &'static str) -> Result<u16, FontError> {
        Ok(match self.u8(what)? {
            253 => self.u16(what)?,
            255 => 253 + u16::from(self.u8(what)?),
            254 => 506 + u16::from(self.u8(what)?),
            c => u16::from(c),
        })
    }
}

/// One table of the rebuilt sfnt.
pub(crate) struct OutTable {
    pub(crate) tag: [u8; 4],
    pub(crate) data: Vec<u8>,
}

/// Writes an sfnt with `tables` (sorted by tag here), each 4-byte aligned, with checksums.
pub(crate) fn write_sfnt(
    flavor: u32,
    mut tables: Vec<OutTable>,
    max_bytes: usize,
) -> Result<Vec<u8>, FontError> {
    tables.sort_by_key(|a| a.tag);
    if tables.windows(2).any(|w| w[0].tag == w[1].tag) {
        return Err(bad("duplicate table"));
    }
    let n = tables.len();
    let mut size = 12 + 16 * n;
    for t in &tables {
        size = size
            .checked_add(t.data.len().div_ceil(4) * 4)
            .ok_or(FontError::TooLarge)?;
    }
    if size > max_bytes {
        return Err(FontError::TooLarge);
    }
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&flavor.to_be_bytes());
    let n16 = n as u16;
    let mut pow = 1u16;
    let mut log = 0u16;
    while pow.saturating_mul(2) <= n16 {
        pow *= 2;
        log += 1;
    }
    let search = pow.saturating_mul(16);
    out.extend_from_slice(&n16.to_be_bytes());
    out.extend_from_slice(&search.to_be_bytes());
    out.extend_from_slice(&log.to_be_bytes());
    out.extend_from_slice(&(n16.saturating_mul(16).saturating_sub(search)).to_be_bytes());
    let mut off = 12 + 16 * n;
    for t in &tables {
        out.extend_from_slice(&t.tag);
        out.extend_from_slice(&checksum(&t.data).to_be_bytes());
        out.extend_from_slice(&(off as u32).to_be_bytes());
        out.extend_from_slice(&(t.data.len() as u32).to_be_bytes());
        off += t.data.len().div_ceil(4) * 4;
    }
    for t in &tables {
        out.extend_from_slice(&t.data);
        out.resize(out.len().div_ceil(4) * 4, 0);
    }
    Ok(out)
}

fn checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    for c in data.chunks(4) {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        sum = sum.wrapping_add(u32::from_be_bytes(w));
    }
    sum
}

// ---------------------------------------------------------------------------------------------
// WOFF 1.0

fn decode_woff1(bytes: &[u8], max_bytes: usize) -> Result<Vec<u8>, FontError> {
    let mut c = Cursor::new(bytes);
    c.take(4, "woff header")?;
    let flavor = c.u32("woff header")?;
    let length = c.u32("woff header")? as usize;
    let num_tables = c.u16("woff header")? as usize;
    if c.u16("woff header")? != 0 || length != bytes.len() {
        return Err(bad("woff header"));
    }
    if num_tables == 0 || num_tables > MAX_TABLES {
        return Err(bad("woff table count"));
    }
    c.take(44 - 16, "woff header")?;
    let mut total = 0usize;
    let mut tables = Vec::with_capacity(num_tables);
    for _ in 0..num_tables {
        let tag: [u8; 4] = c
            .take(4, "woff directory")?
            .try_into()
            .map_err(|_| bad("woff tag"))?;
        let off = c.u32("woff directory")? as usize;
        let comp = c.u32("woff directory")? as usize;
        let orig = c.u32("woff directory")? as usize;
        c.u32("woff directory")?; // origChecksum: recomputed
        total = total.saturating_add(orig);
        if comp > orig || total > max_bytes {
            return Err(if total > max_bytes {
                FontError::TooLarge
            } else {
                bad("woff table length")
            });
        }
        let src = bytes
            .get(off..off.checked_add(comp).ok_or(bad("woff table"))?)
            .ok_or(bad("woff table"))?;
        let data = if comp == orig {
            src.to_vec()
        } else {
            inflate_zlib(src, orig)?
        };
        tables.push(OutTable { tag, data });
    }
    write_sfnt(flavor, tables, max_bytes)
}

/// Inflates a zlib stream that must decode to exactly `len` bytes.
fn inflate_zlib(src: &[u8], len: usize) -> Result<Vec<u8>, FontError> {
    use resincore_inflate::{Format, Inflater, Status};
    let mut out = vec![0u8; len];
    let mut inf = Inflater::new(Format::Zlib);
    let p = inf
        .inflate(src, &mut out, true)
        .map_err(|_| bad("woff zlib data"))?;
    if p.status != Status::Done || p.produced != len {
        return Err(bad("woff zlib length"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// WOFF 2.0

/// Known table tags of the WOFF2 table directory (§4.1, Table 2), by flag index.
const KNOWN_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm",
    b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
    b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC",
    b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty",
    b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
    b"Gloc", b"Feat", b"Sill",
];

struct Woff2Entry {
    pub(crate) tag: [u8; 4],
    /// Transform version (0..=3).
    transform: u8,
    orig_len: usize,
    /// Bytes of this table in the decompressed stream.
    stream_len: usize,
    stream_off: usize,
}

impl Woff2Entry {
    /// `glyf`/`loca` use transform 0 as "transformed" and 3 as "null"; other tables the
    /// reverse (only `hmtx` defines transform 1).
    fn transformed(&self) -> bool {
        match &self.tag {
            b"glyf" | b"loca" => self.transform == 0,
            _ => self.transform != 0,
        }
    }
}

fn decode_woff2(bytes: &[u8], max_bytes: usize) -> Result<Vec<u8>, FontError> {
    let mut c = Cursor::new(bytes);
    c.take(4, "woff2 header")?;
    let flavor = c.u32("woff2 header")?;
    let length = c.u32("woff2 header")? as usize;
    let num_tables = c.u16("woff2 header")? as usize;
    let reserved = c.u16("woff2 header")?;
    let _total_sfnt = c.u32("woff2 header")?;
    let compressed = c.u32("woff2 header")? as usize;
    if length != bytes.len() || reserved != 0 {
        return Err(bad("woff2 header"));
    }
    if flavor == u32::from_be_bytes(*b"ttcf") {
        return Err(FontError::Unsupported("woff2 font collection"));
    }
    if num_tables == 0 || num_tables > MAX_TABLES {
        return Err(bad("woff2 table count"));
    }
    c.take(48 - 24, "woff2 header")?;
    let mut entries = Vec::with_capacity(num_tables);
    let mut stream_total = 0usize;
    for _ in 0..num_tables {
        let flags = c.u8("woff2 directory")?;
        let tag = match flags & 0x3F {
            63 => c
                .take(4, "woff2 tag")?
                .try_into()
                .map_err(|_| bad("woff2 tag"))?,
            i => *KNOWN_TAGS[usize::from(i)],
        };
        let transform = flags >> 6;
        let orig_len = c.base128("woff2 origLength")? as usize;
        let mut e = Woff2Entry {
            tag,
            transform,
            orig_len,
            stream_len: orig_len,
            stream_off: 0,
        };
        if e.transformed() {
            match (&e.tag, e.transform) {
                (b"glyf" | b"loca", 0) | (b"hmtx", 1) => {}
                _ => return Err(FontError::Unsupported("woff2 table transform")),
            }
            e.stream_len = c.base128("woff2 transformLength")? as usize;
            if &e.tag == b"loca" && e.stream_len != 0 {
                return Err(bad("woff2 loca transform length"));
            }
        }
        e.stream_off = stream_total;
        stream_total = stream_total.saturating_add(e.stream_len);
        if stream_total > max_bytes || e.orig_len > max_bytes {
            return Err(FontError::TooLarge);
        }
        entries.push(e);
    }
    // glyf and loca are transformed together or not at all.
    let glyf = entries.iter().position(|e| &e.tag == b"glyf");
    let loca = entries.iter().position(|e| &e.tag == b"loca");
    match (glyf, loca) {
        (Some(g), Some(l)) if entries[g].transformed() != entries[l].transformed() => {
            return Err(bad("woff2 glyf/loca transform"));
        }
        (Some(g), None) if entries[g].transformed() => return Err(bad("woff2 loca missing")),
        (None, Some(l)) if entries[l].transformed() => return Err(bad("woff2 glyf missing")),
        _ => {}
    }
    let packed = c.take(compressed, "woff2 compressed data")?;
    let stream = resincore_brotli::decompress(packed, stream_total).map_err(|e| match e {
        resincore_brotli::BrotliError::OutputLimit => bad("woff2 decompressed size"),
        _ => bad("woff2 brotli data"),
    })?;
    if stream.len() != stream_total {
        return Err(bad("woff2 decompressed size"));
    }
    let slice = |e: &Woff2Entry| &stream[e.stream_off..e.stream_off + e.stream_len];

    let mut out: Vec<OutTable> = Vec::with_capacity(num_tables);
    let mut budget = max_bytes;
    // glyf/loca first: the hmtx transform needs the glyph bounding boxes.
    let mut x_mins: Option<Vec<i16>> = None;
    let mut loca_format = None;
    if let (Some(g), Some(l)) = (glyf, loca) {
        if entries[g].transformed() {
            let r = rebuild_glyf(slice(&entries[g]), budget)?;
            loca_format = Some(r.index_format);
            if r.loca.len() != entries[l].orig_len {
                return Err(bad("woff2 loca length"));
            }
            budget = budget.saturating_sub(r.glyf.len() + r.loca.len());
            x_mins = Some(r.x_mins);
            out.push(OutTable {
                tag: *b"glyf",
                data: r.glyf,
            });
            out.push(OutTable {
                tag: *b"loca",
                data: r.loca,
            });
        }
    }
    for e in &entries {
        if (&e.tag == b"glyf" || &e.tag == b"loca") && e.transformed() {
            continue;
        }
        let data = if &e.tag == b"hmtx" && e.transformed() {
            let x_mins = x_mins
                .as_deref()
                .ok_or(bad("woff2 hmtx transform without glyf"))?;
            rebuild_hmtx(slice(e), &entries, &stream, x_mins, e.orig_len)?
        } else {
            if e.stream_len != e.orig_len {
                return Err(bad("woff2 table length"));
            }
            slice(e).to_vec()
        };
        let mut data = data;
        if let (b"head", Some(f)) = (&e.tag, loca_format) {
            // `head.indexToLocFormat` must describe the rebuilt `loca`.
            if let Some(b) = data.get_mut(50..52) {
                b.copy_from_slice(&f.to_be_bytes());
            }
        }
        if data.len() > budget {
            return Err(FontError::TooLarge);
        }
        budget -= data.len();
        out.push(OutTable { tag: e.tag, data });
    }
    write_sfnt(flavor, out, max_bytes)
}

struct Glyf {
    /// 0 for short `loca` offsets, 1 for long ones.
    index_format: u16,
    glyf: Vec<u8>,
    loca: Vec<u8>,
    /// `xMin` of every glyph (0 for empty glyphs).
    x_mins: Vec<i16>,
}

/// Most points of one glyph.
const MAX_POINTS: usize = 65_535;

/// §5.1–5.3: rebuilds `glyf` and `loca` from the transformed `glyf` table.
fn rebuild_glyf(data: &[u8], max_bytes: usize) -> Result<Glyf, FontError> {
    let mut h = Cursor::new(data);
    h.u16("woff2 glyf header")?; // reserved
    let options = h.u16("woff2 glyf header")?;
    let num_glyphs = h.u16("woff2 glyf header")? as usize;
    let index_format = h.u16("woff2 glyf header")?;
    if index_format > 1 {
        return Err(bad("woff2 glyf indexFormat"));
    }
    let mut sizes = [0usize; 7];
    for s in &mut sizes {
        *s = h.u32("woff2 glyf header")? as usize;
    }
    let mut take = |n: usize| h.take(n, "woff2 glyf streams").map(Cursor::new);
    let mut n_contours = take(sizes[0])?;
    let mut n_points = take(sizes[1])?;
    let mut flags = take(sizes[2])?;
    let mut glyphs = take(sizes[3])?;
    let mut composites = take(sizes[4])?;
    let bbox_all = take(sizes[5])?;
    let mut instructions = take(sizes[6])?;
    let overlap = if options & 1 != 0 {
        Some(h.take(num_glyphs.div_ceil(8), "woff2 overlap bitmap")?)
    } else {
        None
    };
    let bitmap_len = num_glyphs.div_ceil(32) * 4;
    let mut bbox = bbox_all;
    let bbox_bitmap = bbox.take(bitmap_len, "woff2 bbox bitmap")?;
    let has_bbox = |i: usize| bbox_bitmap[i >> 3] & (0x80 >> (i & 7)) != 0;

    let mut glyf = Vec::new();
    let loca_entry = if index_format == 0 { 2 } else { 4 };
    let mut loca = Vec::with_capacity((num_glyphs + 1) * loca_entry);
    let mut x_mins = Vec::with_capacity(num_glyphs);
    let mut points: Vec<(i32, i32, bool)> = Vec::new();
    let mut ends: Vec<u16> = Vec::new();
    let push_loca = |loca: &mut Vec<u8>, off: usize| -> Result<(), FontError> {
        if index_format == 0 {
            if off % 2 != 0 || off / 2 > 0xFFFF {
                return Err(bad("woff2 short loca overflow"));
            }
            loca.extend_from_slice(&((off / 2) as u16).to_be_bytes());
        } else {
            let off = u32::try_from(off).map_err(|_| FontError::TooLarge)?;
            loca.extend_from_slice(&off.to_be_bytes());
        }
        Ok(())
    };
    for i in 0..num_glyphs {
        push_loca(&mut loca, glyf.len())?;
        let nc = n_contours.i16("woff2 nContour stream")?;
        if nc == 0 {
            if has_bbox(i) {
                return Err(bad("woff2 bbox on empty glyph"));
            }
            x_mins.push(0);
            continue;
        }
        let start = glyf.len();
        if nc > 0 {
            // Simple glyph.
            ends.clear();
            let mut total: usize = 0;
            for _ in 0..nc {
                let n = n_points.u255("woff2 nPoints stream")? as usize;
                total += n;
                if total > MAX_POINTS || total == 0 {
                    return Err(bad("woff2 glyph point count"));
                }
                ends.push((total - 1) as u16);
            }
            points.clear();
            let (mut x, mut y) = (0i32, 0i32);
            for _ in 0..total {
                let flag = flags.u8("woff2 flag stream")?;
                let (dx, dy) = triplet(flag, &mut glyphs)?;
                x += dx;
                y += dy;
                points.push((x, y, flag & 0x80 == 0));
            }
            let instr_len = glyphs.u255("woff2 glyph stream")? as usize;
            let instr = instructions.take(instr_len, "woff2 instruction stream")?;
            let (xmin, ymin, xmax, ymax) = if has_bbox(i) {
                read_bbox(&mut bbox)?
            } else {
                computed_bbox(&points)
            };
            x_mins.push(xmin);
            glyf.extend_from_slice(&nc.to_be_bytes());
            for v in [xmin, ymin, xmax, ymax] {
                glyf.extend_from_slice(&v.to_be_bytes());
            }
            for e in &ends {
                glyf.extend_from_slice(&e.to_be_bytes());
            }
            glyf.extend_from_slice(&(instr_len as u16).to_be_bytes());
            glyf.extend_from_slice(instr);
            let overlap_bit = overlap.is_some_and(|b| b[i >> 3] & (0x80 >> (i & 7)) != 0);
            encode_points(&points, overlap_bit, &mut glyf)?;
        } else if nc == -1 {
            // Composite glyph.
            if !has_bbox(i) {
                return Err(bad("woff2 composite without bbox"));
            }
            let (xmin, ymin, xmax, ymax) = read_bbox(&mut bbox)?;
            x_mins.push(xmin);
            glyf.extend_from_slice(&nc.to_be_bytes());
            for v in [xmin, ymin, xmax, ymax] {
                glyf.extend_from_slice(&v.to_be_bytes());
            }
            let mut have_instr = false;
            loop {
                let flags = composites.u16("woff2 composite stream")?;
                let mut n = 2; // glyphIndex
                n += if flags & 0x0001 != 0 { 4 } else { 2 };
                if flags & 0x0008 != 0 {
                    n += 2;
                } else if flags & 0x0040 != 0 {
                    n += 4;
                } else if flags & 0x0080 != 0 {
                    n += 8;
                }
                have_instr |= flags & 0x0100 != 0;
                glyf.extend_from_slice(&flags.to_be_bytes());
                glyf.extend_from_slice(composites.take(n, "woff2 composite stream")?);
                if glyf.len() > max_bytes {
                    return Err(FontError::TooLarge);
                }
                if flags & 0x0020 == 0 {
                    break;
                }
            }
            if have_instr {
                let instr_len = glyphs.u255("woff2 glyph stream")? as usize;
                glyf.extend_from_slice(&(instr_len as u16).to_be_bytes());
                glyf.extend_from_slice(instructions.take(instr_len, "woff2 instruction stream")?);
            }
        } else {
            return Err(bad("woff2 nContours"));
        }
        // Pad to 4 bytes (keeps short-loca offsets even).
        glyf.resize(start + (glyf.len() - start).div_ceil(4) * 4, 0);
        if glyf.len() > max_bytes {
            return Err(FontError::TooLarge);
        }
    }
    push_loca(&mut loca, glyf.len())?;
    Ok(Glyf {
        index_format,
        glyf,
        loca,
        x_mins,
    })
}

fn read_bbox(c: &mut Cursor<'_>) -> Result<(i16, i16, i16, i16), FontError> {
    Ok((
        c.i16("woff2 bbox stream")?,
        c.i16("woff2 bbox stream")?,
        c.i16("woff2 bbox stream")?,
        c.i16("woff2 bbox stream")?,
    ))
}

fn computed_bbox(points: &[(i32, i32, bool)]) -> (i16, i16, i16, i16) {
    let clamp = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    let mut it = points.iter();
    let Some(&(x0, y0, _)) = it.next() else {
        return (0, 0, 0, 0);
    };
    let (mut xmin, mut ymin, mut xmax, mut ymax) = (x0, y0, x0, y0);
    for &(x, y, _) in it {
        xmin = xmin.min(x);
        xmax = xmax.max(x);
        ymin = ymin.min(y);
        ymax = ymax.max(y);
    }
    (clamp(xmin), clamp(ymin), clamp(xmax), clamp(ymax))
}

/// §5.2 point triplet decoding: the delta of one point.
fn triplet(flag: u8, c: &mut Cursor<'_>) -> Result<(i32, i32), FontError> {
    let flag = i32::from(flag & 0x7F);
    let sign = |f: i32, v: i32| if f & 1 != 0 { v } else { -v };
    let mut b = || c.u8("woff2 glyph stream").map(i32::from);
    Ok(if flag < 10 {
        (0, sign(flag, ((flag & 14) << 7) + b()?))
    } else if flag < 20 {
        (sign(flag, (((flag - 10) & 14) << 7) + b()?), 0)
    } else if flag < 84 {
        let b0 = flag - 20;
        let b1 = b()?;
        (
            sign(flag, 1 + (b0 & 0x30) + (b1 >> 4)),
            sign(flag >> 1, 1 + ((b0 & 0x0C) << 2) + (b1 & 0x0F)),
        )
    } else if flag < 120 {
        let b0 = flag - 84;
        let (b1, b2) = (b()?, b()?);
        (
            sign(flag, 1 + ((b0 / 12) << 8) + b1),
            sign(flag >> 1, 1 + (((b0 % 12) >> 2) << 8) + b2),
        )
    } else if flag < 124 {
        let (b1, b2, b3) = (b()?, b()?, b()?);
        (
            sign(flag, (b1 << 4) + (b2 >> 4)),
            sign(flag >> 1, ((b2 & 0x0F) << 8) + b3),
        )
    } else {
        let (b1, b2, b3, b4) = (b()?, b()?, b()?, b()?);
        (sign(flag, (b1 << 8) + b2), sign(flag >> 1, (b3 << 8) + b4))
    })
}

/// Writes the flags and coordinates of a simple glyph in `glyf` form.
fn encode_points(
    points: &[(i32, i32, bool)],
    overlap: bool,
    out: &mut Vec<u8>,
) -> Result<(), FontError> {
    const ON_CURVE: u8 = 0x01;
    const X_SHORT: u8 = 0x02;
    const Y_SHORT: u8 = 0x04;
    const REPEAT: u8 = 0x08;
    const X_SAME_OR_POS: u8 = 0x10;
    const Y_SAME_OR_POS: u8 = 0x20;
    const OVERLAP_SIMPLE: u8 = 0x40;
    let mut flags = Vec::with_capacity(points.len());
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    let (mut px, mut py) = (0i32, 0i32);
    for (i, &(x, y, on)) in points.iter().enumerate() {
        let mut f = if on { ON_CURVE } else { 0 };
        if i == 0 && overlap {
            f |= OVERLAP_SIMPLE;
        }
        let (dx, dy) = (x - px, y - py);
        (px, py) = (x, y);
        for (d, short, same, buf) in [
            (dx, X_SHORT, X_SAME_OR_POS, &mut xs),
            (dy, Y_SHORT, Y_SAME_OR_POS, &mut ys),
        ] {
            if d == 0 {
                f |= same;
            } else if (-255..=255).contains(&d) {
                f |= short;
                if d > 0 {
                    f |= same;
                }
                buf.push(d.unsigned_abs() as u8);
            } else {
                let v = i16::try_from(d).map_err(|_| bad("woff2 coordinate overflow"))?;
                buf.extend_from_slice(&v.to_be_bytes());
            }
        }
        flags.push(f);
    }
    // Flags with repeat runs.
    let mut i = 0;
    while i < flags.len() {
        let f = flags[i];
        let mut run = 1;
        while i + run < flags.len() && flags[i + run] == f && run < 256 {
            run += 1;
        }
        if run > 2 {
            out.push(f | REPEAT);
            out.push((run - 1) as u8);
        } else {
            for _ in 0..run {
                out.push(f);
            }
        }
        i += run;
    }
    out.extend_from_slice(&xs);
    out.extend_from_slice(&ys);
    Ok(())
}

/// §5.4: rebuilds `hmtx` from its transformed form.
fn rebuild_hmtx(
    data: &[u8],
    entries: &[Woff2Entry],
    stream: &[u8],
    x_mins: &[i16],
    orig_len: usize,
) -> Result<Vec<u8>, FontError> {
    let table = |tag: &[u8; 4]| {
        entries
            .iter()
            .find(|e| &e.tag == tag && !e.transformed())
            .map(|e| &stream[e.stream_off..e.stream_off + e.stream_len])
    };
    let hhea = table(b"hhea").ok_or(bad("woff2 hmtx without hhea"))?;
    let num_hmetrics = hhea
        .get(34..36)
        .map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
        .ok_or(bad("hhea"))?;
    let num_glyphs = x_mins.len();
    if num_hmetrics == 0 || num_hmetrics > num_glyphs {
        return Err(bad("woff2 hmtx numberOfHMetrics"));
    }
    let mut c = Cursor::new(data);
    let flags = c.u8("woff2 hmtx")?;
    if flags & 0xFC != 0 || flags & 3 == 0 {
        return Err(bad("woff2 hmtx flags"));
    }
    let mut advances = Vec::with_capacity(num_hmetrics);
    for _ in 0..num_hmetrics {
        advances.push(c.u16("woff2 hmtx advances")?);
    }
    let mut lsbs = Vec::with_capacity(num_glyphs);
    for &x_min in &x_mins[..num_hmetrics] {
        lsbs.push(if flags & 1 == 0 {
            c.i16("woff2 hmtx lsb")?
        } else {
            x_min
        });
    }
    for &x_min in &x_mins[num_hmetrics..] {
        lsbs.push(if flags & 2 == 0 {
            c.i16("woff2 hmtx lsb")?
        } else {
            x_min
        });
    }
    let mut out = Vec::with_capacity(4 * num_hmetrics + 2 * (num_glyphs - num_hmetrics));
    for i in 0..num_glyphs {
        if i < num_hmetrics {
            out.extend_from_slice(&advances[i].to_be_bytes());
        }
        out.extend_from_slice(&lsbs[i].to_be_bytes());
    }
    if out.len() != orig_len {
        return Err(bad("woff2 hmtx length"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffing() {
        assert_eq!(sniff_web_font(b"wOF2...."), Some(WebFontFormat::Woff2));
        assert_eq!(sniff_web_font(b"wOFF...."), Some(WebFontFormat::Woff));
        assert_eq!(sniff_web_font(&[0, 1, 0, 0, 9]), Some(WebFontFormat::Sfnt));
        assert_eq!(sniff_web_font(b"<htm"), None);
        assert!(decode_web_font(b"wOF2", 1 << 20).is_err());
        assert!(decode_web_font(b"", 1 << 20).is_err());
    }

    #[test]
    fn base128_and_255uint16() {
        let mut c = Cursor::new(&[0x3F, 0x81, 0x00, 0x80, 0x01]);
        assert_eq!(c.base128("t").ok(), Some(63));
        assert_eq!(c.base128("t").ok(), Some(128));
        assert!(c.base128("t").is_err()); // leading 0x80
        let mut c = Cursor::new(&[252, 255, 1, 254, 0, 253, 0x12, 0x34]);
        assert_eq!(c.u255("t").ok(), Some(252));
        assert_eq!(c.u255("t").ok(), Some(254));
        assert_eq!(c.u255("t").ok(), Some(506));
        assert_eq!(c.u255("t").ok(), Some(0x1234));
    }

    #[test]
    fn triplets() {
        // flag 0: dx 0, dy = -(0 + b); flag 1: +b.
        assert_eq!(triplet(0, &mut Cursor::new(&[7])).ok(), Some((0, -7)));
        assert_eq!(triplet(1, &mut Cursor::new(&[7])).ok(), Some((0, 7)));
        assert_eq!(triplet(11, &mut Cursor::new(&[7])).ok(), Some((7, 0)));
        // flag 20: b0 = 0, b1 = 0x23 -> dx = -(1 + 2), dy = -(1 + 3).
        assert_eq!(triplet(20, &mut Cursor::new(&[0x23])).ok(), Some((-3, -4)));
        // flag 127: dx = +(b1<<8|b2), dy = +(b3<<8|b4).
        assert_eq!(
            triplet(127, &mut Cursor::new(&[1, 2, 3, 4])).ok(),
            Some((0x102, 0x304))
        );
        assert!(triplet(127, &mut Cursor::new(&[1, 2, 3])).is_err());
    }

    use crate::font::test_fonts::{ahem, test_font_path};
    use crate::font::{Font, FontLimits, OutlineBuilder};

    #[derive(Default, PartialEq, Debug)]
    struct Rec(Vec<(char, i32, i32)>);
    impl OutlineBuilder for Rec {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push(('M', x as i32, y as i32));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push(('L', x as i32, y as i32));
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.push(('Q', x1 as i32, y1 as i32));
            self.0.push(('q', x as i32, y as i32));
        }
        fn close(&mut self) {
            self.0.push(('Z', 0, 0));
        }
    }

    fn same_font(a: &Font, b: &Font) {
        assert_eq!(a.num_glyphs(), b.num_glyphs());
        assert_eq!(a.metrics(), b.metrics());
        assert_eq!(a.family_name(), b.family_name());
        for g in 0..a.num_glyphs() {
            let (mut ra, mut rb) = (Rec::default(), Rec::default());
            a.glyph_outline(g, &mut ra).expect("outline");
            b.glyph_outline(g, &mut rb).expect("outline");
            assert_eq!(ra, rb, "glyph {g}");
            assert_eq!(a.advance_width(g), b.advance_width(g), "glyph {g}");
            assert_eq!(a.glyph_bbox(g), b.glyph_bbox(g), "glyph {g}");
        }
        for ch in ['A', 'p', ' ', 'É'] {
            assert_eq!(a.glyph_index(ch), b.glyph_index(ch), "{ch}");
        }
    }

    #[test]
    fn ahem_containers_decode_to_the_same_font() {
        let reference = ahem().expect("Ahem.ttf");
        for name in ["Ahem.woff2", "Ahem-hmtx.woff2", "Ahem.woff", "Ahem.ttf"] {
            let bytes = std::fs::read(test_font_path(name)).expect(name);
            let font = Font::from_web_font(&bytes, &FontLimits::default()).expect(name);
            same_font(&reference, &font);
            font.validate().expect(name);
        }
    }

    #[test]
    fn lexend_zetta_woff2_decodes() {
        let bytes = std::fs::read(test_font_path("LexendZetta-latin.woff2")).expect("fixture");
        let font = Font::from_web_font(&bytes, &FontLimits::default()).expect("decodes");
        assert_eq!(font.num_glyphs(), 290);
        assert_eq!(font.family_name().as_deref(), Some("Lexend Zetta"));
        assert!(font.is_variable());
        font.validate().expect("valid");
        // Every outline reads.
        for g in 0..font.num_glyphs() {
            font.glyph_outline(g, &mut Rec::default()).expect("outline");
        }
        // Lexend Zetta is very wide: 'M' is more than 0.9 em.
        let m = font.glyph_index('M').expect("M");
        assert!(u32::from(font.advance_width(m)) * 10 > u32::from(font.units_per_em()) * 9);
    }

    #[test]
    fn limits_and_corruption() {
        let bytes = std::fs::read(test_font_path("LexendZetta-latin.woff2")).expect("fixture");
        assert_eq!(decode_web_font(&bytes, 4096), Err(FontError::TooLarge));
        // Truncations and bit flips fail cleanly.
        for cut in [10, 48, 100, bytes.len() / 2, bytes.len() - 1] {
            assert!(
                decode_web_font(&bytes[..cut], 1 << 22).is_err(),
                "cut {cut}"
            );
        }
        let mut seed = 0x2545_F491u32;
        for _ in 0..100 {
            let mut bad = bytes.clone();
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let i = seed as usize % bad.len();
            bad[i] ^= 1 << (seed >> 29);
            if let Ok(sfnt) = decode_web_font(&bad, 1 << 22) {
                assert!(sfnt.len() <= 1 << 22);
            }
        }
        let woff = std::fs::read(test_font_path("Ahem.woff")).expect("fixture");
        for cut in [4, 44, 60, woff.len() - 1] {
            assert!(decode_web_font(&woff[..cut], 1 << 22).is_err(), "cut {cut}");
        }
    }
}
