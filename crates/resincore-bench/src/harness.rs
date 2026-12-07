//! Measurement loop and the context every scenario receives.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use resincore_testutil::alloc::{AllocCounter, Usage};

use crate::report::{Better, Kind, Metric, Report};

/// Data shared by all scenarios, loaded once per process before any measurement.
#[derive(Debug)]
pub struct Data {
    root: PathBuf,
    corpus: Result<Vec<u8>, String>,
}

impl Data {
    /// Load the shared data from the workspace at `root`.
    pub fn load(root: &Path) -> Data {
        let corpus = resincore_testutil::corpus::try_build(
            &root.join("tests/data/static-10"),
            resincore_testutil::corpus::CORPUS_BYTES,
        );
        Data {
            root: root.to_path_buf(),
            corpus,
        }
    }

    /// The 1 MiB corpus of `resincore_testutil::corpus::bench_1m`.
    pub fn corpus(&self) -> Result<&[u8], String> {
        self.corpus.as_deref().map_err(Clone::clone)
    }

    /// A path inside the workspace.
    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    /// Read a file inside the workspace.
    pub fn read(&self, relative: &str) -> Result<Vec<u8>, String> {
        let path = self.path(relative);
        std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    }
}

/// Result of [`Ctx::measure`].
#[derive(Clone, Debug)]
pub struct Measured<T> {
    /// Fastest measured run.
    pub min: Duration,
    /// Median measured run.
    pub median: Duration,
    /// Heap activity of the last run (all zero when no counting allocator is installed).
    pub usage: Usage,
    /// Whether every measured run had the same [`Usage`].
    pub usage_stable: bool,
    /// Value returned by the last run.
    pub output: T,
    /// Whether every measured run returned the same value.
    pub output_stable: bool,
}

/// What a scenario uses to measure and to record metrics.
pub struct Ctx<'a> {
    alloc: Option<&'static AllocCounter>,
    runs: u32,
    warmup: u32,
    data: &'a Data,
    report: &'a mut Report,
}

impl<'a> Ctx<'a> {
    /// A context that writes into `report`. `alloc` must be the process's
    /// `#[global_allocator]` (or `None`, which reports zero allocations).
    pub fn new(
        alloc: Option<&'static AllocCounter>,
        runs: u32,
        warmup: u32,
        data: &'a Data,
        report: &'a mut Report,
    ) -> Self {
        Ctx {
            alloc,
            runs: runs.max(1),
            warmup,
            data,
            report,
        }
    }

