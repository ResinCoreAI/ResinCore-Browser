//! `resincore-bench`: the phase 1 measurement scenarios (design §12).
//!
//! ```text
//! resincore-bench <scenario|all|list> [--runs N] [--warmup N] [--root DIR]
//! ```
//!
//! Prints one JSON object ([`report`]) on stdout. Each scenario runs in this process:
//! `--warmup` unmeasured runs (default 2), then `--runs` measured runs (default 9);
//! wall-clock metrics report the best and the median run, deterministic metrics the last
//! run. The binary installs [`AllocCounter`] as its global allocator and is built with the
//! release profile of the product by `cargo xtask bench-phase1`, which compares the output
//! with `benches/budgets.toml` and `benches/baselines/phase-1.json`.
//!
//! Adding a scenario: see [`scenarios`].

use std::path::PathBuf;

use resincore_testutil::alloc::AllocCounter;

pub mod harness;
pub mod report;
pub mod scenarios;

pub use harness::{Ctx, Data, Measured};
pub use report::{Better, Kind, Metric, Report};
pub use scenarios::{SCENARIOS, Scenario};

/// Default measured runs (design §12.1).
pub const DEFAULT_RUNS: u32 = 9;
/// Default warm-up runs (design §12.1).
pub const DEFAULT_WARMUP: u32 = 2;

/// Run the named scenarios and collect a report. `alloc` must be the process's global
/// allocator, or `None` (allocation metrics are then zero).
pub fn run(
    names: &[&str],
    runs: u32,
    warmup: u32,
    data: &Data,
    alloc: Option<&'static AllocCounter>,
) -> Report {
    let mut report = Report {
        runs: runs.max(1),
        warmup,
        pointer_width: usize::BITS,
        corpus_sha256: data
            .corpus()
            .map(resincore_testutil::sha256::sha256_hex)
            .unwrap_or_default(),
        ..Report::default()
    };
    for name in names {
        let Some(scenario) = scenarios::find(name) else {
            report
                .errors
                .insert((*name).to_owned(), "unknown scenario".to_owned());
            continue;
        };
        report.scenarios.push(scenario.name.to_owned());
        let mut ctx = Ctx::new(alloc, runs, warmup, data, &mut report);
        if let Err(e) = (scenario.run)(&mut ctx) {
            report.errors.insert(scenario.name.to_owned(), e);
        }
    }
    report
}

/// The command line. Returns the process exit code: 0 on success, 1 if a scenario failed
/// (the JSON is printed anyway), 2 on a usage error.
pub fn main_with(args: &[String], alloc: Option<&'static AllocCounter>) -> u8 {
    let usage = "usage: resincore-bench <scenario|all|list> [--runs N] [--warmup N] [--root DIR]";
    // The child of the cross-process IPC round trip (`scenarios::ipc`).
    if let [cmd, token] = args {
        if cmd == scenarios::ipc::ECHO_COMMAND {
            return scenarios::ipc::echo_child(token);
        }
    }
    let mut target: Option<&str> = None;
    let mut runs = DEFAULT_RUNS;
    let mut warmup = DEFAULT_WARMUP;
    let mut root = resincore_testutil::workspace_root();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        let parsed: Result<(), String> = match arg.as_str() {
            "--runs" => value("--runs").and_then(|v| {
                runs = v.parse().map_err(|_| format!("bad --runs {v}"))?;
                Ok(())
            }),
            "--warmup" => value("--warmup").and_then(|v| {
                warmup = v.parse().map_err(|_| format!("bad --warmup {v}"))?;
                Ok(())
            }),
            "--root" => value("--root").map(|v| root = PathBuf::from(v)),
            "-h" | "--help" => Err(String::new()),
            other if target.is_none() && !other.starts_with('-') => {
                target = Some(other);
                Ok(())
            }
            other => Err(format!("unexpected argument {other}")),
        };
        if let Err(e) = parsed {
            if !e.is_empty() {
                eprintln!("resincore-bench: {e}");
            }
            eprintln!("{usage}");
            return 2;
        }
    }
    let names: Vec<&str> = match target {
        Some("list") => {
            for s in SCENARIOS {
                println!("{:<8} {}", s.name, s.about);
            }
            return 0;
        }
        Some("all") => SCENARIOS.iter().map(|s| s.name).collect(),
        Some(name) if scenarios::find(name).is_some() => vec![name],
        Some(name) => {
            eprintln!("resincore-bench: unknown scenario {name} (try `list`)");
            return 2;
        }
        None => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let data = Data::load(&root);
    let report = run(&names, runs, warmup, &data, alloc);
    println!("{}", report.to_json());
    for (scenario, error) in &report.errors {
        eprintln!("resincore-bench: {scenario}: {error}");
    }
    u8::from(!report.errors.is_empty())
}
