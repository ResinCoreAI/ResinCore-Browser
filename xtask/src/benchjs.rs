//! `cargo xtask bench-js`: the interpreter speed gate of M4.5 (phase-4 design §16, WP-BN4).
//!
//! ```text
//! cargo xtask bench-js [--qjs <path>] [--opt3] [--runs N]
//! ```
//!
//! 1. Builds the release `resincore-bench` (with `--opt3`: `resincore-script` at
//!    `opt-level = 3` instead of the product's `"s"`, in `target/bench-opt3`, to judge the
//!    cost of phase-4 design §21 item 8) and runs its `js` scenario.
//! 2. With `--qjs` (or `RESINCORE_QJS`), runs every `benches/js/<name>.js` with `driver.js`
//!    appended in QuickJS (`qjs <file>`), which prints "<best ms> <checksum>".
//! 3. Prints a table of both times, the ratio per file and `js.interp_ratio`: the geometric
//!    mean of our time ÷ QuickJS's time. Fails above [`MAX_INTERP_RATIO`].
//!
//! QuickJS is not part of the repository (phase-4 design §21 item 2: pinned, on the
//! developer's machine only); this is not run in CI.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::Result;
use crate::bench::{exe, target_dir};

/// M4.5: at most 3 times QuickJS's time (phase-4 design §16).
pub const MAX_INTERP_RATIO: f64 = 3.0;

/// The files of `benches/js` (the bench crate's `js::BENCHES`).
const BENCHES: &[&str] = &[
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

/// The files of benchmark `name` (the bench crate's `js::bench_files`).
fn bench_files(name: &str) -> Vec<String> {
    match name.strip_prefix("octane-") {
        Some(x) => vec![
            "octane/base.js".to_owned(),
            format!("octane/{x}.js"),
            "octane/adapter.js".to_owned(),
        ],
        None => vec![format!("{name}.js")],
    }
}

/// QuickJS times below this are clamped (a ratio over ~0 ms means nothing).
const MIN_QJS_MS: f64 = 1.0;

/// Run `cargo xtask bench-js`.
pub fn run(root: &Path, args: &[String]) -> Result<()> {
    let mut qjs: Option<PathBuf> = env::var_os("RESINCORE_QJS").map(PathBuf::from);
    let mut opt3 = false;
    let mut runs = "3".to_owned();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--qjs" => qjs = Some(PathBuf::from(it.next().ok_or("--qjs needs a path")?)),
            "--opt3" => opt3 = true,
            "--runs" => runs = it.next().ok_or("--runs needs a number")?.clone(),
            other => return Err(format!("bench-js: unknown option {other}")),
        }
    }

    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let target = if opt3 {
        target_dir(root).join("bench-opt3")
    } else {
        target_dir(root)
    };
    let mut build = Command::new(&cargo);
    build
        .args(["build", "--release", "-p", "resincore-bench"])
        .current_dir(root)
        .env("CARGO_TARGET_DIR", &target);
    if opt3 {
        build.args([
            "--config",
            "profile.release.package.resincore-script.opt-level=3",
            "--config",
            "profile.release.package.resincore-webapi.opt-level=3",
        ]);
    }
    eprintln!(
        "bench-js: cargo build --release -p resincore-bench{}",
        if opt3 {
            " (resincore-script opt-level 3)"
        } else {
            ""
        }
    );
    let status = build.status().map_err(|e| format!("cargo build: {e}"))?;
    if !status.success() {
        return Err(format!("cargo build failed ({status})"));
    }
    let bench = exe(&target.join("release"), "resincore-bench");
    let root_str = root.to_str().ok_or("non-UTF-8 workspace path")?;
    let out = Command::new(&bench)
        .args(["js", "--root", root_str, "--runs", &runs, "--warmup", "0"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("{}: {e}", bench.display()))?;
    if !out.status.success() {
        return Err(format!(
            "resincore-bench js failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let report: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("resincore-bench js output: {e}"))?;
    let metric = |key: &str| {
        report
            .get("metrics")
            .and_then(|m| m.get(key))
            .and_then(|m| m.get("value"))
            .and_then(Value::as_f64)
    };

    for key in [
        "js.realm_bytes",
        "js.parse_compile_1mb_ms",
        "js.gc_pause_ms_p99",
    ] {
        match metric(key) {
            Some(v) => println!("{key:<28} {v}"),
            None => println!("{key:<28} not measured"),
        }
    }

    let driver = fs::read_to_string(root.join("benches/js/driver.js"))
        .map_err(|e| format!("benches/js/driver.js: {e}"))?;
    let scratch = target.join("bench-js");
    if qjs.is_some() {
        fs::create_dir_all(&scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    }
    println!();
    println!(
        "{:<22} {:>10} {:>10} {:>8}",
        "benchmark", "ours ms", "qjs ms", "ratio"
    );
    let mut log_sum = 0.0;
    let mut n = 0u32;
    for name in BENCHES {
        let ours = metric(&format!("js.bench.{name}_ms"))
            .ok_or_else(|| format!("resincore-bench js did not report js.bench.{name}_ms"))?;
        let theirs = match &qjs {
            Some(q) => Some(run_qjs(q, root, &scratch, name, &driver)?),
            None => None,
        };
        match theirs {
            Some(t) => {
                let ratio = ours / t.max(MIN_QJS_MS);
                log_sum += ratio.ln();
                n += 1;
                println!("{name:<22} {ours:>10.1} {t:>10.1} {ratio:>8.2}");
            }
            None => println!("{name:<22} {ours:>10.1} {:>10} {:>8}", "-", "-"),
        }
    }
    println!();
    if n == 0 {
        println!("js.interp_ratio               not measured (give --qjs <path> or RESINCORE_QJS)");
        return Ok(());
    }
    let ratio = (log_sum / f64::from(n)).exp();
    println!("js.interp_ratio              {ratio:.2} (budget ≤ {MAX_INTERP_RATIO})");
    if ratio > MAX_INTERP_RATIO {
        return Err(format!(
            "js.interp_ratio {ratio:.2} is over the M4.5 budget of {MAX_INTERP_RATIO}"
        ));
    }
    Ok(())
}

/// QuickJS's best time for `benches/js/<name>.js` in milliseconds.
fn run_qjs(qjs: &Path, root: &Path, scratch: &Path, name: &str, driver: &str) -> Result<f64> {
    let mut src = String::new();
    for part in bench_files(name) {
        let text = fs::read_to_string(root.join("benches/js").join(&part))
            .map_err(|e| format!("benches/js/{part}: {e}"))?;
        src.push_str(&text);
        src.push('\n');
    }
    src.push_str(driver);
    let file = scratch.join(format!("{name}.js"));
    fs::write(&file, src).map_err(|e| format!("{}: {e}", file.display()))?;
    let out = Command::new(qjs)
        .arg(&file)
        .output()
        .map_err(|e| format!("{}: {e}", qjs.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return Err(format!(
            "qjs {name}.js failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    text.lines()
        .last()
        .and_then(|l| l.split(' ').next())
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| format!("qjs {name}.js printed {text:?}"))
}
