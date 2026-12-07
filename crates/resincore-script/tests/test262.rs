//! Parse-only test262 runner (phase-2 design §10, §11.1).
//!
//! Reads the vendored subset in `tests/data/test262/test/` (see its `SOURCE.md`):
//!
//! - `negative: { phase: parse }` (or the older `early`) must fail to parse;
//! - every other test must parse;
//! - `flags`: `module` → parsed as a module; `onlyStrict` → a script prefixed with
//!   `"use strict";`; `noStrict` and `raw` → a sloppy script as written; no flag → both a
//!   sloppy and a strict script. A test passes only if every mode gives the expected result;
//! - tests whose `features` include a feature newer than ES2020 are skipped and counted per
//!   feature (the vendored subset already leaves them out, so the count is normally zero).
//!
//! Known failures are listed with a reason in `tests/test262-expectations.txt`
//! (`resincore_testutil::expect`); `RESINCORE_WRITE_EXPECTATIONS=1` rewrites that list.
//! [`test262_pass_budget`] fails when fewer than 95% of the in-scope tests pass.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use resincore_script::{ParseLimits, parse_module, parse_script};
use resincore_testutil::expect::Expectations;

/// Features newer than ES2020 (test262 `features.txt`). A test using any is out of scope.
const POST_ES2020_FEATURES: &[&str] = &[
    // ES2021
    "logical-assignment-operators",
    "numeric-separator-literal",
    "Promise.any",
    "AggregateError",
    "WeakRef",
    "FinalizationRegistry",
    "String.prototype.replaceAll",
    // ES2022
    "class-fields-public",
    "class-fields-private",
    "class-methods-private",
    "class-static-fields-public",
    "class-static-fields-private",
    "class-static-methods-private",
    "class-static-block",
    "class-fields-private-in",
    "top-level-await",
    "error-cause",
    "Object.hasOwn",
    "Array.prototype.at",
    "String.prototype.at",
    "TypedArray.prototype.at",
    "regexp-match-indices",
    "arbitrary-module-namespace-names",
    // ES2023
    "hashbang",
    "array-find-from-last",
    "change-array-by-copy",
    "symbols-as-weakmap-keys",
    // ES2024
    "regexp-v-flag",
    "arraybuffer-transfer",
    "resizable-arraybuffer",
    "array-grouping",
    "promise-with-resolvers",
    "String.prototype.isWellFormed",
    "String.prototype.toWellFormed",
    "Atomics.waitAsync",
    // ES2025
    "import-attributes",
    "json-modules",
    "regexp-modifiers",
    "regexp-duplicate-named-groups",
    "set-methods",
    "iterator-helpers",
    "Float16Array",
    "promise-try",
    "RegExp.escape",
    // ES2026 and later, proposals
    "explicit-resource-management",
    "Math.sumPrecise",
    "Error.isError",
    "upsert",
    "uint8array-base64",
    "Array.fromAsync",
    "json-parse-with-source",
    "iterator-sequencing",
    "iterator-chunking",
    "iterator-includes",
    "joint-iteration",
    "Atomics.pause",
    "decorators",
    "source-phase-imports",
    "source-phase-imports-module-source",
    "import-defer",
    "export-defer",
    "import-text",
    "import-bytes",
    "immutable-arraybuffer",
    "nonextensible-applies-to-private",
    "await-dictionary",
    "error-stack-accessor",
    "Iterator.prototype.join",
    "ShadowRealm",
    "Temporal",
    "legacy-regexp",
    "canonical-tz",
];

/// Minimum share of in-scope tests that must pass.
const PASS_BUDGET: f64 = 0.95;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/test262/test")
}

/// Run against a full test262 checkout's `test/` directory instead of the vendored subset:
/// `RESINCORE_TEST262_DIR=<checkout>/test cargo test -p resincore-script --test test262 full -- --ignored`.
/// Failures go to the file named by `RESINCORE_TEST262_FAILURES` (default: stderr summary only).
#[test]
#[ignore = "needs a full test262 checkout"]
fn full_checkout() {
    let Some(dir) = std::env::var_os("RESINCORE_TEST262_DIR") else {
        eprintln!("RESINCORE_TEST262_DIR not set");
        return;
    };
    let root = PathBuf::from(dir);
    let mut files = Vec::new();
    walk(&root.join("language"), &mut files);
    walk(&root.join("annexB/language"), &mut files);
    let mut passed = 0usize;
    let mut total = 0usize;
    let mut failures = String::new();
    for path in &files {
        let Ok(src) = std::fs::read_to_string(path) else {
            continue;
        };
        let meta = parse_meta(&src);
        if meta
            .features
            .iter()
            .any(|f| POST_ES2020_FEATURES.contains(&f.as_str()))
        {
            continue;
        }
        total += 1;
        match run_one(&src, &meta) {
            None => passed += 1,
            Some(msg) => {
                let id = path
                    .strip_prefix(&root)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                failures.push_str(&format!("{id}\t{msg}\n"));
            }
        }
    }
    eprintln!(
        "full test262: {passed}/{total} = {:.2}%",
        passed as f64 * 100.0 / total.max(1) as f64
    );
    if let Some(out) = std::env::var_os("RESINCORE_TEST262_FAILURES") {
        std::fs::write(out, failures).expect("write failures");
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|e| e == "js")
            && !p.to_string_lossy().ends_with("_FIXTURE.js")
        {
            out.push(p);
        }
    }
}

/// The parts of a test's YAML frontmatter the runner needs.
#[derive(Debug, Default)]
struct Meta {
    flags: Vec<String>,
    features: Vec<String>,
    negative_phase: Option<String>,
}

