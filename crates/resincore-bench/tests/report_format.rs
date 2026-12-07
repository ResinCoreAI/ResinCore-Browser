//! The JSON layout is pinned by `tests/data/report-sample.json`, which `xtask`'s tests parse
//! with its reader: a change on one side that the other does not follow fails a test.

use resincore_bench::{Better, Kind, Metric, Report};

fn sample() -> Report {
    let mut r = Report {
        runs: 9,
        warmup: 2,
        pointer_width: 64,
        corpus_sha256: "28023e1f9284a32a61690ba54a49b59f6ea75d9fe10dd24f0f59b53eaf0b161a".into(),
        scenarios: vec!["tok".into(), "tree".into(), "inflate".into()],
        ..Report::default()
    };
    r.metrics.insert(
        "tok.mb_s".into(),
        Metric {
            kind: Kind::Wall,
            unit: "MB/s",
            better: Better::Higher,
            value: 312.5,
            median: Some(300.25),
        },
    );
    r.metrics.insert(
        "tok.allocs".into(),
        Metric {
            kind: Kind::Det,
            unit: "count",
            better: Better::Lower,
            value: 19.0,
            median: None,
        },
    );
    r.metrics.insert(
        "dom.naive.bytes_per_node.mean".into(),
        Metric {
            kind: Kind::Det,
            unit: "bytes/node",
            better: Better::Lower,
            value: 54.604,
            median: None,
        },
    );
    r.unavailable.insert(
        "tree.parse_1m_ms".into(),
        "needs \"parse_bytes\" (WP-E)".into(),
    );
    r.errors
        .insert("inflate".into(), "cannot read C:\\x\\bomb.gz".into());
    r.unstable.insert("tok.allocs".into());
    r
}

#[test]
fn matches_pinned_sample() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/report-sample.json");
    let pinned = std::fs::read_to_string(path).expect("read sample");
    assert_eq!(sample().to_json(), pinned.trim_end());
}
