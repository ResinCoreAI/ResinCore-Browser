//! Stream filters (ISO 32000-1 §7.4): Flate (with PNG/TIFF predictors), LZW, ASCIIHex,
//! ASCII85 and RunLength. `DCTDecode` is not decoded here: the JPEG bytes go to the image
//! decoder. Every decoder stops at `max_out` bytes of output.

use resincore_inflate::{Format, Inflater, Status};

use crate::object::{Dict, Object};

/// Why a stream could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterError {
    /// More output than allowed.
    TooLarge,
    /// A filter this decoder does not implement (JPX, JBIG2, CCITT, …).
    Unsupported,
}

/// Decoded stream data; `jpeg` when the last filter was `DCTDecode` (the bytes are then the
/// JPEG file).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decoded {
    /// The bytes.
    pub data: Vec<u8>,
    /// Still JPEG-encoded.
    pub jpeg: bool,
}

/// The `(filter, params)` chain of a stream (or inline image) dictionary. `resolve` resolves
/// indirect objects.
pub fn chain(dict: &Dict, resolve: &dyn Fn(&Object) -> Object) -> Vec<(Vec<u8>, Option<Dict>)> {
    let filters = dict
        .get2(&[b"Filter", b"F"])
        .map(resolve)
        .unwrap_or(Object::Null);
    let params = dict
        .get2(&[b"DecodeParms", b"DP"])
        .map(resolve)
        .unwrap_or(Object::Null);
    let names: Vec<Vec<u8>> = match &filters {
        Object::Name(n) => vec![n.to_vec()],
        Object::Array(a) => a
            .iter()
            .filter_map(|o| resolve(o).as_name().map(<[u8]>::to_vec))
            .collect(),
        _ => Vec::new(),
    };
    let parms: Vec<Option<Dict>> = match &params {
        Object::Dict(d) => vec![Some((**d).clone())],
        Object::Array(a) => a.iter().map(|o| resolve(o).as_dict().cloned()).collect(),
        _ => Vec::new(),
    };
    names
        .into_iter()
        .take(8)
        .enumerate()
        .map(|(i, n)| (n, parms.get(i).cloned().flatten()))
        .collect()
}

/// Applies the filter chain to `raw`, at most `max_out` bytes after each step.
pub fn decode(
    raw: &[u8],
    chain: &[(Vec<u8>, Option<Dict>)],
    max_out: usize,
) -> Result<Decoded, FilterError> {
    let mut data: Vec<u8> = raw.to_vec();
    for (i, (name, parms)) in chain.iter().enumerate() {
        data = match name.as_slice() {
            b"FlateDecode" | b"Fl" => predict(inflate(&data, max_out)?, parms.as_ref(), max_out)?,
            b"LZWDecode" | b"LZW" => {
                let early = parms
                    .as_ref()
                    .and_then(|p| p.get(b"EarlyChange"))
                    .and_then(Object::as_i64)
                    .unwrap_or(1);
                predict(lzw(&data, early != 0, max_out)?, parms.as_ref(), max_out)?
            }
            b"ASCIIHexDecode" | b"AHx" => ascii_hex(&data),
            b"ASCII85Decode" | b"A85" => ascii85(&data),
            b"RunLengthDecode" | b"RL" => run_length(&data, max_out)?,
            b"DCTDecode" | b"DCT" => {
                return if i + 1 == chain.len() {
                    Ok(Decoded { data, jpeg: true })
                } else {
                    Err(FilterError::Unsupported)
                };
            }
            b"Crypt" => data,
            _ => return Err(FilterError::Unsupported),
        };
        if data.len() > max_out {
            return Err(FilterError::TooLarge);
        }
    }
    Ok(Decoded { data, jpeg: false })
}

/// zlib (or, if the header is bad, raw DEFLATE). A corrupt or truncated stream keeps what was
/// decoded before the error, as viewers do.
fn inflate(input: &[u8], max_out: usize) -> Result<Vec<u8>, FilterError> {
    let run = |format: Format| -> (Vec<u8>, bool, bool) {
        let mut inf = Inflater::new(format);
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut pos = 0;
        loop {
            match inf.inflate(&input[pos..], &mut buf, true) {
                Ok(p) => {
                    pos += p.consumed;
                    if out.len() + p.produced > max_out {
                        return (out, true, true);
                    }
                    out.extend_from_slice(&buf[..p.produced]);
                    match p.status {
                        Status::Done => return (out, true, false),
                        Status::OutputFull => {}
                        Status::NeedsInput => return (out, true, false),
                    }
                }
                Err(_) => return (out, false, false),
            }
        }
    };
    let (out, ok, over) = run(Format::Zlib);
    if over {
        return Err(FilterError::TooLarge);
    }
    if ok || !out.is_empty() {
        return Ok(out);
    }
    let (raw, _, over) = run(Format::RawDeflate);
    if over {
        return Err(FilterError::TooLarge);
    }
    Ok(raw)
}