fn yaml_list(fm: &str, key: &str) -> Vec<String> {
    let mut lines = fm.lines();
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        let Some(rest) = t.strip_prefix(key).and_then(|r| r.strip_prefix(':')) else {
            continue;
        };
        if line.len() != t.len() {
            continue; // nested key
        }
        let rest = rest.trim();
        if let Some(inner) = rest.strip_prefix('[') {
            let inner = inner.split(']').next().unwrap_or("");
            return inner
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        let mut out = Vec::new();
        for l in lines.by_ref() {
            let lt = l.trim();
            if let Some(item) = lt.strip_prefix('-') {
                out.push(item.trim().to_string());
            } else if lt.is_empty() {
                continue;
            } else {
                break;
            }
        }
        return out;
    }
    Vec::new()
}

fn parse_meta(src: &str) -> Meta {
    let fm = src
        .split_once("/*---")
        .and_then(|(_, rest)| rest.split_once("---*/"))
        .map(|(fm, _)| fm)
        .unwrap_or("");
    let mut meta = Meta {
        flags: yaml_list(fm, "flags"),
        features: yaml_list(fm, "features"),
        negative_phase: None,
    };
    let mut in_negative = false;
    for line in fm.lines() {
        let t = line.trim_start();
        if line.len() == t.len() {
            in_negative = t.starts_with("negative:");
            continue;
        }
        if in_negative {
            if let Some(p) = t.strip_prefix("phase:") {
                meta.negative_phase = Some(p.trim().to_string());
            }
        }
    }
    meta
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Sloppy,
    Strict,
    Module,
}

fn modes(meta: &Meta) -> Vec<Mode> {
    let has = |f: &str| meta.flags.iter().any(|x| x == f);
    if has("module") {
        vec![Mode::Module]
    } else if has("onlyStrict") {
        vec![Mode::Strict]
    } else if has("noStrict") || has("raw") {
        vec![Mode::Sloppy]
    } else {
        vec![Mode::Sloppy, Mode::Strict]
    }
}

/// `None` on the expected outcome, otherwise a description.
fn run_one(src: &str, meta: &Meta) -> Option<String> {
    let limits = ParseLimits::default();
    let negative = matches!(meta.negative_phase.as_deref(), Some("parse" | "early"));
    let mut problems = Vec::new();
    for mode in modes(meta) {
        let result = match mode {
            Mode::Sloppy => parse_script(src, &limits).map(|_| ()),
            Mode::Strict => parse_script(&format!("\"use strict\";\n{src}"), &limits).map(|_| ()),
            Mode::Module => parse_module(src, &limits).map(|_| ()),
        };
        match (negative, result) {
            (true, Ok(())) => problems.push(format!("{mode:?}: parsed, expected a SyntaxError")),
            (false, Err(e)) => problems.push(format!("{mode:?}: {e}")),
            _ => {}
        }
    }
    if problems.is_empty() {
        None
    } else {
        Some(problems.join("; "))
    }
}

struct Outcome {
    passed: usize,
    in_scope: usize,
}

fn run_suite(check_expectations: bool) -> Outcome {
    let root = data_dir();
    let mut files = Vec::new();
    walk(&root, &mut files);
    assert!(
        files.len() > 1000,
        "test262 data missing under {}",
        root.display()
    );
    let exp_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/test262-expectations.txt");
    let exp = if check_expectations {
        Expectations::load(&exp_path)
    } else {
        Expectations::empty()
    };
    let mut report = exp.report("test262 (parse-only)");
    let mut feature_skips: BTreeMap<String, usize> = BTreeMap::new();
    for path in &files {
        let id = path
            .strip_prefix(&root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let Ok(src) = std::fs::read_to_string(path) else {
            report.not_applicable();
            continue;
        };
        let meta = parse_meta(&src);
        let post: Vec<&String> = meta
            .features
            .iter()
            .filter(|f| POST_ES2020_FEATURES.contains(&f.as_str()))
            .collect();
        if !post.is_empty() {
            for f in post {
                *feature_skips.entry(f.clone()).or_default() += 1;
            }
            continue;
        }
        report.record(&id, run_one(&src, &meta));
    }
    for (f, n) in &feature_skips {
        eprintln!("skipped (feature newer than ES2020): {f}: {n}");
    }
    let outcome = Outcome {
        passed: report.passed,
        in_scope: report.total(),
    };
    if check_expectations {
        report.finish();
    }
    outcome
}

/// Every in-scope test behaves as expected, except the listed known failures.
#[test]
fn test262_parse_conformance() {
    run_suite(true);
}

/// At least 95% of the in-scope tests pass (known failures count as failures).
#[test]
fn test262_pass_budget() {
    let o = run_suite(false);
    let rate = o.passed as f64 / o.in_scope.max(1) as f64;
    eprintln!(
        "test262 pass rate: {}/{} = {:.2}%",
        o.passed,
        o.in_scope,
        rate * 100.0
    );
    assert!(
        rate >= PASS_BUDGET,
        "test262 pass rate {:.2}% is below the {:.0}% budget",
        rate * 100.0,
        PASS_BUDGET * 100.0
    );
}

#[test]
fn frontmatter_parsing() {
    let m = parse_meta(
        "/*---\nflags: [onlyStrict, module]\nfeatures:\n  - BigInt\n  - class\nnegative:\n  phase: parse\n  type: SyntaxError\n---*/\n",
    );
    assert_eq!(m.flags, ["onlyStrict", "module"]);
    assert_eq!(m.features, ["BigInt", "class"]);
    assert_eq!(m.negative_phase.as_deref(), Some("parse"));
}
