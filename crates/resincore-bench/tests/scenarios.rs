//! `resincore-bench all` runs every scenario without errors and covers every metric of the
//! phase-1 design §12.2, either measured or declared unavailable (§14.3 K).
//!
//! One test in this binary: the counting allocator is global.

use resincore_bench::{Data, Kind, SCENARIOS};
use resincore_testutil::alloc::AllocCounter;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

/// Every key of the §12.2 table that `resincore-bench` owns (the startup, binary-size and RSS
/// metrics are measured by `xtask` around separate processes).
const DESIGN_KEYS: &[&str] = &[
    "atoms.static_lookup_allocs",
    "enc.decode_874_mb_s",
    "enc.decode_utf8_mb_s",
    "tok.mb_s",
    "tok.allocs",
    "tok.tokens",
    "tree.parse_1m_ms",
    "tree.allocs",
    "tree.alloc_bytes",
    "tree.peak_live_bytes",
    "dom.bytes_per_node.mean",
    "dom.node_size",
    "inflate.mb_s",
    "inflate.bomb_peak_live_bytes",
    "idna.ascii_fast_path_allocs",
    "dump.total_1m_ms",
    "dump.peak_live_bytes",
    // phase 3 (phase-3 design §17)
    "ipc.frame_alloc",
    "ipc.roundtrip_loopback_us",
    "ipc.roundtrip_us",
    "layout.flex_static_ms",
    "layout.incremental_text_ms",
    "layout.incremental_boxes",
    "image.decode_mpx_ms",
    "store.open_10k_history_ms",
    // phase 4 (phase-4 design §16)
    "js.realm_bytes",
    "js.parse_compile_1mb_ms",
    "js.gc_pause_ms_p99",
];

#[test]
fn all_scenarios_run() {
    let data = Data::load(&resincore_testutil::workspace_root());
    let names: Vec<&str> = SCENARIOS.iter().map(|s| s.name).collect();
    let report = resincore_bench::run(&names, 2, 0, &data, Some(&ALLOC));

    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.scenarios.len(), SCENARIOS.len());
    assert_eq!(
        report.corpus_sha256,
        resincore_testutil::corpus::CORPUS_SHA256
    );
    for key in DESIGN_KEYS {
        assert!(
            report.metrics.contains_key(*key) || report.unavailable.contains_key(*key),
            "{key} is neither measured nor declared unavailable"
        );
    }
    for (key, m) in &report.metrics {
        assert!(m.value.is_finite() && m.value >= 0.0, "{key} = {}", m.value);
        assert_eq!(m.median.is_some(), m.kind == Kind::Wall, "{key}");
        assert!(!report.unavailable.contains_key(key), "{key} is both");
    }
    let value = |key: &str| report.metrics.get(key).map(|m| m.value);
    assert_eq!(value("atoms.static_lookup_allocs"), Some(0.0));
    assert_eq!(value("dom.node_size"), Some(36.0));
    assert!(value("tok.tokens").is_some_and(|t| t > 10_000.0));
    assert!(value("inflate.bomb_peak_live_bytes").is_some_and(|b| b > 0.0 && b < 2_097_152.0));

    let json = report.to_json();
    assert!(json.starts_with("{\"schema\":1,") && json.ends_with('}'));
    assert!(!json.contains('\n'));
}
