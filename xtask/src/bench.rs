//! `cargo xtask bench` (alias `bench-phase1`): the measurements and budget gates of phase 1
//! (phase-1 design §12) and phase 2 (phase-2 design §12).
//!
//! ```text
//! cargo xtask bench [--check] [--update-baseline] [--json] [--runs N]
//!                   [--no-shell] [--wall-advisory]
//!                   [--from <bench.json>] [--budgets <file>] [--baseline <file>]
//! ```
//!
//! 1. Builds `resincore-bench` (and `resincore-shell`, unless `--no-shell`) with the release
//!    profile, runs `resincore-bench all`, and measures `startup.version_ms`, `binary.size`
//!    and `dump.rss_peak_bytes` (peak RSS of `resincore dump` on the 1 MiB corpus) of the
//!    shipped binary, plus `mem.blank_rss` and `mem.static10_rss_mean` (peak RSS of
//!    `resincore render` on an empty page and on each static-10 page at 1280 x 800: the
//!    offscreen pipeline, without a window). `--from` reads a saved `resincore-bench` JSON
//!    instead. Unless `--no-shell` (as in `cargo xtask ci`), it also opens the browser window
//!    to measure `startup.first_frame_cold_ms` / `_warm_ms` (`first_frame.rs`; reported as
//!    unavailable when there is no display), and runs WP-LC's `tests/memory.rs` of `resincore-shell` in release for
//!    `mem.blank_total`, `mem.static10_tab_mean` and `mem.tabs20_total`.
//! 2. Compares with `benches/budgets.toml` (absolute limits) and
//!    `benches/baselines/phase-2.json` (deterministic values per pointer width) and prints
//!    a table. `--check` makes any failed gate an error; `--wall-advisory` turns failures
//!    of wall-clock gates into warnings (deterministic gates still fail).
//! 3. `--update-baseline` records the deterministic metrics of this run as the new
//!    baseline for this pointer width (the PR must say why).
//! 4. `--json` prints the whole result as JSON on stdout (the table goes to stderr), for
//!    `docs/benchmarks/phase-2.md`.
//!
//! `budgets.toml` is `key = number` lines under four sections: `[max]` and `[min]` (absolute
//! limits on the gated value), `[above_baseline_pct]` (may exceed the baseline by at most
//! this percentage) and `[baseline_band_pct]` (must stay within ± this percentage of the
//! baseline). A key ending in `.*` applies to every metric with that prefix. Metrics not
//! named there are reported for information only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs};

use serde_json::{Map, Value};

use crate::Result;

const BUDGETS: &str = "benches/budgets.toml";
const BASELINE: &str = "benches/baselines/phase-2.json";
const BENCH_SCHEMA: u64 = 1;
const STARTUP_RUNS: usize = 30;
/// Measured by xtask around the `resincore dump` process; a gate on Linux only (§12.2).
const RSS_KEY: &str = "dump.rss_peak_bytes";
/// Peak RSS of `resincore render` on an empty page (phase-2 design §12).
const BLANK_RSS_KEY: &str = "mem.blank_rss";
/// Mean peak RSS of `resincore render` over the static-10 pages.
const STATIC10_RSS_KEY: &str = "mem.static10_rss_mean";
/// Phase-3 memory budgets summed over every process (design §16.7, §17, ADR 0012): printed by
/// WP-LC's `apps/resincore-shell/tests/memory.rs` (real child processes, measured with the
/// per-process memory API of `resincore-platform`), run in release by [`mem_totals`].
const MEM_TOTAL_KEYS: [&str; 4] = [
    "mem.blank_total",
    "mem.static10_tab_mean",
    "mem.tabs20_total",
    "mem.jslight10_tab_mean",
];
/// Metrics that need a window: measured unless `--no-shell` or `--from`.
const FIRST_FRAME_KEYS: [&str; 2] = ["startup.first_frame_cold_ms", "startup.first_frame_warm_ms"];
/// How long the RSS measurement waits for `resincore dump` to finish its work.
const RSS_TIMEOUT: Duration = Duration::from_secs(60);

/// How a metric was measured (the `kind` field of `resincore-bench`'s JSON).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Wall-clock: noisy.
    Wall,
    /// Deterministic.
    Det,
    /// Measured by the operating system.
    Os,
}

/// One metric of a run.
#[derive(Clone, Debug, PartialEq)]
pub struct Measurement {
    /// How it was measured.
    pub kind: Kind,
    /// Unit for display.
    pub unit: String,
    /// The gated value (best run for wall-clock metrics).
    pub value: f64,
    /// Median run (wall-clock metrics).
    pub median: Option<f64>,
}

/// A parsed `resincore-bench` report plus the metrics `xtask` measures itself.
#[derive(Clone, Debug, Default)]
pub struct Bench {
    /// `target_pointer_width` of the measured build.
    pub pointer_width: u64,
    /// SHA-256 of the corpus the run used.
    pub corpus_sha256: String,
    /// Metrics by key.
    pub metrics: BTreeMap<String, Measurement>,
    /// Metrics that cannot be measured yet, with the reason.
    pub unavailable: BTreeMap<String, String>,
    /// Failed scenarios.
    pub errors: BTreeMap<String, String>,
    /// Deterministic metrics that changed between runs.
    pub unstable: BTreeSet<String>,
}

