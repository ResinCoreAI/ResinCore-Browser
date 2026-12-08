//! The file structure (ISO 32000-1 §7.5, §7.7.3): cross-reference tables and streams,
//! incremental updates, object streams, rebuilding a broken xref by scanning, and the page
//! tree with inherited attributes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::filter::{self, Decoded, FilterError};
use crate::object::{Dict, Lexer, Object, Ref, Stream, Token, is_ws};
use crate::{Limits, PdfError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    /// Byte offset of `num gen obj`.
    At(usize),
    /// Index `i` in object stream `n`.
    InStream(u32, u32),
}

/// One page: its dictionary with inherited attributes applied.
#[derive(Clone, Debug)]
pub struct PageInfo {
    /// The visible area in default user space: `[x0, y0, x1, y1]`, normalized.
    pub crop: [f64; 4],
    /// Clockwise rotation: 0, 90, 180 or 270.
    pub rotate: u32,
    /// Resources.
    pub resources: Dict,
    /// `/Contents` (a stream, an array of streams, or missing).
    pub contents: Object,
}

struct ObjStm {
    data: Vec<u8>,
    /// `(object number, absolute offset in data)` in order.
    index: Vec<(u32, usize)>,
}

/// A parsed PDF file: object access with caches, and the pages.
pub struct Document {
    data: Arc<[u8]>,
    xref: HashMap<u32, Entry>,
    trailer: Dict,
    pub(crate) limits: Limits,
    cache: RefCell<HashMap<u32, Object>>,
    objstms: RefCell<HashMap<u32, Arc<ObjStm>>>,
    /// Nesting of object loads (a `/Length` that is a reference loads another object).
    loading: Cell<u32>,
    /// Bytes produced by stream decoding so far.
    pub(crate) decoded: Cell<u64>,
    pub(crate) pages: Vec<PageInfo>,
    pub(crate) fonts: RefCell<HashMap<u32, Option<Arc<crate::font::PdfFont>>>>,
    pub(crate) images: RefCell<HashMap<u32, Option<Arc<crate::image::Rgba>>>>,
    pub(crate) image_bytes: Cell<u64>,
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document")
            .field("bytes", &self.data.len())
            .field("objects", &self.xref.len())
            .field("pages", &self.pages.len())
            .finish()
    }
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

impl Document {
    /// Parses the file structure and the page tree.
    pub fn parse(data: Vec<u8>, limits: Limits) -> Result<Document, PdfError> {
        if data.len() > limits.max_file_bytes {
            return Err(PdfError::TooLarge);
        }
        let header = find(&data[..data.len().min(1024)], b"%PDF-", 0).ok_or(PdfError::NotPdf)?;
        let mut doc = Document {
            data: data.into(),
            xref: HashMap::new(),
            trailer: Dict::default(),
            limits,
            cache: RefCell::new(HashMap::new()),
            objstms: RefCell::new(HashMap::new()),
            loading: Cell::new(0),
            decoded: Cell::new(0),
            pages: Vec::new(),
            fonts: RefCell::new(HashMap::new()),
            images: RefCell::new(HashMap::new()),
            image_bytes: Cell::new(0),
        };
        let ok = doc.read_xref_chain(header).is_ok() && doc.catalog().is_some();
        if !ok {
            doc.rebuild();
        }
        if doc.trailer.has(b"Encrypt") {
            return Err(PdfError::Encrypted);
        }
        let mut pages = doc.collect_pages();
        if pages.is_empty() && ok {
            // A valid-looking xref that leads nowhere: try scanning before giving up.
            doc.rebuild();
            pages = doc.collect_pages();
        }
        if pages.is_empty() {
            return Err(PdfError::Malformed("no pages"));
        }
        doc.pages = pages;
        Ok(doc)
    }

    fn catalog(&self) -> Option<Dict> {
        self.resolve(self.trailer.get(b"Root")?).as_dict().cloned()
    }

