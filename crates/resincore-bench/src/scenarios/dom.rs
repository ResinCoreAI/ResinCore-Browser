//! `dom.*`: DOM storage cost of the static-10 pages as the real parser builds them
//! (design §12.2, M1.3).
//!
//! Each page goes through `resincore_html::parse_bytes` with its manifest encoding as the
//! override label (the same document the goldens describe; sniffing is tested elsewhere),
//! then `Document::compact()`. `dom.bytes_per_node.<page>` is
//! `MemoryUsage::structural() / node_count`; `.mean` is the mean over the pages. Text and
//! comment content is reported separately as `dom.text_bytes`.

use resincore_dom::{Document, Node};
use resincore_html::{ByteInput, ParseOptions};

use super::static10;
use crate::harness::{Ctx, round};

pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    ctx.det(
        "dom.node_size",
        "bytes",
        std::mem::size_of::<Node>() as f64,
        true,
    );

    let pages = static10::pages(ctx.data())?;
    let alloc = ctx.alloc();
    let mut ratios = Vec::with_capacity(pages.len());
    let (mut nodes, mut text_bytes, mut total, mut heap) = (0u64, 0u64, 0u64, 0u64);
    let mut stable = true;
    for page in &pages {
        let m = ctx.measure(|| {
            let live_before = alloc.map(|a| a.snapshot().live_bytes);
            let doc = build(&page.bytes, page.encoding.name())
                .map_err(|e| format!("{}: {e}", page.file))?;
            let heap = match (alloc, live_before) {
                (Some(a), Some(before)) => a.snapshot().live_bytes.saturating_sub(before),
                _ => 0,
            };
            let usage = doc.memory_usage();
            Ok((
                u64::from(doc.node_count()),
                usage.structural() as u64,
                usage.text_bytes as u64,
                usage.total() as u64,
                heap,
            ))
        })?;
        let (n, structural, text_len, page_total, page_heap) = m.output;
        stable &= m.output_stable;
        let ratio = if n > 0 {
            structural as f64 / n as f64
        } else {
            0.0
        };
        ratios.push(ratio);
        ctx.det(
            &format!("dom.bytes_per_node.{}", page.stem()),
            "bytes/node",
            round(ratio, 3),
            m.output_stable,
        );
        nodes += n;
        text_bytes += text_len;
        total += page_total;
        heap += page_heap;
    }
    let mean = ratios.iter().sum::<f64>() / ratios.len().max(1) as f64;
    ctx.det(
        "dom.bytes_per_node.mean",
        "bytes/node",
        round(mean, 3),
        stable,
    );
    ctx.det("dom.nodes", "count", nodes as f64, stable);
    ctx.det("dom.text_bytes", "bytes", text_bytes as f64, stable);
    if alloc.is_some() && heap > 0 {
        // How much of the documents' real heap `memory_usage()` accounts for (D: ±5%).
        ctx.det(
            "dom.memory_usage_vs_heap_pct",
            "%",
            round(total as f64 * 100.0 / heap as f64, 2),
            stable,
        );
    }
    Ok(())
}

/// Parse `bytes` as `label` and compact the document.
fn build(bytes: &[u8], label: &str) -> Result<Document, String> {
    let out = resincore_html::parse_bytes(
        &ByteInput {
            bytes,
            override_label: Some(label.as_bytes()),
            ..ByteInput::default()
        },
        &ParseOptions::default(),
    );
    if out.truncated {
        return Err("hit a parser limit".into());
    }
    let mut doc = out.document;
    doc.compact();
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::build;

    #[test]
    fn real_parser_shape() {
        let doc = build(
            b"<!DOCTYPE html><p class=a>x<b>y</b>z<br>w</p><!--c-->",
            "UTF-8",
        )
        .expect("build");
        // document, doctype, html, head, body, p, "x", b, "y", "z", br, "w", comment
        assert_eq!(doc.node_count(), 13);
        let mut out = String::new();
        resincore_dom::debug::write_html5lib_tree(&doc, doc.root(), &mut out).expect("write");
        assert!(out.contains("<p>"), "{out}");
        assert!(out.contains("class=\"a\""), "{out}");
    }

    #[test]
    fn deep_and_broken_input_does_not_fail() {
        let deep = "<div>".repeat(5000) + &"</span>".repeat(10) + "<script>a<b</script>";
        let doc = build(deep.as_bytes(), "UTF-8");
        // The parser caps the depth; either way nothing panics.
        assert!(doc.is_err() || doc.is_ok_and(|d| d.node_count() > 500));
    }
}