/// Parse the JSON printed by `resincore-bench`.
pub fn parse_bench(text: &str) -> Result<Bench> {
    let v: Value =
        serde_json::from_str(text.trim()).map_err(|e| format!("resincore-bench output: {e}"))?;
    let schema = v.get("schema").and_then(Value::as_u64);
    if schema != Some(BENCH_SCHEMA) {
        return Err(format!(
            "resincore-bench output has schema {schema:?}, expected {BENCH_SCHEMA}"
        ));
    }
    let strings = |field: &str| -> BTreeMap<String, String> {
        v.get(field)
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut metrics = BTreeMap::new();
    for (key, m) in v
        .get("metrics")
        .and_then(Value::as_object)
        .ok_or("resincore-bench output has no metrics object")?
    {
        let kind = match m.get("kind").and_then(Value::as_str) {
            Some("wall") => Kind::Wall,
            Some("det") => Kind::Det,
            Some("os") => Kind::Os,
            other => return Err(format!("{key}: unknown kind {other:?}")),
        };
        let value = m
            .get("value")
            .and_then(Value::as_f64)
            .ok_or_else(|| format!("{key}: no numeric value"))?;
        metrics.insert(
            key.clone(),
            Measurement {
                kind,
                unit: m
                    .get("unit")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                value,
                median: m.get("median").and_then(Value::as_f64),
            },
        );
    }
    Ok(Bench {
        pointer_width: v.get("pointer_width").and_then(Value::as_u64).unwrap_or(0),
        corpus_sha256: v
            .get("corpus_sha256")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        metrics,
        unavailable: strings("unavailable"),
        errors: strings("errors"),
        unstable: v
            .get("unstable")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// The four sections of `budgets.toml`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Budgets {
    /// Upper limits.
    pub max: BTreeMap<String, f64>,
    /// Lower limits.
    pub min: BTreeMap<String, f64>,
    /// Allowed percentage above the baseline.
    pub above_baseline_pct: BTreeMap<String, f64>,
    /// Allowed percentage either side of the baseline.
    pub baseline_band_pct: BTreeMap<String, f64>,
}

impl Budgets {
    fn sections(&self) -> [(&'static str, &BTreeMap<String, f64>); 4] {
        [
            ("max", &self.max),
            ("min", &self.min),
            ("above_baseline_pct", &self.above_baseline_pct),
            ("baseline_band_pct", &self.baseline_band_pct),
        ]
    }

    /// Every key or pattern named in any section.
    fn patterns(&self) -> BTreeSet<&str> {
        self.sections()
            .iter()
            .flat_map(|(_, m)| m.keys().map(String::as_str))
            .collect()
    }
}

/// Parse `budgets.toml` (the subset described in the module documentation).
pub fn parse_budgets(text: &str) -> Result<Budgets> {
    let mut b = Budgets::default();
    let mut section: Option<&mut BTreeMap<String, f64>> = None;
    for (n, raw) in text.lines().enumerate() {
        let n = n + 1;
        let line = match raw.find('#') {
            Some(i) => &raw[..i],
            None => raw,
        }
        .trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = Some(match name.trim() {
                "max" => &mut b.max,
                "min" => &mut b.min,
                "above_baseline_pct" => &mut b.above_baseline_pct,
                "baseline_band_pct" => &mut b.baseline_band_pct,
                other => return Err(format!("{BUDGETS}:{n}: unknown section [{other}]")),
            });
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("{BUDGETS}:{n}: expected key = number"))?;
        let key = key.trim();
        let key = key
            .strip_prefix('"')
            .and_then(|k| k.strip_suffix('"'))
            .unwrap_or(key);
        let value: f64 = value
            .trim()
            .replace('_', "")
            .parse()
            .map_err(|_| format!("{BUDGETS}:{n}: {value:?} is not a number"))?;
        let map = section
            .as_deref_mut()
            .ok_or_else(|| format!("{BUDGETS}:{n}: key outside a section"))?;
        if key.is_empty() || map.insert(key.to_owned(), value).is_some() {
            return Err(format!("{BUDGETS}:{n}: empty or repeated key {key:?}"));
        }
    }
    Ok(b)
}

/// The baseline of one pointer width.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Baseline {
    /// `rustc -V` of the toolchain that recorded it.
    pub rustc: String,
    /// Corpus the values belong to.
    pub corpus_sha256: String,
    /// Deterministic values by key.
    pub metrics: BTreeMap<String, f64>,
}

fn width_key(pointer_width: u64) -> String {
    format!("pointer_width_{pointer_width}")
}

/// The baseline for `pointer_width` in the baseline file, if there is one.
pub fn parse_baseline(text: &str, pointer_width: u64) -> Result<Option<Baseline>> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("{BASELINE}: {e}"))?;
    let Some(entry) = v.get(width_key(pointer_width)) else {
        return Ok(None);
    };
    let s = |f: &str| {
        entry
            .get(f)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let metrics = entry
        .get("metrics")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_f64().map(|x| (k.clone(), x)))
                .collect()
        })
        .unwrap_or_default();
    Ok(Some(Baseline {
        rustc: s("rustc"),
        corpus_sha256: s("corpus_sha256"),
        metrics,
    }))
}

/// Outcome of one row of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Every gate passed.
    Ok,
    /// No gate: information only.
    Info,
    /// A gate failed but only warns (`--wall-advisory`, unstable values).
    Warn,
    /// A gate failed.
    Fail,
    /// Not measured (code not merged yet, or skipped).
    Skip,
}

/// One row of the result table.
#[derive(Clone, Debug)]
pub struct Row {
    /// Metric key.
    pub key: String,
    /// Measured value, if any.
    pub value: Option<Measurement>,
    /// Human-readable gates, e.g. `<= 48`, `<= 19.95 (base 19 +5%)`.
    pub gates: Vec<String>,
    /// Outcome.
    pub status: Status,
    /// Why it failed, warned or was skipped.
    pub note: String,
}

/// Result of comparing a run with the budgets and the baseline.
#[derive(Clone, Debug, Default)]
pub struct Evaluation {
    /// One row per metric that is measured, gated or unavailable.
    pub rows: Vec<Row>,
    /// Failed gates (non-empty = `--check` fails).
    pub failures: Vec<String>,
    /// Problems that do not fail the check.
    pub warnings: Vec<String>,
}

fn matches(pattern: &str, key: &str) -> bool {
    match pattern.strip_suffix(".*") {
        Some(prefix) => key
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.')),
        None => pattern == key,
    }
}

fn lookup(map: &BTreeMap<String, f64>, key: &str) -> Option<f64> {
    map.get(key).copied().or_else(|| {
        map.iter()
            .filter(|(p, _)| p.ends_with(".*") && matches(p, key))
            .max_by_key(|(p, _)| p.len())
            .map(|(_, v)| *v)
    })
}