    /// Reads `startxref` and every xref section it chains to.
    fn read_xref_chain(&mut self, header: usize) -> Result<(), PdfError> {
        let tail_start = self.data.len().saturating_sub(4096);
        let at = rfind(&self.data[tail_start..], b"startxref")
            .ok_or(PdfError::Malformed("startxref"))?
            + tail_start;
        let mut lx = Lexer::new(&self.data, at + 9, 4);
        let off = lx
            .object()
            .ok()
            .and_then(|o| o.as_i64())
            .ok_or(PdfError::Malformed("startxref"))?;
        let mut queue = vec![usize::try_from(off).map_err(|_| PdfError::Malformed("xref"))?];
        let mut seen = HashSet::new();
        let mut first = true;
        while let Some(mut off) = queue.pop() {
            if !seen.insert(off) || seen.len() > 32 {
                continue;
            }
            if off >= self.data.len() {
                // Offsets counted from the header when junk precedes it.
                off = off.saturating_add(header);
                if off >= self.data.len() {
                    return Err(PdfError::Malformed("xref offset"));
                }
            }
            let trailer = self.read_xref_section(off)?;
            if first {
                self.trailer = trailer.clone();
                first = false;
            }
            for key in [&b"Prev"[..], b"XRefStm"] {
                if let Some(p) = trailer.get(key).and_then(Object::as_i64)
                    && let Ok(p) = usize::try_from(p)
                {
                    queue.push(p);
                }
            }
        }
        Ok(())
    }

    fn insert(&mut self, num: u32, e: Entry) -> Result<(), PdfError> {
        if self.xref.len() >= self.limits.max_objects {
            return Err(PdfError::TooComplex);
        }
        // Newer sections are read first and win.
        self.xref.entry(num).or_insert(e);
        Ok(())
    }

    /// One xref table + trailer, or one xref stream; returns the trailer dictionary.
    fn read_xref_section(&mut self, off: usize) -> Result<Dict, PdfError> {
        let data = self.data.clone();
        let mut lx = Lexer::new(&data, off, 8);
        if lx.keyword(b"xref") {
            loop {
                if lx.keyword(b"trailer") {
                    let t = lx.object().map_err(|_| PdfError::Malformed("trailer"))?;
                    return t.as_dict().cloned().ok_or(PdfError::Malformed("trailer"));
                }
                let start = lx.object().ok().and_then(|o| o.as_i64());
                let count = lx.object().ok().and_then(|o| o.as_i64());
                let (Some(start), Some(count)) = (start, count) else {
                    return Err(PdfError::Malformed("xref subsection"));
                };
                if start < 0 || count < 0 || start + count > self.limits.max_objects as i64 {
                    return Err(PdfError::TooComplex);
                }
                for i in 0..count {
                    let a = lx.object().ok().and_then(|o| o.as_i64());
                    let _g = lx.object();
                    lx.skip_ws();
                    let kind = data.get(lx.pos).copied();
                    lx.pos += 1;
                    let (Some(a), Some(k)) = (a, kind) else {
                        return Err(PdfError::Malformed("xref entry"));
                    };
                    let num = (start + i) as u32;
                    if k == b'n' && a > 0 {
                        self.insert(num, Entry::At(a as usize))?;
                    } else if k == b'f' || k == b'n' {
                        // Free: record so older sections do not resurrect it.
                        self.xref.entry(num).or_insert(Entry::At(usize::MAX));
                    } else {
                        return Err(PdfError::Malformed("xref entry"));
                    }
                }
            }
        }
        // An xref stream.
        let (_, obj) = self
            .parse_indirect_at(off)
            .ok_or(PdfError::Malformed("xref stream"))?;
        let Object::Stream(s) = obj else {
            return Err(PdfError::Malformed("xref stream"));
        };
        let decoded = self
            .decode(&s)
            .map_err(|_| PdfError::Malformed("xref stream data"))?;
        let w: Vec<usize> = s
            .dict
            .get(b"W")
            .and_then(Object::as_array)
            .map(|a| {
                a.iter()
                    .map(|o| o.as_i64().unwrap_or(0).clamp(0, 8) as usize)
                    .collect()
            })
            .unwrap_or_default();
        if w.len() < 3 {
            return Err(PdfError::Malformed("xref /W"));
        }
        let size = s.dict.get(b"Size").and_then(Object::as_i64).unwrap_or(0);
        let index: Vec<i64> = match s.dict.get(b"Index").and_then(Object::as_array) {
            Some(a) => a.iter().filter_map(Object::as_i64).collect(),
            None => vec![0, size],
        };
        let rec = w[0] + w[1] + w[2];
        if rec == 0 {
            return Err(PdfError::Malformed("xref /W"));
        }
        let field = |b: &[u8]| b.iter().fold(0u64, |a, &x| a << 8 | u64::from(x));
        let mut recs = decoded.data.chunks_exact(rec);
        for pair in index.chunks(2) {
            let [start, count] = *pair else { break };
            if start < 0 || count < 0 || start + count > self.limits.max_objects as i64 {
                return Err(PdfError::TooComplex);
            }
            for i in 0..count {
                let Some(r) = recs.next() else { break };
                let kind = if w[0] == 0 { 1 } else { field(&r[..w[0]]) };
                let f2 = field(&r[w[0]..w[0] + w[1]]);
                let f3 = field(&r[w[0] + w[1]..]);
                let num = (start + i) as u32;
                match kind {
                    1 => self.insert(num, Entry::At(f2 as usize))?,
                    2 => self.insert(num, Entry::InStream(f2 as u32, f3 as u32))?,
                    _ => {
                        self.xref.entry(num).or_insert(Entry::At(usize::MAX));
                    }
                }
            }
        }
        Ok(s.dict.clone())
    }

