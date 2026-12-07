//! `dump.*`: parse + text render of the 1 MiB corpus into a sink (design §12.2, M1.5).
//!
//! Each run does what `resincore dump corpus.html` does after reading the file: copy the
//! input into an owned buffer (counted in `dump.peak_live_bytes`, like the shell's read
//! buffer), `parse_bytes`, drop the input, then `render_text` with the default options
//! into a 64 KiB buffered sink. `dump.rss_peak_bytes` is measured by
//! `cargo xtask bench-phase1` around the real process.

use std::io::Write;

use resincore_html::{ByteInput, ParseOptions};

use crate::harness::Ctx;

/// Counts the bytes that reach it.
#[derive(Default)]
struct Count(u64);

impl Write for Count {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let corpus = ctx.data().corpus()?;
    let m = ctx.measure(|| {
        let input = corpus.to_vec();
        let parsed = resincore_html::parse_bytes(
            &ByteInput {
                bytes: &input,
                ..ByteInput::default()
            },
            &ParseOptions::default(),
        );
        drop(input);
        let mut count = Count::default();
        let mut sink = std::io::BufWriter::with_capacity(64 << 10, &mut count);
        let options = resincore_dump::TextOptions::default();
        let stats = resincore_dump::render_text(&parsed.document, &options, &mut sink)
            .and_then(|s| sink.flush().map(|()| s))
            .map_err(|e| format!("render: {e}"))?;
        drop(sink);
        if stats.truncated || parsed.truncated {
            return Err("the corpus hit a parser or renderer limit".into());
        }
        Ok((count.0, stats.lines, stats.links))
    })?;
    ctx.millis("dump.total_1m_ms", &m);
    ctx.alloc_metrics("dump", &m);
    let stable = m.output_stable;
    ctx.det("dump.output_bytes", "bytes", m.output.0 as f64, stable);
    ctx.det("dump.output_lines", "count", m.output.1 as f64, stable);
    ctx.det("dump.links", "count", f64::from(m.output.2), stable);
    Ok(())
}
