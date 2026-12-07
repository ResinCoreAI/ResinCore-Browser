//! `enc.decode_utf8_mb_s` and `enc.decode_874_mb_s`: streaming decode throughput
//! (design §12.2, information only).
//!
//! The input is decoded the way the parser will consume it: 64 KiB chunks through one
//! [`Decoder`](resincore_encoding::Decoder) into one reused output buffer. Throughput counts
//! input bytes.

use resincore_encoding::{Encoding, UTF_8, WINDOWS_874};

use super::static10;
use crate::harness::Ctx;

/// Input chunk size (the network read size of phase 1).
const CHUNK: usize = 64 * 1024;

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let corpus = ctx.data().corpus()?;
    decode(ctx, "enc.decode_utf8", &UTF_8, corpus)?;

    // windows-874: the two Thai legacy pages of static-10, repeated to about 1 MiB.
    let pages = static10::pages(ctx.data())?;
    let thai: Vec<&[u8]> = pages
        .iter()
        .filter(|p| p.encoding == &WINDOWS_874)
        .map(|p| p.bytes.as_slice())
        .collect();
    if thai.is_empty() {
        return Err("static-10 has no windows-874 page".into());
    }
    let mut input = Vec::with_capacity(corpus.len() + 128 * 1024);
    while input.len() < corpus.len() {
        for page in &thai {
            input.extend_from_slice(page);
        }
    }
    decode(ctx, "enc.decode_874", &WINDOWS_874, &input)
}

fn decode(
    ctx: &mut Ctx<'_>,
    prefix: &str,
    encoding: &'static Encoding,
    input: &[u8],
) -> Result<(), String> {
    let m = ctx.measure(|| {
        let mut decoder = encoding.new_decoder_with_bom_removal();
        let mut out = String::with_capacity(decoder.max_utf8_len(CHUNK));
        let mut produced = 0usize;
        let mut replaced = false;
        let mut chunks = input.chunks(CHUNK).peekable();
        while let Some(chunk) = chunks.next() {
            out.clear();
            replaced |= decoder.decode_to_string(chunk, &mut out, chunks.peek().is_none());
            produced += out.len();
        }
        if replaced {
            return Err(format!(
                "{prefix}: input is malformed in {}",
                encoding.name()
            ));
        }
        Ok(produced)
    })?;
    ctx.throughput(&format!("{prefix}_mb_s"), input.len() as u64, &m);
    ctx.det(
        &format!("{prefix}_allocs"),
        "count",
        m.usage.allocs as f64,
        m.usage_stable,
    );
    Ok(())
}