    /// Scans the whole file for `num gen obj` and trailers (a damaged or missing xref).
    fn rebuild(&mut self) {
        self.xref.clear();
        self.cache.borrow_mut().clear();
        self.objstms.borrow_mut().clear();
        let data = self.data.clone();
        let mut found: Vec<(u32, usize)> = Vec::new();
        let mut i = 0;
        while let Some(p) = find(&data, b"obj", i) {
            i = p + 3;
            if data
                .get(p + 3)
                .is_some_and(|&b| !is_ws(b) && b != b'<' && b != b'[' && b != b'/' && b != b'%')
            {
                continue;
            }
            // Walk back over `num ws gen ws`.
            let mut q = p;
            let back_ws = |q: &mut usize| {
                let s = *q;
                while *q > 0 && is_ws(data[*q - 1]) {
                    *q -= 1;
                }
                *q < s
            };
            let back_digits = |q: &mut usize| {
                let s = *q;
                while *q > 0 && data[*q - 1].is_ascii_digit() && s - *q < 10 {
                    *q -= 1;
                }
                (*q < s).then_some(*q..s)
            };
            if !back_ws(&mut q) || back_digits(&mut q).is_none() || !back_ws(&mut q) {
                continue;
            }
            let Some(nr) = back_digits(&mut q) else {
                continue;
            };
            if q > 0 && !is_ws(data[q - 1]) && !matches!(data[q - 1], b'>' | b']' | b')') {
                continue;
            }
            let Ok(num) = std::str::from_utf8(&data[nr]).unwrap_or("x").parse::<u32>() else {
                continue;
            };
            found.push((num, q));
            if found.len() >= self.limits.max_objects {
                break;
            }
        }
        for &(num, off) in &found {
            self.xref.insert(num, Entry::At(off));
        }
        // Objects inside object streams that are not also stored directly.
        let mut trailer: Option<Dict> = None;
        let mut catalog: Option<u32> = None;
        for &(num, _) in &found {
            let obj = self.get(Ref { num, generation: 0 });
            let Some(d) = obj.as_dict() else { continue };
            match d.get(b"Type").and_then(Object::as_name) {
                Some(b"ObjStm") => {
                    if let Some(stm) = self.objstm(num) {
                        for (i, &(n, _)) in stm.index.iter().enumerate() {
                            if self.xref.len() < self.limits.max_objects {
                                self.xref.entry(n).or_insert(Entry::InStream(num, i as u32));
                            }
                        }
                    }
                }
                Some(b"XRef") if d.has(b"Root") => trailer = Some(d.clone()),
                Some(b"Catalog") => catalog = Some(num),
                _ => {}
            }
        }
        let mut j = 0;
        while let Some(p) = find(&data, b"trailer", j) {
            j = p + 7;
            let mut lx = Lexer::new(&data, p + 7, 8);
            if let Ok(Object::Dict(d)) = lx.object()
                && d.has(b"Root")
            {
                trailer = Some((*d).clone());
            }
        }
        self.cache.borrow_mut().clear();
        self.trailer = trailer.unwrap_or_default();
        if self.catalog().is_none()
            && let Some(c) = catalog
        {
            self.trailer.0.retain(|(k, _)| &**k != b"Root");
            self.trailer.0.push((
                Arc::from(&b"Root"[..]),
                Object::Ref(Ref {
                    num: c,
                    generation: 0,
                }),
            ));
        }
    }