fn fmt_num(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{x:.0}")
    } else {
        let s = format!("{x:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Compare `bench` with `budgets` and `baseline`. Pure: the gate tests call it directly.
pub fn evaluate(
    bench: &Bench,
    budgets: &Budgets,
    baseline: Option<&Baseline>,
    wall_advisory: bool,
) -> Evaluation {
    let mut ev = Evaluation::default();
    for (scenario, error) in &bench.errors {
        ev.failures
            .push(format!("scenario {scenario} failed: {error}"));
    }
    let uses_baseline =
        !budgets.above_baseline_pct.is_empty() || !budgets.baseline_band_pct.is_empty();
    match baseline {
        None if uses_baseline => ev.failures.push(format!(
            "{BASELINE} has no entry for pointer width {}; run `cargo xtask bench --update-baseline`",
            bench.pointer_width
        )),
        Some(b) if b.corpus_sha256 != bench.corpus_sha256 => ev.failures.push(format!(
            "baseline was recorded for corpus {} but this run used {}; re-record the baseline",
            b.corpus_sha256, bench.corpus_sha256
        )),
        _ => {}
    }

    // Keys: every measured metric, plus every exact key named in the budgets.
    let mut keys: BTreeSet<String> = bench.metrics.keys().cloned().collect();
    keys.extend(bench.unavailable.keys().cloned());
    for pattern in budgets.patterns() {
        if pattern.ends_with(".*") {
            let any = keys.iter().any(|k| matches(pattern, k));
            if !any {
                ev.failures.push(format!(
                    "budget pattern {pattern} matches no metric of this run"
                ));
            }
        } else {
            keys.insert(pattern.to_owned());
        }
    }

    for key in keys {
        let max = lookup(&budgets.max, &key);
        let min = lookup(&budgets.min, &key);
        let above = lookup(&budgets.above_baseline_pct, &key);
        let band = lookup(&budgets.baseline_band_pct, &key);
        let gated = max.is_some() || min.is_some() || above.is_some() || band.is_some();
        let mut row = Row {
            key: key.clone(),
            value: bench.metrics.get(&key).cloned(),
            gates: Vec::new(),
            status: if gated { Status::Ok } else { Status::Info },
            note: String::new(),
        };
        let Some(m) = row.value.clone() else {
            row.gates.extend(max.map(|l| format!("<= {}", fmt_num(l))));
            row.gates.extend(min.map(|l| format!(">= {}", fmt_num(l))));
            if let Some(reason) = bench.unavailable.get(&key) {
                row.status = Status::Skip;
                row.note = reason.clone();
            } else {
                row.status = Status::Fail;
                row.note = "missing from the run (renamed or not recorded?)".into();
                ev.failures
                    .push(format!("{key}: budgeted but missing from the run"));
            }
            ev.rows.push(row);
            continue;
        };
        let mut problems: Vec<String> = Vec::new();
        let mut warn_only = false;
        if let Some(limit) = max {
            row.gates.push(format!("<= {}", fmt_num(limit)));
            if m.value > limit {
                problems.push(format!("{} > {}", fmt_num(m.value), fmt_num(limit)));
            }
        }
        if let Some(limit) = min {
            row.gates.push(format!(">= {}", fmt_num(limit)));
            if m.value < limit {
                problems.push(format!("{} < {}", fmt_num(m.value), fmt_num(limit)));
            }
        }
        if m.kind == Kind::Wall && wall_advisory && !problems.is_empty() {
            warn_only = true;
        }
        let mut baseline_problems: Vec<String> = Vec::new();
        if above.is_some() || band.is_some() {
            match baseline.and_then(|b| b.metrics.get(&key)) {
                None => baseline_problems
                    .push("no baseline value; run `cargo xtask bench --update-baseline`".into()),
                Some(&base) => {
                    if let Some(pct) = above {
                        let limit = base * (1.0 + pct / 100.0);
                        row.gates.push(format!(
                            "<= {} (base {} +{}%)",
                            fmt_num(limit),
                            fmt_num(base),
                            fmt_num(pct)
                        ));
                        if m.value > limit + 1e-9 {
                            baseline_problems.push(format!(
                                "{} is {:+.1}% over baseline {}",
                                fmt_num(m.value),
                                (m.value / base - 1.0) * 100.0,
                                fmt_num(base)
                            ));
                        } else if m.value < base * (1.0 - pct.max(1.0) / 100.0) {
                            row.note = format!(
                                "improved from baseline {}; consider --update-baseline",
                                fmt_num(base)
                            );
                        }
                    }
                    if let Some(pct) = band {
                        let delta = base.abs() * pct / 100.0;
                        row.gates
                            .push(format!("= {} ±{}%", fmt_num(base), fmt_num(pct)));
                        if (m.value - base).abs() > delta + 1e-9 {
                            baseline_problems.push(format!(
                                "{} differs from baseline {}",
                                fmt_num(m.value),
                                fmt_num(base)
                            ));
                        }
                    }
                }
            }
            if bench.unstable.contains(&key) {
                ev.warnings.push(format!(
                    "{key}: value changed between runs (not deterministic?)"
                ));
            }
        }
        if !baseline_problems.is_empty() {
            warn_only = false;
        }
        problems.extend(baseline_problems);
        if !problems.is_empty() {
            let text = problems.join("; ");
            row.note = text.clone();
            if warn_only {
                row.status = Status::Warn;
                ev.warnings
                    .push(format!("{key}: {text} (wall-clock, advisory)"));
            } else {
                row.status = Status::Fail;
                ev.failures.push(format!("{key}: {text}"));
            }
        }
        ev.rows.push(row);
    }
    ev
}

fn print_table(ev: &Evaluation, out: &mut dyn std::io::Write) -> std::io::Result<()> {
    writeln!(
        out,
        "{:<44} {:>18} {:>10} {:<42} status",
        "metric", "value", "median", "gate"
    )?;
    for r in &ev.rows {
        let (value, median) = match &r.value {
            Some(m) => (
                format!("{} {}", fmt_num(m.value), m.unit),
                m.median.map(fmt_num).unwrap_or_else(|| "-".into()),
            ),
            None => ("-".into(), "-".into()),
        };
        let status = match r.status {
            Status::Ok => "ok",
            Status::Info => "info",
            Status::Warn => "WARN",
            Status::Fail => "FAIL",
            Status::Skip => "skip",
        };
        let gate = if r.gates.is_empty() {
            "-".to_owned()
        } else {
            r.gates.join(", ")
        };
        let note = if r.note.is_empty() {
            String::new()
        } else {
            format!("  {}", r.note)
        };
        writeln!(
            out,
            "{:<44} {:>18} {:>10} {:<42} {status}{note}",
            r.key, value, median, gate
        )?;
    }
    Ok(())
}

struct Options {
    check: bool,
    update_baseline: bool,
    json: bool,
    no_shell: bool,
    wall_advisory: bool,
    runs: Option<String>,
    from: Option<PathBuf>,
    budgets: PathBuf,
    baseline: PathBuf,
}

fn parse_options(root: &Path, args: &[String]) -> Result<Options> {
    let mut o = Options {
        check: false,
        update_baseline: false,
        json: false,
        no_shell: false,
        wall_advisory: false,
        runs: None,
        from: None,
        budgets: root.join(BUDGETS),
        baseline: root.join(BASELINE),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match a.as_str() {
            "--check" => o.check = true,
            "--update-baseline" => o.update_baseline = true,
            "--json" => o.json = true,
            "--no-shell" => o.no_shell = true,
            "--wall-advisory" => o.wall_advisory = true,
            "--runs" => o.runs = Some(value("--runs")?),
            "--from" => o.from = Some(PathBuf::from(value("--from")?)),
            "--budgets" => o.budgets = PathBuf::from(value("--budgets")?),
            "--baseline" => o.baseline = PathBuf::from(value("--baseline")?),
            other => return Err(format!("bench: unknown option {other}")),
        }
    }
    Ok(o)
}

pub(crate) fn target_dir(root: &Path) -> PathBuf {
    env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|p| if p.is_absolute() { p } else { root.join(p) })
        .unwrap_or_else(|| root.join("target"))
}

pub(crate) fn exe(dir: &Path, name: &str) -> PathBuf {
    let plain = dir.join(name);
    if plain.is_file() {
        plain
    } else {
        dir.join(format!("{name}.exe"))
    }
}

fn command_line(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Wall-clock time of `bin --version` to exit: (min, median) in ms over 30 runs after one
/// warm-up run.
fn startup_ms(bin: &Path) -> Result<(f64, f64)> {
    let mut times: Vec<Duration> = Vec::with_capacity(STARTUP_RUNS);
    for i in 0..=STARTUP_RUNS {
        let start = Instant::now();
        let status = Command::new(bin)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("{}: {e}", bin.display()))?;
        let elapsed = start.elapsed();
        if !status.success() {
            return Err(format!("{} --version exited with {status}", bin.display()));
        }
        if i > 0 {
            times.push(elapsed);
        }
    }
    times.sort();
    let ms = |d: Duration| (d.as_secs_f64() * 1e3 * 1000.0).round() / 1000.0;
    Ok((ms(times[0]), ms(times[times.len() / 2])))
}

/// Peak RSS in bytes of the release `resincore dump <corpus>` (design §12.2). The outer
/// error means the run itself failed; the inner one that this OS gives no reading (the
/// metric is then reported unavailable with that reason).
///
/// The shell writes its own `VmHWM` on Linux when `RESINCORE_BENCH_REPORT` is set. With
/// `RESINCORE_BENCH_HOLD` it then waits for stdin to close, so on Windows the peak working
/// set of the still-running process can be read through PowerShell.
fn dump_rss(root: &Path, shell: &Path) -> Result<std::result::Result<f64, String>> {
    let corpus = resincore_testutil::corpus::try_build(
        &root.join("tests/data/static-10"),
        resincore_testutil::corpus::CORPUS_BYTES,
    )?;
    let dir = target_dir(root).join("bench");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let input = dir.join("corpus-1m.html");
    let output = dir.join("corpus-1m.txt");
    let report = dir.join("dump-report.txt");
    fs::write(&input, &corpus).map_err(|e| format!("{}: {e}", input.display()))?;
    let _ = fs::remove_file(&report);

    process_rss(
        shell,
        &[
            "dump".as_ref(),
            input.as_os_str(),
            "-o".as_ref(),
            output.as_os_str(),
        ],
        &report,
    )
}

/// Peak RSS in bytes of one run of `shell <args>`, which must call the shell's benchmark
/// hook (`RESINCORE_BENCH_REPORT`, `RESINCORE_BENCH_HOLD`). Errors as for [`dump_rss`].
fn process_rss(
    shell: &Path,
    args: &[&std::ffi::OsStr],
    report: &Path,
) -> Result<std::result::Result<f64, String>> {
    let _ = fs::remove_file(report);
    let what = args
        .iter()
        .map(|a| a.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    let mut child = Command::new(shell)
        .args(args)
        .env("RESINCORE_BENCH_REPORT", report)
        .env("RESINCORE_BENCH_HOLD", "1")
        .env_remove("RESINCORE_LOCALE")
        .env_remove("LC_ALL")
        .env_remove("LC_CTYPE")
        .env_remove("LANG")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", shell.display()))?;
    let started = Instant::now();
    let text = loop {
        if let Ok(t) = fs::read_to_string(report) {
            break Some(t);
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            break None;
        }
        if started.elapsed() > RSS_TIMEOUT {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let reading = match &text {
        None => None,
        Some(t) => match t.trim().strip_prefix("vmhwm_bytes ") {
            Some(n) => n.trim().parse::<f64>().ok().map(Ok),
            None if cfg!(windows) => Some(peak_working_set(child.id())),
            None => Some(Err(
                "no peak-RSS source on this OS (Linux VmHWM, Windows PeakWorkingSet64)".into(),
            )),
        },
    };
    drop(child.stdin.take());
    let status = child.wait().map_err(|e| e.to_string())?;
    let Some(reading) = reading else {
        return Err(format!(
            "`resincore {what}` did not report ({status}); run it by hand to see why"
        ));
    };
    if !status.success() {
        return Err(format!("`resincore {what}` exited with {status}"));
    }
    Ok(reading)
}

/// `mem.blank_rss` and `mem.static10_rss_mean`: peak RSS of `resincore render` on an empty
/// page and the mean over the static-10 pages, 1280 x 800 (errors as for [`dump_rss`]).
fn render_rss(root: &Path, shell: &Path) -> Result<std::result::Result<(f64, f64), String>> {
    let dir = target_dir(root).join("bench");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let report = dir.join("render-report.txt");
    let png = dir.join("render.png");
    let blank = dir.join("blank.html");
    fs::write(&blank, "").map_err(|e| format!("{}: {e}", blank.display()))?;
    let run = |page: &Path| {
        process_rss(
            shell,
            &[
                "render".as_ref(),
                page.as_os_str(),
                "--png".as_ref(),
                png.as_os_str(),
            ],
            &report,
        )
    };
    let blank_rss = match run(&blank)? {
        Ok(v) => v,
        Err(reason) => return Ok(Err(reason)),
    };
    let static10 = root.join("tests/data/static-10");
    let mut pages: Vec<PathBuf> = fs::read_dir(&static10)
        .map_err(|e| format!("{}: {e}", static10.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "html"))
        .collect();
    pages.sort();
    let mut total = 0.0;
    for page in &pages {
        match run(page)? {
            Ok(v) => total += v,
            Err(reason) => return Ok(Err(reason)),
        }
    }
    let _ = fs::remove_file(&png);
    Ok(Ok((blank_rss, total / pages.len().max(1) as f64)))
}

/// `PeakWorkingSet64` of process `pid`, read through PowerShell.
fn peak_working_set(pid: u32) -> std::result::Result<f64, String> {
    let script = format!("(Get-Process -Id {pid}).PeakWorkingSet64");
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run PowerShell to read the peak working set: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text.trim().parse::<f64>() {
        Ok(v) if out.status.success() && v > 0.0 => Ok(v),
        _ => Err(format!(
            "PowerShell gave no peak working set ({}): {}",
            out.status,
            text.trim()
        )),
    }
}

/// Run WP-LC's memory test in release and read its `mem.*` lines ([`MEM_TOTAL_KEYS`]).
fn mem_totals(root: &Path, cargo: &str) -> std::result::Result<Vec<(String, f64)>, String> {
    // `memory_of_blank_static10_and_twenty_tabs` and `memory_of_js_light_10`.
    let args = [
        "test",
        "--release",
        "-p",
        "resincore-shell",
        "--test",
        "memory",
        "--",
        "memory_of_",
        "--nocapture",
    ];
    eprintln!("bench: cargo {}", args.join(" "));
    let out = Command::new(cargo)
        .args(args)
        .current_dir(root)
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("cargo test: {e}"))?;
    let text = String::from_utf8_lossy(&out.stderr);
    let values = parse_mem_lines(&text);
    if values.len() == MEM_TOTAL_KEYS.len() {
        // A test that failed on a target still printed its figures: the gate reports it.
        Ok(values)
    } else {
        Err(format!(
            "tests/memory.rs printed {} of {} figures ({})",
            values.len(),
            MEM_TOTAL_KEYS.len(),
            out.status
        ))
    }
}

/// `mem.<key> <n> MB ...` lines of `tests/memory.rs`, as bytes (1 MB = 10^6 B, ADR 0012).
fn parse_mem_lines(text: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let (Some(key), Some(n), Some("MB")) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        if !MEM_TOTAL_KEYS.contains(&key) || out.iter().any(|(k, _)| k == key) {
            continue;
        }
        if let Ok(mb) = n.parse::<f64>() {
            out.push((key.to_owned(), (mb * 1e6).round()));
        }
    }
    out
}

/// Entry point of `cargo xtask bench` (and its alias `bench-phase1`).
pub fn run(root: &Path, args: &[String]) -> Result<()> {
    let o = parse_options(root, args)?;
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let release = target_dir(root).join("release");

    let raw = match &o.from {
        Some(path) => fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?,
        None => {
            let mut build = vec!["build", "--release", "-p", "resincore-bench"];
            if !o.no_shell {
                build.extend(["-p", "resincore-shell"]);
            }
            eprintln!("bench: cargo {}", build.join(" "));
            let status = Command::new(&cargo)
                .args(&build)
                .current_dir(root)
                .status()
                .map_err(|e| format!("cargo build: {e}"))?;
            if !status.success() {
                return Err(format!("cargo build failed ({status})"));
            }
            let bench = exe(&release, "resincore-bench");
            let root_str = root.to_str().ok_or("non-UTF-8 workspace path")?;
            let mut bench_args = vec!["all", "--root", root_str];
            if let Some(runs) = &o.runs {
                bench_args.extend(["--runs", runs.as_str()]);
            }
            let started = Instant::now();
            let out = Command::new(&bench)
                .args(&bench_args)
                .current_dir(root)
                .stderr(Stdio::inherit())
                .output()
                .map_err(|e| format!("{}: {e}", bench.display()))?;
            eprintln!(
                "bench: resincore-bench all took {:.1} s",
                started.elapsed().as_secs_f64()
            );
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            if text.trim().is_empty() {
                return Err(format!("resincore-bench printed nothing ({})", out.status));
            }
            text
        }
    };
    let mut bench = parse_bench(&raw)?;
    let bench_only = bench.clone();
    if o.no_shell || o.from.is_some() {
        for key in MEM_TOTAL_KEYS {
            bench.unavailable.insert(
                key.into(),
                "starts real child processes: not measured with --no-shell or --from; `cargo xtask bench`"
                    .into(),
            );
        }
        for key in FIRST_FRAME_KEYS {
            bench.unavailable.insert(
                key.into(),
                "opens a window: not measured with --no-shell or --from (`cargo xtask ci`); \
                 `cargo xtask bench` or `cargo xtask bench-startup --first-frame`"
                    .into(),
            );
        }
        for key in ["startup.version_ms", "binary.size"] {
            bench.unavailable.insert(
                key.into(),
                "not measured (--no-shell or --from); `cargo xtask ci` checks it".into(),
            );
        }
        for key in [RSS_KEY, BLANK_RSS_KEY, STATIC10_RSS_KEY] {
            bench.unavailable.insert(
                key.into(),
                "not measured (--no-shell or --from); needs the release `resincore`".into(),
            );
        }
    } else {
        let shell = exe(&release, "resincore");
        let (min, median) = startup_ms(&shell)?;
        bench.metrics.insert(
            "startup.version_ms".into(),
            Measurement {
                kind: Kind::Wall,
                unit: "ms".into(),
                value: min,
                median: Some(median),
            },
        );
        let size = fs::metadata(&shell)
            .map_err(|e| format!("{}: {e}", shell.display()))?
            .len();
        bench.metrics.insert(
            "binary.size".into(),
            Measurement {
                kind: Kind::Det,
                unit: "bytes".into(),
                value: size as f64,
                median: None,
            },
        );
        match render_rss(root, &shell)? {
            Ok((blank, mean)) => {
                for (key, value) in [(BLANK_RSS_KEY, blank), (STATIC10_RSS_KEY, mean)] {
                    bench.metrics.insert(
                        key.into(),
                        Measurement {
                            kind: Kind::Os,
                            unit: "bytes".into(),
                            value,
                            median: None,
                        },
                    );
                }
            }
            Err(reason) => {
                eprintln!("bench: mem.* skipped: {reason}");
                for key in [BLANK_RSS_KEY, STATIC10_RSS_KEY] {
                    bench.unavailable.insert(key.into(), reason.clone());
                }
            }
        }
        let page = root.join("tests/data/static-10/th-news.html");
        let profile = crate::first_frame::scratch_dir(&target_dir(root), "profile-full")?;
        crate::first_frame::full_profile(&profile)?;
        match crate::first_frame::measure(&shell, &page, &profile, 10)? {
            Ok(ff) => {
                for (key, value) in FIRST_FRAME_KEYS.iter().zip([ff.cold, ff.warm]) {
                    bench.metrics.insert(
                        (*key).into(),
                        Measurement {
                            kind: Kind::Wall,
                            unit: "ms".into(),
                            value: (value * 1000.0).round() / 1000.0,
                            median: Some((value * 1000.0).round() / 1000.0),
                        },
                    );
                }
            }
            Err(reason) => {
                eprintln!("bench: first-frame skipped: {reason}");
                for key in FIRST_FRAME_KEYS {
                    bench.unavailable.insert(key.into(), reason.clone());
                }
            }
        }
        match mem_totals(root, &cargo) {
            Ok(values) => {
                for (key, value) in values {
                    bench.metrics.insert(
                        key,
                        Measurement {
                            kind: Kind::Os,
                            unit: "bytes".into(),
                            value,
                            median: None,
                        },
                    );
                }
            }
            Err(reason) => {
                eprintln!("bench: mem totals skipped: {reason}");
                for key in MEM_TOTAL_KEYS {
                    bench.unavailable.insert(key.into(), reason.clone());
                }
            }
        }
        match dump_rss(root, &shell)? {
            Ok(bytes) => {
                bench.metrics.insert(
                    RSS_KEY.into(),
                    Measurement {
                        kind: Kind::Os,
                        unit: "bytes".into(),
                        value: bytes,
                        median: None,
                    },
                );
            }
            Err(reason) => {
                eprintln!("bench: {RSS_KEY} skipped: {reason}");
                bench.unavailable.insert(RSS_KEY.into(), reason);
            }
        }
    }

    let budgets_text =
        fs::read_to_string(&o.budgets).map_err(|e| format!("{}: {e}", o.budgets.display()))?;
    let mut budgets = parse_budgets(&budgets_text)?;
    if !cfg!(target_os = "linux") {
        // Peak working set on Windows and macOS counts other things than VmHWM: report only.
        for key in [RSS_KEY, BLANK_RSS_KEY, STATIC10_RSS_KEY] {
            budgets.max.remove(key);
        }
    }
    let baseline_text = match fs::read_to_string(&o.baseline) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", o.baseline.display())),
    };
    let baseline = match &baseline_text {
        Some(t) => parse_baseline(t, bench.pointer_width)?,
        None => None,
    };
    let rustc = command_line(
        &env::var("RUSTC").unwrap_or_else(|_| "rustc".into()),
        &["-V"],
    )
    .unwrap_or_default();

    if o.update_baseline {
        if !bench.errors.is_empty() {
            return Err(format!(
                "refusing to record a baseline from a run with errors: {:?}",
                bench.errors
            ));
        }
        let text = write_baseline(baseline_text.as_deref(), &bench_only, &rustc)?;
        if let Some(dir) = o.baseline.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        fs::write(&o.baseline, text).map_err(|e| format!("{}: {e}", o.baseline.display()))?;
        eprintln!(
            "bench: wrote the pointer-width-{} baseline to {}",
            bench.pointer_width,
            o.baseline.display()
        );
        return Ok(());
    }

    let mut ev = evaluate(&bench, &budgets, baseline.as_ref(), o.wall_advisory);
    let other_toolchain = baseline
        .as_ref()
        .filter(|b| !b.rustc.is_empty() && !rustc.is_empty() && b.rustc != rustc);
    if let Some(b) = other_toolchain {
        ev.warnings.push(format!(
            "baseline recorded with `{}`, this is `{rustc}`; allocation counts may shift \
             with the toolchain (update the baseline in the toolchain PR)",
            b.rustc
        ));
    }

    let mut table = Vec::new();
    print_table(&ev, &mut table).map_err(|e| e.to_string())?;
    let table = String::from_utf8_lossy(&table);
    if o.json {
        eprint!("{table}");
        println!("{}", result_json(root, &raw, &bench, &ev, &rustc)?);
    } else {
        print!("{table}");
    }
    for w in &ev.warnings {
        eprintln!("warning: {w}");
    }
    if ev.failures.is_empty() {
        eprintln!("bench: all gates passed");
        return Ok(());
    }
    for f in &ev.failures {
        eprintln!("gate failed: {f}");
    }
    if o.check {
        Err(format!("{} benchmark gate(s) failed", ev.failures.len()))
    } else {
        eprintln!("bench: (report only; pass --check to fail on these)");
        Ok(())
    }
}

/// The baseline file with the entry of `bench.pointer_width` replaced by `bench`'s
/// deterministic metrics; other widths are kept.
fn write_baseline(old: Option<&str>, bench: &Bench, rustc: &str) -> Result<String> {
    let mut file: Map<String, Value> = match old {
        Some(t) => serde_json::from_str(t).map_err(|e| format!("{BASELINE}: {e}"))?,
        None => Map::new(),
    };
    file.insert("schema".into(), Value::from(1));
    file.insert(
        "about".into(),
        Value::from(
            "Deterministic metrics (phases 1 and 2) per pointer width, written by \
             `cargo xtask bench --update-baseline`; gates in benches/budgets.toml.",
        ),
    );
    let mut metrics = Map::new();
    for (key, m) in &bench.metrics {
        if m.kind == Kind::Det {
            metrics.insert(key.clone(), json_num(m.value));
        }
    }
    let mut entry = Map::new();
    entry.insert("rustc".into(), Value::from(rustc));
    entry.insert(
        "corpus_sha256".into(),
        Value::from(bench.corpus_sha256.clone()),
    );
    entry.insert("metrics".into(), Value::Object(metrics));
    file.insert(width_key(bench.pointer_width), Value::Object(entry));
    let mut text = serde_json::to_string_pretty(&Value::Object(file)).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok(text)
}

fn json_num(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9e15 {
        Value::from(x as i64)
    } else {
        Value::from(x)
    }
}

/// `--json`: the raw `resincore-bench` object plus xtask's own metrics, the gate results and
/// the build identity (§12.3).
fn result_json(
    root: &Path,
    raw: &str,
    bench: &Bench,
    ev: &Evaluation,
    rustc: &str,
) -> Result<String> {
    let mut raw: Value = serde_json::from_str(raw.trim()).map_err(|e| e.to_string())?;
    if let Some(metrics) = raw.get_mut("metrics").and_then(Value::as_object_mut) {
        for key in [
            "startup.version_ms",
            "binary.size",
            RSS_KEY,
            BLANK_RSS_KEY,
            STATIC10_RSS_KEY,
        ] {
            if let Some(m) = bench.metrics.get(key) {
                let mut o = Map::new();
                let kind = match m.kind {
                    Kind::Wall => "wall",
                    Kind::Det => "det",
                    Kind::Os => "os",
                };
                o.insert("kind".into(), Value::from(kind));
                o.insert("unit".into(), Value::from(m.unit.clone()));
                o.insert("value".into(), json_num(m.value));
                if let Some(median) = m.median {
                    o.insert("median".into(), json_num(median));
                }
                metrics.insert(key.into(), Value::Object(o));
            }
        }
    }
    let commit = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    let mut gates = Map::new();
    for r in &ev.rows {
        let status = match r.status {
            Status::Ok => "ok",
            Status::Info => continue,
            Status::Warn => "warn",
            Status::Fail => "fail",
            Status::Skip => "skip",
        };
        gates.insert(r.key.clone(), Value::from(status));
    }
    let mut out = Map::new();
    out.insert("commit".into(), Value::from(commit));
    out.insert("rustc".into(), Value::from(rustc));
    out.insert("bench".into(), raw);
    out.insert("gates".into(), Value::Object(gates));
    out.insert("failures".into(), Value::from(ev.failures.clone()));
    out.insert("warnings".into(), Value::from(ev.warnings.clone()));
    serde_json::to_string_pretty(&Value::Object(out)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        crate::workspace_root()
    }

    fn det(value: f64) -> Measurement {
        Measurement {
            kind: Kind::Det,
            unit: "count".into(),
            value,
            median: None,
        }
    }

    #[test]
    fn reads_resincore_bench_json() {
        // Pinned by `crates/resincore-bench/tests/report_format.rs` on the writer side.
        let text =
            fs::read_to_string(root().join("crates/resincore-bench/tests/data/report-sample.json"))
                .expect("sample");
        let b = parse_bench(&text).expect("parse");
        assert_eq!(b.pointer_width, 64);
        assert_eq!(b.metrics.len(), 3);
        let mb = &b.metrics["tok.mb_s"];
        assert_eq!(
            (mb.kind, mb.value, mb.median),
            (Kind::Wall, 312.5, Some(300.25))
        );
        assert_eq!(b.metrics["tok.allocs"], det(19.0));
        assert_eq!(
            b.unavailable["tree.parse_1m_ms"],
            "needs \"parse_bytes\" (WP-E)"
        );
        assert_eq!(b.errors["inflate"], "cannot read C:\\x\\bomb.gz");
        assert!(b.unstable.contains("tok.allocs"));
        assert!(parse_bench("{\"schema\":2,\"metrics\":{}}").is_err());
        assert!(parse_bench("not json").is_err());
    }

    #[test]
    fn budgets_syntax() {
        let b = parse_budgets(
            "# c\n[max]\n\"a.b\" = 2_048 # bytes\nc = 1.5\n[min]\n\"d\" = 50\n\
             [above_baseline_pct]\n\"e.*\" = 5\n[baseline_band_pct]\nf = 0\n",
        )
        .expect("parse");
        assert_eq!(b.max["a.b"], 2048.0);
        assert_eq!(b.max["c"], 1.5);
        assert_eq!(b.min["d"], 50.0);
        assert_eq!(b.above_baseline_pct["e.*"], 5.0);
        assert_eq!(b.baseline_band_pct["f"], 0.0);
        assert!(parse_budgets("x = 1").is_err());
        assert!(parse_budgets("[nope]\n").is_err());
        assert!(parse_budgets("[max]\nx = y\n").is_err());
        assert!(parse_budgets("[max]\nx = 1\nx = 2\n").is_err());
    }

    #[test]
    fn real_budgets_parse() {
        let text = fs::read_to_string(root().join(BUDGETS)).expect("budgets.toml");
        let b = parse_budgets(&text).expect("parse");
        assert_eq!(b.min.get("tok.mb_s"), Some(&50.0));
        assert_eq!(b.max.get("binary.size"), Some(&14_680_064.0));
        assert_eq!(
            b.max.get("inflate.bomb_peak_live_bytes"),
            Some(&2_097_152.0)
        );
        assert_eq!(b.max.get(RSS_KEY), Some(&20_000_000.0));
    }

    #[test]
    fn patterns() {
        assert!(matches(
            "dom.naive.bytes_per_node.*",
            "dom.naive.bytes_per_node.th-news"
        ));
        assert!(!matches(
            "dom.naive.bytes_per_node.*",
            "dom.naive.bytes_per_node"
        ));
        assert!(!matches("dom.naive.*", "dom.naivety.x"));
        assert!(matches("tok.allocs", "tok.allocs"));
    }

    fn sample() -> (Bench, Budgets, Baseline) {
        let mut bench = Bench {
            pointer_width: 64,
            corpus_sha256: "c".into(),
            ..Bench::default()
        };
        bench.metrics.insert("tok.allocs".into(), det(100.0));
        bench.metrics.insert("tok.tokens".into(), det(5000.0));
        bench.metrics.insert(
            "tok.mb_s".into(),
            Measurement {
                kind: Kind::Wall,
                unit: "MB/s".into(),
                value: 80.0,
                median: Some(70.0),
            },
        );
        bench
            .unavailable
            .insert("tree.parse_1m_ms".into(), "needs WP-E".into());
        let budgets = parse_budgets(
            "[min]\n\"tok.mb_s\" = 50\n[max]\n\"tree.parse_1m_ms\" = 60\n\
             [above_baseline_pct]\n\"tok.allocs\" = 5\n[baseline_band_pct]\n\"tok.tokens\" = 0\n",
        )
        .expect("budgets");
        let mut baseline = Baseline {
            rustc: "r".into(),
            corpus_sha256: "c".into(),
            ..Baseline::default()
        };
        baseline.metrics.insert("tok.allocs".into(), 100.0);
        baseline.metrics.insert("tok.tokens".into(), 5000.0);
        (bench, budgets, baseline)
    }

    #[test]
    fn passing_run() {
        let (bench, budgets, baseline) = sample();
        let ev = evaluate(&bench, &budgets, Some(&baseline), false);
        assert!(ev.failures.is_empty(), "{:?}", ev.failures);
        let row = |k: &str| ev.rows.iter().find(|r| r.key == k).expect(k).status;
        assert_eq!(row("tok.allocs"), Status::Ok);
        assert_eq!(row("tree.parse_1m_ms"), Status::Skip);
    }

    /// §14.3 K: lowering a baseline by 6% must fail a +5% gate; 4% must not. A band of 0%
    /// fails on any change.
    #[test]
    fn gate_fails_when_baseline_lowered_6_percent() {
        let (bench, budgets, mut baseline) = sample();
        baseline.metrics.insert("tok.allocs".into(), 100.0 * 0.96);
        assert!(
            evaluate(&bench, &budgets, Some(&baseline), false)
                .failures
                .is_empty()
        );
        baseline.metrics.insert("tok.allocs".into(), 100.0 * 0.94);
        let ev = evaluate(&bench, &budgets, Some(&baseline), false);
        assert_eq!(ev.failures.len(), 1, "{:?}", ev.failures);
        assert!(ev.failures[0].starts_with("tok.allocs"));
        baseline.metrics.insert("tok.allocs".into(), 100.0);
        baseline.metrics.insert("tok.tokens".into(), 5001.0);
        let ev = evaluate(&bench, &budgets, Some(&baseline), false);
        assert_eq!(ev.failures.len(), 1, "{:?}", ev.failures);
        assert!(ev.failures[0].starts_with("tok.tokens"));
    }

    /// The same with the committed budgets and baseline: a run equal to the baseline passes
    /// every deterministic gate, and lowering every baseline value by 6% fails each one that
    /// has a `above_baseline_pct` gate of 5% or less.
    #[test]
    fn committed_baseline_gate_trips_at_6_percent() {
        let budgets = parse_budgets(&fs::read_to_string(root().join(BUDGETS)).expect("budgets"))
            .expect("parse");
        let text = fs::read_to_string(root().join(BASELINE)).expect("baseline");
        let baseline = parse_baseline(&text, 64)
            .expect("parse")
            .expect("64-bit baseline");
        let mut bench = Bench {
            pointer_width: 64,
            corpus_sha256: baseline.corpus_sha256.clone(),
            ..Bench::default()
        };
        for (k, v) in &baseline.metrics {
            bench.metrics.insert(k.clone(), det(*v));
        }
        // Wall-clock and xtask-measured gates are not part of this test.
        for pattern in budgets.patterns() {
            let key = match pattern.strip_suffix(".*") {
                Some(prefix) if !bench.metrics.keys().any(|k| matches(pattern, k)) => {
                    format!("{prefix}.mean")
                }
                Some(_) => continue,
                None => pattern.to_owned(),
            };
            if !bench.metrics.contains_key(&key) {
                bench.unavailable.insert(key, "not in test".into());
            }
        }
        let ev = evaluate(&bench, &budgets, Some(&baseline), false);
        assert!(ev.failures.is_empty(), "{:?}", ev.failures);

        let mut lowered = baseline.clone();
        for v in lowered.metrics.values_mut() {
            *v *= 0.94;
        }
        let ev = evaluate(&bench, &budgets, Some(&lowered), false);
        let gated: Vec<&String> = baseline
            .metrics
            .iter()
            .filter(|(k, v)| {
                **v > 0.0 && lookup(&budgets.above_baseline_pct, k).is_some_and(|p| p <= 5.0)
            })
            .map(|(k, _)| k)
            .collect();
        assert!(gated.len() >= 3, "{gated:?}");
        for key in gated {
            assert!(
                ev.failures
                    .iter()
                    .any(|f| f.starts_with(&format!("{key}:"))),
                "{key} did not fail: {:?}",
                ev.failures
            );
        }
    }

    #[test]
    fn wall_advisory_and_missing_metrics() {
        let (mut bench, budgets, baseline) = sample();
        bench.metrics.get_mut("tok.mb_s").expect("mb_s").value = 10.0;
        let strict = evaluate(&bench, &budgets, Some(&baseline), false);
        assert_eq!(strict.failures.len(), 1);
        let advisory = evaluate(&bench, &budgets, Some(&baseline), true);
        assert!(advisory.failures.is_empty());
        assert_eq!(advisory.warnings.len(), 1);

        // A budgeted metric that is neither measured nor unavailable fails.
        bench.unavailable.clear();
        let ev = evaluate(&bench, &budgets, Some(&baseline), true);
        assert!(
            ev.failures
                .iter()
                .any(|f| f.starts_with("tree.parse_1m_ms"))
        );

        // No baseline entry at all fails; scenario errors fail.
        let (mut bench, budgets, _) = sample();
        bench.errors.insert("tok".into(), "boom".into());
        let ev = evaluate(&bench, &budgets, None, false);
        assert!(ev.failures.len() >= 3, "{:?}", ev.failures);
    }

    #[test]
    fn baseline_round_trip_keeps_other_widths() {
        let (bench, _, _) = sample();
        let old =
            r#"{"pointer_width_32":{"rustc":"x","corpus_sha256":"c","metrics":{"tok.allocs":7}}}"#;
        let text = write_baseline(Some(old), &bench, "rustc 1.0").expect("write");
        let b64 = parse_baseline(&text, 64).expect("parse").expect("64");
        assert_eq!(b64.metrics["tok.allocs"], 100.0);
        assert!(
            !b64.metrics.contains_key("tok.mb_s"),
            "wall metrics are not baselined"
        );
        assert_eq!(b64.rustc, "rustc 1.0");
        let b32 = parse_baseline(&text, 32).expect("parse").expect("32");
        assert_eq!(b32.metrics["tok.allocs"], 7.0);
    }

    #[test]
    fn memory_test_lines_become_bytes() {
        let text = "noise
mem.blank_total 41.2 MB (browser 9.0 MB + ...)
                    mem.static10_tab_mean 3.5 MB (x)
mem.tabs20_total 120.0 MB after freeze
                    mem.tabs20_one_site_each 150.0 MB (estimate)
mem.blank_total 1 MB
";
        let v = parse_mem_lines(text);
        assert_eq!(
            v,
            vec![
                ("mem.blank_total".to_owned(), 41_200_000.0),
                ("mem.static10_tab_mean".to_owned(), 3_500_000.0),
                ("mem.tabs20_total".to_owned(), 120_000_000.0),
            ]
        );
    }
}
