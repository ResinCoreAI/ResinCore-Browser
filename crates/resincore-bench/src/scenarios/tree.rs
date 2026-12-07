//! `tree.*`: `resincore_html::parse_bytes` of the 1 MiB corpus (design §12.2, M1.3).
//!
//! The corpus is UTF-8 with no transport label, host or locale, exactly what
//! `resincore dump corpus.html` sees. A fresh parse per run makes the allocation counts
//! include the whole pipeline: decoder buffers, tokenizer, tree builder and the DOM.

use resincore_html::{ByteInput, ParseOptions};

use crate::harness::Ctx;

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    let corpus = ctx.data().corpus()?;
    let m = ctx.measure(|| {
        let out = resincore_html::parse_bytes(
            &ByteInput {
                bytes: corpus,
                ..ByteInput::default()
            },
            &ParseOptions::default(),
        );
        if out.encoding != &resincore_encoding::UTF_8 || out.truncated {
            return Err(format!(
                "corpus parsed as {} (truncated: {}); expected complete UTF-8",
                out.encoding.name(),
                out.truncated
            ));
        }
        Ok((out.document.node_count(), out.error_count))
    })?;
    ctx.millis("tree.parse_1m_ms", &m);
    ctx.alloc_metrics("tree", &m);
    ctx.det(
        "tree.nodes",
        "count",
        f64::from(m.output.0),
        m.output_stable,
    );
    ctx.det(
        "tree.parse_errors",
        "count",
        f64::from(m.output.1),
        m.output_stable,
    );
    Ok(())
}