    /// Parses `num gen obj <object> [stream…]` at `off`.
    fn parse_indirect_at(&self, off: usize) -> Option<(u32, Object)> {
        let data = &self.data;
        let mut lx = Lexer::new(data, off, self.limits.max_depth);
        lx.refs = false;
        let num = lx.object().ok()?.as_i64()?;
        let _gen = lx.object().ok()?.as_i64()?;
        if !lx.keyword(b"obj") {
            return None;
        }
        lx.refs = true;
        lx.skip_ws();
        let obj = match lx.token()? {
            Ok(Token::Obj(o)) => o,
            Ok(Token::Op(b"endobj")) => Object::Null,
            _ => return None,
        };
        let Object::Dict(dict) = &obj else {
            return Some((num as u32, obj));
        };
        if !lx.keyword(b"stream") {
            return Some((num as u32, obj));
        }
        // EOL after `stream`: CRLF or LF (a lone CR is tolerated).
        let mut start = lx.pos;
        if data.get(start) == Some(&b'\r') {
            start += 1;
        }
        if data.get(start) == Some(&b'\n') {
            start += 1;
        }
        let len = match dict.get(b"Length") {
            Some(Object::Ref(r)) if self.loading.get() < 4 => {
                self.loading.set(self.loading.get() + 1);
                let l = self.get(*r).as_i64();
                self.loading.set(self.loading.get() - 1);
                l
            }
            Some(o) => o.as_i64(),
            None => None,
        };
        let declared = len
            .and_then(|l| usize::try_from(l).ok())
            .and_then(|l| start.checked_add(l))
            .filter(|&end| end <= data.len())
            .filter(|&end| {
                let mut l = Lexer::new(data, end, 1);
                l.keyword(b"endstream")
            });
        let end = match declared {
            Some(e) => e,
            None => {
                let e = find(data, b"endstream", start).unwrap_or(data.len());
                // Drop the EOL before `endstream`.
                let mut e2 = e;
                if e2 > start && data[e2 - 1] == b'\n' {
                    e2 -= 1;
                }
                if e2 > start && data[e2 - 1] == b'\r' {
                    e2 -= 1;
                }
                e2
            }
        };
        Some((
            num as u32,
            Object::Stream(Arc::new(Stream {
                dict: (**dict).clone(),
                raw: Arc::from(&data[start..end]),
            })),
        ))
    }

