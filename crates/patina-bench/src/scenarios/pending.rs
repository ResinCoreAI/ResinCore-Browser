//! Scenarios of §12.2 whose code is not merged yet. They only declare their metrics as
//! unavailable; the work package that lands the code replaces the body with measurements.

use crate::harness::Ctx;

/// M1.3: `parse_bytes` of the 1 MiB corpus.
///
/// WP-E: measure `patina_html::parse_bytes(corpus, ..)` with `ctx.measure`, then
/// `ctx.millis("tree.parse_1m_ms", &m)` and `ctx.alloc_metrics("tree", &m)` (gives
/// `tree.allocs`, `tree.alloc_bytes`, `tree.peak_live_bytes`), and compute
/// `dom.bytes_per_node.<page>` / `.mean` over static-10 after `Document::compact()`.
pub fn tree(ctx: &mut Ctx<'_>) -> Result<(), String> {
    const WHY: &str = "needs the HTML tree builder (patina_html::parse_bytes, WP-E)";
    for key in [
        "tree.parse_1m_ms",
        "tree.allocs",
        "tree.alloc_bytes",
        "tree.peak_live_bytes",
    ] {
        ctx.unavailable(key, WHY);
    }
    Ok(())
}

/// M1.5: parse + text render of the 1 MiB corpus into a sink.
///
/// WP-J/WP-L: `ctx.millis("dump.total_1m_ms", &m)` and `dump.peak_live_bytes` from
/// `m.usage.peak_live_bytes` (input buffer included). `dump.rss_peak_bytes` is measured by
/// `cargo xtask bench-phase1` around the real `patina dump` process.
pub fn dump(ctx: &mut Ctx<'_>) -> Result<(), String> {
    const WHY: &str = "needs the tree builder (WP-E) and the text renderer (patina-dump, WP-J)";
    for key in ["dump.total_1m_ms", "dump.peak_live_bytes"] {
        ctx.unavailable(key, WHY);
    }
    ctx.unavailable(
        "dump.rss_peak_bytes",
        "needs `patina dump` (WP-L); measured by xtask around the process",
    );
    Ok(())
}
