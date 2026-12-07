//! The JSON object that `resincore-bench` prints and `cargo xtask bench-phase1` reads.
//!
//! Format (schema 1), one object on one line:
//!
//! ```json
//! {"schema":1,"tool":"resincore-bench","runs":9,"warmup":2,"pointer_width":64,
//!  "corpus_sha256":"…","scenarios":["tok"],
//!  "metrics":{"tok.mb_s":{"kind":"wall","unit":"MB/s","better":"higher","value":312.5,"median":300.25},
//!             "tok.allocs":{"kind":"det","unit":"count","better":"lower","value":14}},
//!  "unavailable":{"tree.parse_1m_ms":"why"},
//!  "errors":{"scenario":"message"},
//!  "unstable":["key"]}
//! ```
//!
//! - `kind`: `wall` (wall-clock, noisy), `det` (deterministic: allocation counts, byte
//!   counts, sizes) or `os` (measured by the operating system).
//! - `value`: for `wall`, the best run (min time, or max throughput), which is what gates
//!   compare (design §12.2); `median` is reported beside it. For `det`, the last run.
//! - `unavailable`: metrics of §12.2 whose code does not exist yet, with the reason.
//! - `errors`: scenarios that failed (missing data, wrong output).
//! - `unstable`: `det` metrics whose value differed between measured runs.

use std::collections::{BTreeMap, BTreeSet};

/// Version of the JSON layout; `xtask` refuses other versions.
pub const SCHEMA: u32 = 1;

/// How a metric is measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Wall-clock time or throughput: noisy, gated only with loose absolute budgets.
    Wall,
    /// Deterministic: the same build on the same input gives the same number.
    Det,
    /// Measured by the operating system (RSS).
    Os,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Wall => "wall",
            Kind::Det => "det",
            Kind::Os => "os",
        }
    }
}

/// Which direction is an improvement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Better {
    /// Smaller is better (time, allocations, bytes).
    Lower,
    /// Larger is better (throughput).
    Higher,
}

impl Better {
    fn as_str(self) -> &'static str {
        match self {
            Better::Lower => "lower",
            Better::Higher => "higher",
        }
    }
}

/// One measured value.
#[derive(Clone, Debug, PartialEq)]
pub struct Metric {
    /// How it was measured.
    pub kind: Kind,
    /// Unit, e.g. `MB/s`, `ms`, `count`, `bytes`, `bytes/node`.
    pub unit: &'static str,
    /// Which direction is an improvement.
    pub better: Better,
    /// The gated value (best run for wall-clock metrics, last run for the others).
    pub value: f64,
    /// Median over the measured runs (wall-clock metrics only).
    pub median: Option<f64>,
}

/// Everything one `resincore-bench` invocation measured.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// Measured runs per scenario.
    pub runs: u32,
    /// Warm-up runs per scenario.
    pub warmup: u32,
    /// `target_pointer_width` of this build (baselines are kept per width).
    pub pointer_width: u32,
    /// SHA-256 of the 1 MiB corpus (empty if it could not be built).
    pub corpus_sha256: String,
    /// Scenarios that ran, in order.
    pub scenarios: Vec<String>,
    /// Metrics by key.
    pub metrics: BTreeMap<String, Metric>,
    /// Metrics that cannot be measured yet, with the reason.
    pub unavailable: BTreeMap<String, String>,
    /// Scenario name to error message.
    pub errors: BTreeMap<String, String>,
    /// Deterministic metrics that changed between runs.
    pub unstable: BTreeSet<String>,
}

impl Report {
    /// The report as one line of JSON (see the module documentation).
    pub fn to_json(&self) -> String {
        let mut o = String::with_capacity(4096);
        o.push_str("{\"schema\":");
        o.push_str(&SCHEMA.to_string());
        o.push_str(",\"tool\":\"resincore-bench\",\"runs\":");
        o.push_str(&self.runs.to_string());
        o.push_str(",\"warmup\":");
        o.push_str(&self.warmup.to_string());
        o.push_str(",\"pointer_width\":");
        o.push_str(&self.pointer_width.to_string());
        o.push_str(",\"corpus_sha256\":");
        push_str(&mut o, &self.corpus_sha256);
        o.push_str(",\"scenarios\":[");
        for (i, s) in self.scenarios.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            push_str(&mut o, s);
        }
        o.push_str("],\"metrics\":{");
        for (i, (key, m)) in self.metrics.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            push_str(&mut o, key);
            o.push_str(":{\"kind\":");
            push_str(&mut o, m.kind.as_str());
            o.push_str(",\"unit\":");
            push_str(&mut o, m.unit);
            o.push_str(",\"better\":");
            push_str(&mut o, m.better.as_str());
            o.push_str(",\"value\":");
            push_num(&mut o, m.value);
            if let Some(median) = m.median {
                o.push_str(",\"median\":");
                push_num(&mut o, median);
            }
            o.push('}');
        }
        o.push_str("},\"unavailable\":");
        push_map(&mut o, &self.unavailable);
        o.push_str(",\"errors\":");
        push_map(&mut o, &self.errors);
        o.push_str(",\"unstable\":[");
        for (i, s) in self.unstable.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            push_str(&mut o, s);
        }
        o.push_str("]}");
        o
    }
}

fn push_map(o: &mut String, map: &BTreeMap<String, String>) {
    o.push('{');
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        push_str(o, k);
        o.push(':');
        push_str(o, v);
    }
    o.push('}');
}

/// A JSON number: integers without a fraction, others in Rust's shortest round-trip form,
/// non-finite values as `null`.
fn push_num(o: &mut String, x: f64) {
    if !x.is_finite() {
        o.push_str("null");
    } else if x.fract() == 0.0 && x.abs() < 9.007_199_254_740_992e15 {
        o.push_str(&format!("{x:.0}"));
    } else {
        o.push_str(&format!("{x}"));
    }
}

/// A JSON string with the escapes RFC 8259 requires.
fn push_str(o: &mut String, s: &str) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if u32::from(c) < 0x20 => o.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => o.push(c),
        }
    }
    o.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_strings() {
        let mut o = String::new();
        push_num(&mut o, 14.0);
        o.push(' ');
        push_num(&mut o, 312.5);
        o.push(' ');
        push_num(&mut o, f64::NAN);
        o.push(' ');
        push_num(&mut o, -0.25);
        assert_eq!(o, "14 312.5 null -0.25");
        let mut s = String::new();
        push_str(&mut s, "a\"b\\c\nไทย\u{1}");
        assert_eq!(s, "\"a\\\"b\\\\c\\nไทย\\u0001\"");
    }
}