    fn objstm(&self, num: u32) -> Option<Arc<ObjStm>> {
        if let Some(s) = self.objstms.borrow().get(&num) {
            return Some(s.clone());
        }
        let Entry::At(off) = *self.xref.get(&num)? else {
            return None;
        };
        let (_, Object::Stream(s)) = self.parse_indirect_at(off)? else {
            return None;
        };
        let decoded = self.decode(&s).ok()?.data;
        let n = s.dict.get(b"N").and_then(Object::as_i64)?.clamp(0, 1 << 20) as usize;
        let first = s.dict.get(b"First").and_then(Object::as_i64)?.max(0) as usize;
        let mut lx = Lexer::new(&decoded, 0, 1);
        lx.refs = false;
        let mut index = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            let (Some(o), Some(a)) = (
                lx.object().ok().and_then(|o| o.as_i64()),
                lx.object().ok().and_then(|o| o.as_i64()),
            ) else {
                break;
            };
            index.push((
                o.clamp(0, u32::MAX as i64) as u32,
                first.saturating_add(a.max(0) as usize),
            ));
        }
        let stm = Arc::new(ObjStm {
            data: decoded,
            index,
        });
        self.objstms.borrow_mut().insert(num, stm.clone());
        Some(stm)
    }

    /// Loads object `r` (`Null` when missing or malformed).
    pub fn get(&self, r: Ref) -> Object {
        if let Some(o) = self.cache.borrow().get(&r.num) {
            return o.clone();
        }
        if self.loading.get() >= 8 {
            return Object::Null;
        }
        self.loading.set(self.loading.get() + 1);
        let obj = match self.xref.get(&r.num) {
            Some(&Entry::At(off)) if off != usize::MAX => self
                .parse_indirect_at(off)
                .map(|(_, o)| o)
                .unwrap_or(Object::Null),
            Some(&Entry::InStream(stm, i)) if stm != r.num => self
                .objstm(stm)
                .and_then(|s| {
                    let &(_, off) = s.index.get(i as usize)?;
                    let mut lx = Lexer::new(&s.data, off, self.limits.max_depth);
                    lx.object().ok()
                })
                .unwrap_or(Object::Null),
            _ => Object::Null,
        };
        self.loading.set(self.loading.get() - 1);
        if self.cache.borrow().len() < 1 << 20 {
            self.cache.borrow_mut().insert(r.num, obj.clone());
        }
        obj
    }

    /// Follows references (at most a few hops).
    pub fn resolve(&self, o: &Object) -> Object {
        let mut cur = o.clone();
        for _ in 0..self.limits.max_ref_chain {
            match cur {
                Object::Ref(r) => cur = self.get(r),
                _ => return cur,
            }
        }
        Object::Null
    }

    /// `dict[key]`, resolved.
    pub fn get_in(&self, dict: &Dict, key: &[u8]) -> Object {
        dict.get(key)
            .map(|o| self.resolve(o))
            .unwrap_or(Object::Null)
    }

    /// Decodes a stream's data within the per-stream and per-document limits.
    pub fn decode(&self, s: &Stream) -> Result<Decoded, PdfError> {
        let chain = filter::chain(&s.dict, &|o| self.resolve(o));
        self.decode_with(&s.raw, &chain)
    }

    pub(crate) fn decode_with(
        &self,
        raw: &[u8],
        chain: &[(Vec<u8>, Option<Dict>)],
    ) -> Result<Decoded, PdfError> {
        let left = self
            .limits
            .max_decoded_total
            .saturating_sub(self.decoded.get());
        let max = (self.limits.max_stream_bytes as u64).min(left) as usize;
        let d = filter::decode(raw, chain, max).map_err(|e| match e {
            FilterError::TooLarge => PdfError::TooLarge,
            FilterError::Unsupported => PdfError::Unsupported("filter"),
        })?;
        self.decoded.set(self.decoded.get() + d.data.len() as u64);
        Ok(d)
    }

    /// `/Title` from `/Info`, decoded from PDFDocEncoding or UTF-16.
    pub fn title(&self) -> Option<String> {
        let info = self.get_in(&self.trailer, b"Info");
        let t = self.get_in(info.as_dict()?, b"Title");
        let s = text_string(t.as_str()?);
        let s = s.trim();
        (!s.is_empty()).then(|| s.chars().take(500).collect())
    }

    fn collect_pages(&self) -> Vec<PageInfo> {
        let Some(cat) = self.catalog() else {
            return Vec::new();
        };
        let Some(root) = cat.get(b"Pages") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        #[derive(Clone, Default)]
        struct Inh {
            resources: Option<Object>,
            media: Option<Object>,
            crop: Option<Object>,
            rotate: Option<Object>,
        }
        // Explicit stack (no recursion): (node, inherited, depth).
        let mut stack = vec![(root.clone(), Inh::default(), 0u32)];
        while let Some((node, mut inh, depth)) = stack.pop() {
            if out.len() >= self.limits.max_pages || depth > 64 {
                break;
            }
            if let Object::Ref(r) = node
                && !seen.insert(r.num)
            {
                continue;
            }
            let obj = self.resolve(&node);
            let Some(d) = obj.as_dict() else { continue };
            for (key, slot) in [
                (&b"Resources"[..], &mut inh.resources),
                (b"MediaBox", &mut inh.media),
                (b"CropBox", &mut inh.crop),
                (b"Rotate", &mut inh.rotate),
            ] {
                if let Some(v) = d.get(key) {
                    *slot = Some(v.clone());
                }
            }
            let kids = self.get_in(d, b"Kids");
            let is_leaf = match d.get(b"Type").and_then(Object::as_name) {
                Some(b"Page") => true,
                Some(b"Pages") => false,
                _ => kids.as_array().is_none(),
            };
            if !is_leaf {
                if let Some(kids) = kids.as_array() {
                    for k in kids.iter().rev().take(self.limits.max_pages) {
                        stack.push((k.clone(), inh.clone(), depth + 1));
                    }
                }
                continue;
            }
            let rect = |o: &Option<Object>| -> Option<[f64; 4]> {
                let a = self.resolve(o.as_ref()?);
                let a = a.as_array()?;
                if a.len() < 4 {
                    return None;
                }
                let v: Vec<f64> = a[..4]
                    .iter()
                    .map(|x| self.resolve(x).as_f64())
                    .collect::<Option<_>>()?;
                let r = [
                    v[0].min(v[2]),
                    v[1].min(v[3]),
                    v[0].max(v[2]),
                    v[1].max(v[3]),
                ];
                (r[2] - r[0] >= 1.0 && r[3] - r[1] >= 1.0 && r.iter().all(|x| x.abs() < 1e7))
                    .then_some(r)
            };
            let media = rect(&inh.media).unwrap_or([0.0, 0.0, 612.0, 792.0]);
            let crop = match rect(&inh.crop) {
                Some(c) => {
                    let i = [
                        c[0].max(media[0]),
                        c[1].max(media[1]),
                        c[2].min(media[2]),
                        c[3].min(media[3]),
                    ];
                    if i[2] - i[0] >= 1.0 && i[3] - i[1] >= 1.0 {
                        i
                    } else {
                        media
                    }
                }
                None => media,
            };
            let rotate = inh
                .rotate
                .as_ref()
                .and_then(|o| self.resolve(o).as_i64())
                .unwrap_or(0)
                .rem_euclid(360);
            let rotate = (rotate / 90 * 90) as u32;
            let resources = inh
                .resources
                .as_ref()
                .map(|o| self.resolve(o))
                .and_then(|o| o.as_dict().cloned())
                .unwrap_or_default();
            out.push(PageInfo {
                crop,
                rotate,
                resources,
                contents: d.get(b"Contents").cloned().unwrap_or(Object::Null),
            });
        }
        out
    }
}

/// A PDF text string: UTF-16BE with a BOM, UTF-8 with a BOM, or PDFDocEncoding (taken as
/// Latin-1 with the common punctuation remapped).
pub fn text_string(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    b.iter()
        .map(|&c| match c {
            0x80 => '\u{2022}',
            0x84 => '\u{2014}',
            0x85 => '\u{2013}',
            0x8D => '\u{201C}',
            0x8E => '\u{201D}',
            0x8F => '\u{2018}',
            0x90 => '\u{2019}',
            0xA0 => '\u{20AC}',
            c => char::from(c),
        })
        .collect()
}
