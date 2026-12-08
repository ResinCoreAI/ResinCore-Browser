#![no_main]
//! Fuzz target `woff2` (ADR 0027): hostile web font files through `decode_web_font` and the
//! font parser. Byte 0 picks the mode:
//!
//! - even: the rest is a whole file (WOFF2, WOFF or sfnt).
//! - odd: the rest is the *decompressed* WOFF2 table data of a fixed directory (`head`,
//!   `hhea`, `maxp`, transformed `glyf`, `loca`, transformed or plain `hmtx`), wrapped here in a
//!   valid WOFF2 container with an uncompressed brotli stream, so the fuzzer reaches the
//!   `glyf`/`loca`/`hmtx` reconstruction directly.
//!
//! Never panics; the sfnt never passes the limit; a decoded font parses or fails cleanly, and
//! every glyph outline of a parsed font can be read.

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use resincore_text::font::decode_web_font;
use resincore_text::{Font, FontLimits, OutlineBuilder};

const MAX: usize = 1 << 22;

struct Sink;
impl OutlineBuilder for Sink {
    fn move_to(&mut self, x: f32, y: f32) {
        assert!(x.is_finite() && y.is_finite());
    }
    fn line_to(&mut self, x: f32, y: f32) {
        assert!(x.is_finite() && y.is_finite());
    }
    fn quad_to(&mut self, _: f32, _: f32, x: f32, y: f32) {
        assert!(x.is_finite() && y.is_finite());
    }
    fn close(&mut self) {}
}

/// A brotli stream of uncompressed meta-blocks holding `data`.
fn stored_brotli(data: &[u8]) -> Vec<u8> {
    let mut bits: Vec<bool> = vec![false]; // WBITS = 16
    let mut out = Vec::new();
    let flush = |bits: &mut Vec<bool>, out: &mut Vec<u8>| {
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        for byte in bits.chunks(8) {
            out.push(byte.iter().enumerate().fold(0u8, |b, (i, &v)| b | (u8::from(v) << i)));
        }
        bits.clear();
    };
    for chunk in data.chunks(1 << 16) {
        bits.push(false); // ISLAST
        bits.extend([false, false]); // MNIBBLES = 4
        let m = chunk.len() - 1;
        bits.extend((0..16).map(|i| m >> i & 1 == 1));
        bits.push(true); // ISUNCOMPRESSED
        flush(&mut bits, &mut out);
        out.extend_from_slice(chunk);
    }
    bits.extend([true, true]); // ISLAST, ISLASTEMPTY
    flush(&mut bits, &mut out);
    out
}

fn base128(v: u32, out: &mut Vec<u8>) {
    let mut started = false;
    for shift in [28, 21, 14, 7] {
        let b = (v >> shift) & 0x7F;
        if b != 0 || started {
            out.push(0x80 | b as u8);
            started = true;
        }
    }
    out.push((v & 0x7F) as u8);
}

/// A WOFF2 file whose decompressed table data is `rest` split into the fixed directory.
fn woff2_from(rest: &[u8]) -> Vec<u8> {
    let (head, rest) = rest.split_at(rest.len().min(54));
    let (hhea, rest) = rest.split_at(rest.len().min(36));
    let (maxp, rest) = rest.split_at(rest.len().min(6));
    let hmtx_flag = rest.first().copied().unwrap_or(0);
    let split = rest.get(1..3).map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    let rest = rest.get(3..).unwrap_or(&[]);
    let (glyf, hmtx) = rest.split_at(split.min(rest.len()));
    let num_glyphs = glyf.get(4..6).map_or(0, |b| u32::from(u16::from_be_bytes([b[0], b[1]])));
    let long = glyf.get(6..8).is_some_and(|b| b[1] == 1);
    let loca_len = (num_glyphs + 1) * if long { 4 } else { 2 };
    let hmtx_transformed = hmtx_flag & 1 == 1;
    // hmtx: plain, or transformed with every glyph in the long-metric part (the decoder
    // rejects other shapes, which is also worth fuzzing).
    let hmtx_orig = if hmtx_transformed { 4 * num_glyphs } else { hmtx.len() as u32 };
    // (known-tag index, transform version, origLength, transformLength)
    let tables: [(u8, u8, u32, Option<u32>); 6] = [
        (1, 0, head.len() as u32, None),
        (2, 0, hhea.len() as u32, None),
        (4, 0, maxp.len() as u32, None),
        (10, 0, glyf.len() as u32, Some(glyf.len() as u32)),
        (11, 0, loca_len, Some(0)),
        (3, u8::from(hmtx_transformed), hmtx_orig, hmtx_transformed.then_some(hmtx.len() as u32)),
    ];
    let mut dir = Vec::new();
    for (idx, tr, orig, tlen) in tables {
        dir.push(idx | (tr << 6));
        base128(orig, &mut dir);
        if let Some(t) = tlen {
            base128(t, &mut dir);
        }
    }
    let mut data = Vec::new();
    for t in [head, hhea, maxp, glyf, hmtx] {
        data.extend_from_slice(t);
    }
    let stream = stored_brotli(&data);
    let mut file = Vec::new();
    file.extend_from_slice(b"wOF2");
    file.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    let total = 48 + dir.len() + stream.len();
    file.extend_from_slice(&(total as u32).to_be_bytes());
    file.extend_from_slice(&6u16.to_be_bytes());
    file.extend_from_slice(&0u16.to_be_bytes());
    file.extend_from_slice(&0u32.to_be_bytes()); // totalSfntSize (not used)
    file.extend_from_slice(&(stream.len() as u32).to_be_bytes());
    file.extend_from_slice(&[0u8; 24]); // versions, metadata, private data
    file.extend_from_slice(&dir);
    file.extend_from_slice(&stream);
    file
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let file = if mode & 1 == 0 { rest.to_vec() } else { woff2_from(rest) };
    let Ok(sfnt) = decode_web_font(&file, MAX) else {
        return;
    };
    assert!(sfnt.len() <= MAX);
    let limits = FontLimits::default();
    if let Ok(font) = Font::parse(Arc::from(sfnt), 0, &limits) {
        for g in 0..font.num_glyphs().min(512) {
            let _ = font.glyph_outline(g, &mut Sink);
        }
    }
});