/// PNG (≥ 10) and TIFF (2) predictors.
fn predict(data: Vec<u8>, parms: Option<&Dict>, max_out: usize) -> Result<Vec<u8>, FilterError> {
    let Some(p) = parms else { return Ok(data) };
    let int = |k: &[u8], d: i64| p.get(k).and_then(Object::as_i64).unwrap_or(d);
    let predictor = int(b"Predictor", 1);
    if predictor < 2 {
        return Ok(data);
    }
    let colors = int(b"Colors", 1).clamp(1, 32) as usize;
    let bpc = int(b"BitsPerComponent", 8).clamp(1, 16) as usize;
    let columns = int(b"Columns", 1).clamp(1, 1 << 24) as usize;
    let bpp = (colors * bpc).div_ceil(8);
    let row = (colors * bpc * columns).div_ceil(8);
    if predictor == 2 {
        let mut out = data;
        if bpc == 8 {
            for r in out.chunks_mut(row) {
                for i in bpp..r.len() {
                    r[i] = r[i].wrapping_add(r[i - bpp]);
                }
            }
        }
        return Ok(out);
    }
    let mut out = Vec::with_capacity(data.len().min(max_out));
    let mut prev = vec![0u8; row];
    let mut cur = vec![0u8; row];
    for chunk in data.chunks(row + 1) {
        let kind = chunk[0];
        let src = &chunk[1..];
        cur.iter_mut().for_each(|c| *c = 0);
        cur[..src.len()].copy_from_slice(src);
        for i in 0..row {
            let a = if i >= bpp { cur[i - bpp] } else { 0 };
            let b = prev[i];
            let c = if i >= bpp { prev[i - bpp] } else { 0 };
            cur[i] = match kind {
                1 => cur[i].wrapping_add(a),
                2 => cur[i].wrapping_add(b),
                3 => cur[i].wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => {
                    let p = i16::from(a) + i16::from(b) - i16::from(c);
                    let (pa, pb, pc) = (
                        (p - i16::from(a)).abs(),
                        (p - i16::from(b)).abs(),
                        (p - i16::from(c)).abs(),
                    );
                    let pred = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    cur[i].wrapping_add(pred)
                }
                _ => cur[i],
            };
        }
        if out.len() + row > max_out {
            return Err(FilterError::TooLarge);
        }
        out.extend_from_slice(&cur[..src.len().min(row)]);
        std::mem::swap(&mut prev, &mut cur);
    }
    Ok(out)
}

fn lzw(input: &[u8], early: bool, max_out: usize) -> Result<Vec<u8>, FilterError> {
    let mut out = Vec::new();
    // Dictionary entries as (prefix index, last byte, length); 0–255 literal, 256 clear,
    // 257 end.
    let mut table: Vec<(u16, u8, u32)> = (0..=255u16).map(|b| (u16::MAX, b as u8, 1)).collect();
    table.push((0, 0, 0));
    table.push((0, 0, 0));
    let mut width = 9u32;
    let mut bitbuf = 0u32;
    let mut bits = 0u32;
    let mut prev: Option<u16> = None;
    let mut pos = 0;
    let mut scratch = Vec::new();
    let emit = |code: u16, table: &[(u16, u8, u32)], scratch: &mut Vec<u8>| {
        scratch.clear();
        let mut c = code;
        while c != u16::MAX && (c as usize) < table.len() && scratch.len() < 1 << 16 {
            scratch.push(table[c as usize].1);
            c = table[c as usize].0;
        }
        scratch.reverse();
    };
    loop {
        while bits < width {
            let Some(&b) = input.get(pos) else {
                return Ok(out);
            };
            pos += 1;
            bitbuf = (bitbuf << 8) | u32::from(b);
            bits += 8;
        }
        let code = ((bitbuf >> (bits - width)) & ((1 << width) - 1)) as u16;
        bits -= width;
        match code {
            256 => {
                table.truncate(258);
                width = 9;
                prev = None;
                continue;
            }
            257 => return Ok(out),
            _ => {}
        }
        let first;
        if (code as usize) < table.len() {
            emit(code, &table, &mut scratch);
            first = scratch[0];
            out.extend_from_slice(&scratch);
        } else if let Some(p) = prev {
            if code as usize != table.len() {
                return Ok(out);
            }
            emit(p, &table, &mut scratch);
            first = scratch[0];
            out.extend_from_slice(&scratch);
            out.push(first);
        } else {
            return Ok(out);
        }
        if out.len() > max_out {
            return Err(FilterError::TooLarge);
        }
        if let Some(p) = prev
            && table.len() < 4096
        {
            let len = table[p as usize].2 + 1;
            table.push((p, first, len));
        }
        prev = Some(code);
        let next = table.len() as u32 + u32::from(early);
        width = if next >= 2048 {
            12
        } else if next >= 1024 {
            11
        } else if next >= 512 {
            10
        } else {
            9
        };
    }
}