    /// Shared data (corpus, workspace files).
    pub fn data(&self) -> &'a Data {
        self.data
    }

    /// The counting allocator, for scenarios that read it inside a measured closure.
    pub fn alloc(&self) -> Option<&'static AllocCounter> {
        self.alloc
    }

    /// Run `f` `warmup` times unmeasured, then `runs` times measured (design §12.1).
    ///
    /// Every run is timed and its heap activity counted; the allocator counters are reset
    /// before each run, so `f` should build its state from scratch to make the counts
    /// meaningful. Errors stop the measurement.
    pub fn measure<T: PartialEq>(
        &mut self,
        mut f: impl FnMut() -> Result<T, String>,
    ) -> Result<Measured<T>, String> {
        self.measure_prepared(|| Ok(()), |()| f())
    }

    /// Like [`Ctx::measure`], with `setup` run before every run, outside the time and the
    /// allocation counts; its result is handed to `f` (e.g. a file restored to its damaged
    /// state before each open).
    pub fn measure_prepared<S, T: PartialEq>(
        &mut self,
        mut setup: impl FnMut() -> Result<S, String>,
        mut f: impl FnMut(S) -> Result<T, String>,
    ) -> Result<Measured<T>, String> {
        for _ in 0..self.warmup {
            let s = setup()?;
            std::hint::black_box(f(s)?);
        }
        let mut times = Vec::with_capacity(self.runs as usize);
        let mut last: Option<(T, Usage)> = None;
        let mut usage_stable = true;
        let mut output_stable = true;
        for _ in 0..self.runs {
            let s = setup()?;
            let (result, usage, elapsed) = match self.alloc {
                Some(alloc) => {
                    alloc.reset();
                    let before = alloc.snapshot();
                    let start = Instant::now();
                    let result = f(s);
                    let elapsed = start.elapsed();
                    let usage = alloc.snapshot().since(&before);
                    (result, usage, elapsed)
                }
                None => {
                    let start = Instant::now();
                    let result = f(s);
                    (result, Usage::default(), start.elapsed())
                }
            };
            let output = std::hint::black_box(result?);
            times.push(elapsed);
            if let Some((prev, prev_usage)) = &last {
                usage_stable &= *prev_usage == usage;
                output_stable &= *prev == output;
            }
            last = Some((output, usage));
        }
        times.sort();
        let (output, usage) = last.ok_or("no measured run")?;
        Ok(Measured {
            min: times.first().copied().unwrap_or_default(),
            median: times.get(times.len() / 2).copied().unwrap_or_default(),
            usage,
            usage_stable,
            output,
            output_stable,
        })
    }

    /// Record a wall-clock throughput: `bytes` processed per run, in MB/s (10^6 bytes).
    pub fn throughput<T>(&mut self, key: &str, bytes: u64, m: &Measured<T>) {
        let rate = |d: Duration| {
            let s = d.as_secs_f64();
            if s > 0.0 { bytes as f64 / s / 1e6 } else { 0.0 }
        };
        self.put(
            key,
            Metric {
                kind: Kind::Wall,
                unit: "MB/s",
                better: Better::Higher,
                value: round(rate(m.min), 1),
                median: Some(round(rate(m.median), 1)),
            },
        );
    }

    /// Record a wall-clock duration in milliseconds.
    pub fn millis<T>(&mut self, key: &str, m: &Measured<T>) {
        let ms = |d: Duration| round(d.as_secs_f64() * 1e3, 3);
        self.put(
            key,
            Metric {
                kind: Kind::Wall,
                unit: "ms",
                better: Better::Lower,
                value: ms(m.min),
                median: Some(ms(m.median)),
            },
        );
    }

    /// Record a deterministic value (smaller is better). If `stable` is false the key is
    /// also listed as unstable, which `xtask` reports.
    pub fn det(&mut self, key: &str, unit: &'static str, value: f64, stable: bool) {
        if !stable {
            self.report.unstable.insert(key.to_owned());
        }
        self.put(
            key,
            Metric {
                kind: Kind::Det,
                unit,
                better: Better::Lower,
                value,
                median: None,
            },
        );
    }

    /// Record the usual allocation metrics of a measurement under `prefix`:
    /// `<prefix>.allocs`, `<prefix>.alloc_bytes` and `<prefix>.peak_live_bytes`.
    pub fn alloc_metrics<T>(&mut self, prefix: &str, m: &Measured<T>) {
        let stable = m.usage_stable;
        self.det(
            &format!("{prefix}.allocs"),
            "count",
            m.usage.allocs as f64,
            stable,
        );
        self.det(
            &format!("{prefix}.alloc_bytes"),
            "bytes",
            m.usage.bytes_allocated as f64,
            stable,
        );
        self.det(
            &format!("{prefix}.peak_live_bytes"),
            "bytes",
            m.usage.peak_live_bytes as f64,
            stable,
        );
    }

    /// Record a metric that cannot be measured yet and why (e.g. its crate is not merged).
    pub fn unavailable(&mut self, key: &str, reason: &str) {
        self.report
            .unavailable
            .insert(key.to_owned(), reason.to_owned());
    }

    /// Record an arbitrary metric.
    pub fn put(&mut self, key: &str, metric: Metric) {
        self.report.metrics.insert(key.to_owned(), metric);
    }
}

/// Round to `digits` decimal places (keeps the JSON readable; well below run-to-run noise).
pub fn round(x: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    (x * f).round() / f
}
