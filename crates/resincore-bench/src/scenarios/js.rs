//! `js.*`: the JavaScript engine (phase-4 design §16, WP-BN4).
//!
//! - `js.realm_bytes` (det): heap bytes of a runtime with an empty realm (gate ≤ 1.5 MiB from
//!   WP-VM2).
//! - `js.parse_compile_1mb_ms` (wall): parse and compile about 1 MiB of a real bundle (the
//!   Vite and React 19 build of `resincore-browser/tests/data/vite-react`, copies wrapped in functions
//!   that never run), in a fresh runtime per run.
//! - `js.gc_pause_ms_p99` (wall): the longest of [`GC_SAMPLES`] full collections of a heap of
//!   about 32 MiB (the longest of 20 is at least the 95th percentile; reported as the p99
//!   budget's stand-in).
//! - `js.bench.<name>_ms` (wall, information): each `benches/js/<name>.js` with `driver.js`
//!   appended: the best of the driver's own rounds, which `cargo xtask bench-js` divides by
//!   QuickJS's time on the same files for `js.interp_ratio`.

use std::time::{Duration, Instant};

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits};

use crate::harness::{Ctx, round};
use crate::report::{Better, Kind, Metric};

/// The benchmarks of `benches/js`, in report order.
pub const BENCHES: &[&str] = &[
    "fib",
    "objects",
    "classes",
    "closures",
    "arrays",
    "strings",
    "regexp",
    "json",
    "collections",
    "octane-richards",
    "octane-deltablue",
    "octane-navier-stokes",
    "octane-crypto",
];

/// The files of benchmark `name` under `benches/js`, concatenated in this order before
/// `driver.js`: `octane-<x>` is Octane's `base.js`, its `<x>.js` and our `adapter.js`.
pub fn bench_files(name: &str) -> Vec<String> {
    match name.strip_prefix("octane-") {
        Some(x) => vec![
            "octane/base.js".to_owned(),
            format!("octane/{x}.js"),
            "octane/adapter.js".to_owned(),
        ],
        None => vec![format!("{name}.js")],
    }
}

/// Bytes of source for `js.parse_compile_1mb_ms`.
const PARSE_BYTES: usize = 1 << 20;
/// Heap the GC pause is measured on.
const GC_HEAP_BYTES: usize = 32 << 20;
/// Collections timed for `js.gc_pause_ms_p99`.
const GC_SAMPLES: usize = 20;

fn limits() -> RuntimeLimits {
    RuntimeLimits {
        max_heap_bytes: 512 << 20,
        ..RuntimeLimits::default()
    }
}

fn eval(rt: &mut Runtime, src: &str) -> Result<String, String> {
    match rt.eval_script(src) {
        Ok(v) => Ok(rt.display(v)),
        Err(EvalError::Thrown { message, .. }) => Err(format!("uncaught: {message}")),
        Err(e) => Err(format!("{e:?}")),
    }
}

fn wall(ctx: &mut Ctx<'_>, key: &str, best: Duration, median: Duration) {
    let ms = |d: Duration| round(d.as_secs_f64() * 1e3, 3);
    ctx.put(
        key,
        Metric {
            kind: Kind::Wall,
            unit: "ms",
            better: Better::Lower,
            value: ms(best),
            median: Some(ms(median)),
        },
    );
}

/// Measure the `js.*` metrics.
pub fn run(ctx: &mut Ctx<'_>) -> Result<(), String> {
    // An empty realm.
    let m = ctx.measure(|| Ok(Runtime::new(limits()).heap_bytes()))?;
    ctx.det("js.realm_bytes", "bytes", m.output as f64, m.output_stable);

    // About 1 MiB of a real bundle, parsed and compiled, never run.
    let bundle = ctx
        .data()
        .read("crates/resincore-browser/tests/data/vite-react/assets/index.js")?;
    let bundle = String::from_utf8(bundle).map_err(|_| "the Vite bundle is not UTF-8")?;
    let mut src = String::with_capacity(PARSE_BYTES + bundle.len());
    while src.len() < PARSE_BYTES {
        src.push_str("void function () {\n");
        src.push_str(&bundle);
        src.push_str("\n};\n");
    }
    let m = ctx.measure_prepared(
        || Ok(Runtime::new(limits())),
        |mut rt| eval(&mut rt, &src).map(|_| ()),
    )?;
    ctx.millis("js.parse_compile_1mb_ms", &m);
    ctx.det(
        "js.parse_compile_source_bytes",
        "bytes",
        src.len() as f64,
        true,
    );

    if cfg!(debug_assertions) {
        // Minutes in a debug build, and its figures say nothing about R1.
        for key in ["js.gc_pause_ms_p99", "js.gc_heap_bytes"]
            .into_iter()
            .map(str::to_owned)
            .chain(BENCHES.iter().map(|n| format!("js.bench.{n}_ms")))
        {
            ctx.unavailable(
                &key,
                "debug build: measured by the release `resincore-bench js`",
            );
        }
        return Ok(());
    }

    // Full collections of a heap of about 32 MiB of live objects, strings and arrays.
    let mut rt = Runtime::new(limits());
    eval(&mut rt, "var keep = [];")?;
    for round_ in 0..10_000 {
        if rt.heap_bytes() >= GC_HEAP_BYTES {
            break;
        }
        let chunk = format!(
            "for (var i = 0; i < 2000; i++) keep.push({{ id: i, name: 'n' + i + '-{round_}', \
             tags: [i, i + 1], next: keep[keep.length - 1] }});"
        );
        eval(&mut rt, &chunk)?;
    }
    let mut pauses = Vec::with_capacity(GC_SAMPLES);
    for _ in 0..GC_SAMPLES {
        let t = Instant::now();
        rt.collect_garbage();
        pauses.push(t.elapsed());
    }
    pauses.sort();
    let longest = pauses.last().copied().unwrap_or_default();
    let median = pauses.get(pauses.len() / 2).copied().unwrap_or_default();
    // The gated value is the longest pause, not the shortest.
    wall(ctx, "js.gc_pause_ms_p99", longest, median);
    ctx.det("js.gc_heap_bytes", "bytes", rt.heap_bytes() as f64, false);

    // The interpreter benchmarks.
    let driver = ctx.data().read("benches/js/driver.js")?;
    let driver = String::from_utf8(driver).map_err(|_| "driver.js is not UTF-8")?;
    for name in BENCHES {
        let mut src = String::new();
        for part in bench_files(name) {
            let file = ctx.data().read(&format!("benches/js/{part}"))?;
            let file = String::from_utf8(file).map_err(|_| format!("{part} is not UTF-8"))?;
            src.push_str(&file);
            src.push('\n');
        }
        src.push_str(&driver);
        let mut rt = Runtime::new(limits());
        let line = eval(&mut rt, &src).map_err(|e| format!("benches/js/{name}.js: {e}"))?;
        let ms: f64 = line
            .split(' ')
            .next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| format!("benches/js/{name}.js: driver gave {line:?}"))?;
        let d = Duration::from_secs_f64(ms / 1e3);
        wall(ctx, &format!("js.bench.{name}_ms"), d, d);
    }
    Ok(())
}