fn ascii_hex(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 2);
    let mut hi: Option<u8> = None;
    for &b in input {
        if b == b'>' {
            break;
        }
        let v = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => continue,
        };
        match hi.take() {
            Some(h) => out.push(h << 4 | v),
            None => hi = Some(v),
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    out
}

fn ascii85(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 4 / 5);
    let mut group = [0u8; 5];
    let mut n = 0;
    let mut i = 0;
    if input.starts_with(b"<~") {
        i = 2;
    }
    while i < input.len() {
        let b = input[i];
        i += 1;
        match b {
            b'~' => break,
            b'z' if n == 0 => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group[n] = b - b'!';
                n += 1;
                if n == 5 {
                    let v = group.iter().fold(0u64, |a, &d| a * 85 + u64::from(d));
                    out.extend_from_slice(&(v as u32).to_be_bytes());
                    n = 0;
                }
            }
            _ => {}
        }
    }
    if n > 1 {
        for g in group.iter_mut().skip(n) {
            *g = 84;
        }
        let v = group.iter().fold(0u64, |a, &d| a * 85 + u64::from(d));
        out.extend_from_slice(&(v as u32).to_be_bytes()[..n - 1]);
    }
    out
}

fn run_length(input: &[u8], max_out: usize) -> Result<Vec<u8>, FilterError> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < input.len() {
        let len = input[i];
        i += 1;
        match len {
            128 => break,
            0..=127 => {
                let n = usize::from(len) + 1;
                let end = (i + n).min(input.len());
                out.extend_from_slice(&input[i..end]);
                i = end;
            }
            _ => {
                let Some(&b) = input.get(i) else { break };
                i += 1;
                out.extend(std::iter::repeat_n(b, 257 - usize::from(len)));
            }
        }
        if out.len() > max_out {
            return Err(FilterError::TooLarge);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn name(n: &str) -> (Vec<u8>, Option<Dict>) {
        (n.as_bytes().to_vec(), None)
    }

    #[test]
    fn simple_filters() {
        assert_eq!(ascii_hex(b"48 65 6c6C 6f>"), b"Hello");
        assert_eq!(ascii85(b"<~87cURD]i,\"Ebo80~>"), b"Hello World!");
        assert_eq!(ascii85(b"z~>"), [0, 0, 0, 0]);
        assert_eq!(
            run_length(&[2, b'a', b'b', b'c', 254, b'x', 128], 100).unwrap(),
            b"abcxxx"
        );
        // LZW from the PDF spec's example: 45 45 45 45 45 65 45 45 45 66.
        let enc = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(
            lzw(&enc, true, 100).unwrap(),
            [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]
        );
    }

    #[test]
    fn flate_and_png_predictor() {
        // zlib stored block holding two predicted rows (Up filter on row 2) of 3 bytes.
        let rows = [0u8, 1, 2, 3, 2, 1, 1, 1];
        let mut z = vec![
            0x78,
            0x01,
            1,
            rows.len() as u8,
            0,
            !(rows.len() as u8),
            0xFF,
        ];
        z.extend_from_slice(&rows);
        let a = rows.iter().fold((1u32, 0u32), |(a, b), &x| {
            let a = (a + u32::from(x)) % 65521;
            (a, (b + a) % 65521)
        });
        z.extend_from_slice(&((a.1 << 16) | a.0).to_be_bytes());
        let parms = Dict(vec![
            (Arc::from(&b"Predictor"[..]), Object::Int(12)),
            (Arc::from(&b"Columns"[..]), Object::Int(3)),
        ]);
        let out = decode(&z, &[(b"FlateDecode".to_vec(), Some(parms))], 1000).unwrap();
        assert_eq!(out.data, [1, 2, 3, 2, 3, 4]);
        assert_eq!(
            decode(&z, &[name("FlateDecode")], 4),
            Err(FilterError::TooLarge)
        );
        assert!(decode(b"x", &[name("JBIG2Decode")], 10).is_err());
        assert!(decode(b"\xff\xd8", &[name("DCTDecode")], 10).unwrap().jpeg);
    }
}
