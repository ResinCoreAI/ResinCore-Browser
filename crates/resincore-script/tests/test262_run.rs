//! test262 runtime runner (phase-4 design §13.1).
//!
//! Runs the vendored subset in `tests/data/test262/` (see its `SOURCE.md`): `test/language/**`,
//! `test/annexB/language/**` and the `test/built-ins/**` directories of the builtins the engine
//! implements, with the harness files from `harness/`.
//!
//! For each test:
//!
//! - harness: `assert.js` and `sta.js` (not for `raw`), `doneprintHandle.js` for `async`, then
//!   the files named by `includes:`; each runs as its own script in a fresh runtime that has
//!   the test host (`$262`, `print`);
//! - modes: `onlyStrict` → strict, `noStrict`/`raw` → sloppy, otherwise both; strict mode
//!   prefixes the test with `"use strict";`;
//! - `negative: { phase: parse | early }` must fail to compile; `negative: { phase: runtime }`
//!   must throw a value whose `constructor.name` is the named type; `async` tests must print
//!   `Test262:AsyncTestComplete`; `module` tests run as modules whose imports resolve against the importing file;
//! - tests whose `features` include one newer than ES2020 are out of scope and skipped.
//!
//! Known failures are listed with a reason in `tests/test262-run-expectations.txt`. The list is a
//! ratchet: a new failure fails the test, and so does a listed case that now passes.
//! `RESINCORE_WRITE_EXPECTATIONS=1` rewrites the list, with a reason derived from each failure.
//!
//! `RESINCORE_TEST262_DIR=<checkout>/test cargo test -p resincore-script --release --test
//! test262_run full_checkout -- --ignored --nocapture` runs every in-scope ES2020 test of an
//! upstream checkout (`language`, `annexB` and `built-ins`) and prints the pass counts per
//! directory; `RESINCORE_TEST262_FAILURES=<file>` writes the failures there.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use resincore_script::vm::{
    EvalError, HostGroup, HostId, HostState, ModuleSource, Runtime, RuntimeLimits,
};
use resincore_testutil::expect::Expectations;

#[path = "common/post_es2020.rs"]
mod post_es2020;
use post_es2020::POST_ES2020_FEATURES;

/// Per-test budget: enough for every passing test, small enough that a runaway loop costs
/// well under a second.
const MAX_STEPS: u64 = 20_000_000;
const MAX_HEAP: usize = 128 * 1024 * 1024;

fn data_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/test262")
}

fn expectations_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/test262-run-expectations.txt")
}

#[derive(Debug, Default, Clone)]
struct Meta {
    flags: Vec<String>,
    features: Vec<String>,
    includes: Vec<String>,
    negative_phase: Option<String>,
    negative_type: Option<String>,
}

impl Meta {
    fn has_flag(&self, f: &str) -> bool {
        self.flags.iter().any(|x| x == f)
    }
}

fn yaml_list(fm: &str, key: &str) -> Vec<String> {
    let mut lines = fm.lines();
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        let Some(rest) = t.strip_prefix(key).and_then(|r| r.strip_prefix(':')) else {
            continue;
        };
        if line.len() != t.len() {
            continue;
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
        includes: yaml_list(fm, "includes"),
        ..Meta::default()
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
            } else if let Some(p) = t.strip_prefix("type:") {
                meta.negative_type = Some(p.trim().to_string());
            }
        }
    }
    meta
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

/// Harness sources, loaded once.
struct Harness {
    dir: PathBuf,
    cache: Mutex<HashMap<String, Option<String>>>,
}

impl Harness {
    fn get(&self, name: &str) -> Option<String> {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.entry(name.to_string())
            .or_insert_with(|| std::fs::read_to_string(self.dir.join(name)).ok())
            .clone()
    }
}

fn describe(rt: &Runtime, e: &EvalError) -> String {
    match e {
        EvalError::Thrown { value, message } => {
            let ty = rt.constructor_name(*value).unwrap_or_default();
            let m = message.lines().next().unwrap_or("");
            if m.starts_with(&ty) {
                format!("threw {m}")
            } else {
                format!("threw {ty}: {m}")
            }
        }
        EvalError::Syntax(s) => format!("SyntaxError: {}", s.message),
        EvalError::Terminated(t) => format!("terminated: {t:?}"),
    }
}

/// Module host for the runner: specifiers resolve against the importing file's directory
/// (the test's directory for scripts); keys are paths relative to the test's directory;
/// loads read the file.
struct FileModules {
    dir: PathBuf,
}

impl HostState for FileModules {
    fn group(&self, _id: HostId) -> HostGroup {
        HostGroup::Free
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
    fn resolve_module(
        &mut self,
        specifier: &str,
        referrer: Option<&str>,
    ) -> Result<String, String> {
        // Keys are `/`-separated paths relative to the test's directory (`../x` allowed), so
        // that messages naming a module do not depend on where the checkout lives.
        let mut out: Vec<&str> = match referrer {
            Some(r) => {
                let mut v: Vec<&str> = r.split('/').collect();
                v.pop();
                v
            }
            None => Vec::new(),
        };
        for part in specifier.split('/') {
            match part {
                "" | "." => {}
                ".." if out.last().is_some_and(|l| *l != "..") => {
                    out.pop();
                }
                p => out.push(p),
            }
        }
        Ok(out.join("/"))
    }
    fn load_module(&mut self, key: &str) -> ModuleSource {
        match std::fs::read_to_string(self.dir.join(key)) {
            Ok(s) => ModuleSource::Ready(s),
            Err(e) => ModuleSource::Failed(e.to_string()),
        }
    }
}

/// Run one test in one mode; `None` on the expected outcome.
fn run_mode(h: &Harness, path: &Path, src: &str, meta: &Meta, strict: bool) -> Option<String> {
    let mut rt = Runtime::new(RuntimeLimits {
        max_steps: Some(MAX_STEPS),
        max_heap_bytes: MAX_HEAP,
        ..RuntimeLimits::default()
    });
    rt.set_random_seed(262);
    rt.install_test262_host();
    rt.set_host_state(Box::new(FileModules {
        dir: path.parent().map(Path::to_path_buf).unwrap_or_default(),
    }));
    let module = meta.has_flag("module");
    let raw = meta.has_flag("raw");
    let mut prelude: Vec<String> = Vec::new();
    if !raw {
        prelude.push("assert.js".into());
        prelude.push("sta.js".into());
    }
    if meta.has_flag("async") {
        prelude.push("doneprintHandle.js".into());
    }
    prelude.extend(meta.includes.iter().cloned());
    for name in &prelude {
        let Some(text) = h.get(name) else {
            return Some(format!("harness file {name} missing"));
        };
        if let Err(e) = rt.eval_script(&text) {
            return Some(format!("harness {name}: {}", describe(&rt, &e)));
        }
    }
    let text = if strict {
        format!("\"use strict\";\n{src}")
    } else {
        src.to_string()
    };
    let result = if module {
        let key = path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        rt.eval_module(&key, src)
            .map(|()| resincore_script::vm::Value::UNDEFINED)
    } else {
        rt.eval_script(&text)
    };
    let phase = meta.negative_phase.as_deref();
    // Module parse and link errors surface as a thrown SyntaxError.
    let result = match result {
        Err(EvalError::Thrown { value, .. })
            if module
                && matches!(phase, Some("parse" | "early" | "resolution"))
                && rt.constructor_name(value).as_deref() == Some("SyntaxError") =>
        {
            return None;
        }
        r => r,
    };
    match (phase, result) {
        (Some("parse" | "early" | "resolution"), Err(EvalError::Syntax(_))) => None,
        (Some("parse" | "early" | "resolution"), Ok(_)) => {
            Some("compiled, expected a SyntaxError".into())
        }
        (Some("parse" | "early" | "resolution"), Err(e)) => Some(format!(
            "expected an early SyntaxError, {}",
            describe(&rt, &e)
        )),
        (Some(_), Ok(_)) => Some(format!(
            "completed, expected {}",
            meta.negative_type.as_deref().unwrap_or("an exception")
        )),
        (Some(_), Err(EvalError::Thrown { value, message })) => {
            let ty = rt.constructor_name(value).unwrap_or_default();
            if Some(ty.as_str()) == meta.negative_type.as_deref() {
                None
            } else {
                Some(format!(
                    "threw {ty} ({}), expected {}",
                    message.lines().next().unwrap_or(""),
                    meta.negative_type.as_deref().unwrap_or("?")
                ))
            }
        }
        (Some(_), Err(e)) => Some(describe(&rt, &e)),
        (None, Ok(_)) => {
            if meta.has_flag("async") {
                let out = rt.take_printed();
                if out.iter().any(|l| l == "Test262:AsyncTestComplete") {
                    None
                } else {
                    Some(format!(
                        "async test did not complete: {}",
                        out.first().map(String::as_str).unwrap_or("no output")
                    ))
                }
            } else {
                None
            }
        }
        (None, Err(e)) => Some(describe(&rt, &e)),
    }
}

fn run_one(h: &Harness, path: &Path, src: &str, meta: &Meta) -> Option<String> {
    let modes: &[bool] = if meta.has_flag("onlyStrict") || meta.has_flag("module") {
        &[true]
    } else if meta.has_flag("noStrict") || meta.has_flag("raw") {
        &[false]
    } else {
        &[false, true]
    };
    let mut problems = Vec::new();
    for &strict in modes {
        if let Some(p) = run_mode(h, path, src, meta, strict) {
            problems.push(format!("{}: {p}", if strict { "strict" } else { "sloppy" }));
        }
    }
    if problems.is_empty() {
        None
    } else {
        Some(problems.join("; "))
    }
}

/// Features the engine does not implement yet: a failing test that uses one gets that as its
/// reason in the expectations file.
const MISSING_FEATURES: &[&str] = &[
    "SharedArrayBuffer",
    "Atomics",
    "globalThis",
    "cross-realm",
    "regexp-dotall",
    "regexp-lookbehind",
    "regexp-named-groups",
    "regexp-unicode-property-escapes",
    "Symbol.matchAll",
    "Symbol.match",
    "Symbol.replace",
    "Symbol.search",
    "Symbol.split",
    "String.prototype.matchAll",
    "IsHTMLDDA",
    "caller",
    "tail-call-optimization",
    "u180e",
    "Intl",
];

/// A short reason for the expectations file.
fn classify(meta: &Meta, failure: &str) -> String {
    for f in &meta.features {
        if MISSING_FEATURES.contains(&f.as_str()) && f != "globalThis" {
            return format!("feature not implemented yet: {f}");
        }
    }
    let f = failure.split("; ").next().unwrap_or(failure);
    let f = f
        .trim_start_matches("sloppy: ")
        .trim_start_matches("strict: ");
    let mut s: String = f.chars().take(160).collect();
    if s.len() < f.len() {
        s.push('…');
    }
    s.replace('\t', " ")
}

/// One result: the test's metadata and `None` when out of scope, else `Some(failure)`.
type Outcome = (Meta, Option<Option<String>>);

struct Case {
    id: String,
    path: PathBuf,
}

/// Run `cases` on worker threads; results in `cases` order.
fn run_cases(h: &Harness, cases: &[Case]) -> Vec<Outcome> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Outcome)>> = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .min(16);
    std::thread::scope(|s| {
        for _ in 0..workers {
            std::thread::Builder::new()
                .stack_size(16 * 1024 * 1024)
                .spawn_scoped(s, || {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(case) = cases.get(i) else {
                            break;
                        };
                        let (meta, r) = match std::fs::read_to_string(&case.path) {
                            Ok(src) => {
                                let meta = parse_meta(&src);
                                let skip = meta
                                    .features
                                    .iter()
                                    .any(|f| POST_ES2020_FEATURES.contains(&f.as_str()));
                                let r = if skip {
                                    None
                                } else {
                                    Some(run_one(h, &case.path, &src, &meta))
                                };
                                (meta, r)
                            }
                            Err(_) => (Meta::default(), None),
                        };
                        results
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push((i, (meta, r)));
                    }
                })
                .expect("spawn test262 worker");
        }
    });
    let mut r = results.into_inner().unwrap_or_else(|e| e.into_inner());
    r.sort_by_key(|x| x.0);
    r.into_iter().map(|(_, o)| o).collect()
}

fn collect(root: &Path, dirs: &[&str]) -> Vec<Case> {
    let mut files = Vec::new();
    for d in dirs {
        walk(&root.join(d), &mut files);
    }
    files
        .into_iter()
        .map(|p| Case {
            id: p
                .strip_prefix(root)
                .map(|x| x.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default(),
            path: p,
        })
        .collect()
}

const SUITE_DIRS: &[&str] = &["language", "annexB/language", "built-ins"];

/// Group key for the per-directory counts: `built-ins/Array`, `language/expressions`, ….
fn group(id: &str) -> String {
    let mut parts = id.split('/');
    let a = parts.next().unwrap_or("");
    let b = parts.next().unwrap_or("");
    if a == "annexB" {
        "annexB".into()
    } else {
        format!("{a}/{b}")
    }
}

fn print_groups(cases: &[Case], results: &[Outcome]) {
    let mut groups: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (c, (_, r)) in cases.iter().zip(results) {
        if let Some(r) = r {
            let g = groups.entry(group(&c.id)).or_default();
            g.1 += 1;
            if r.is_none() {
                g.0 += 1;
            }
        }
    }
    for (g, (p, t)) in &groups {
        eprintln!("  {g}: {p}/{t}");
    }
}

#[test]
fn test262_runtime_conformance() {
    let root = data_root();
    let h = Harness {
        dir: root.join("harness"),
        cache: Mutex::new(HashMap::new()),
    };
    let test_root = root.join("test");
    let cases = collect(&test_root, SUITE_DIRS);
    assert!(
        cases.len() > 1000,
        "test262 data missing under {}",
        test_root.display()
    );
    let results = run_cases(&h, &cases);
    let exp = Expectations::load(&expectations_path());
    let mut report = exp.report("test262 (runtime)");
    let mut failing: Vec<(String, String)> = Vec::new();
    let mut passed = 0usize;
    let mut total = 0usize;
    for (c, (meta, r)) in cases.iter().zip(&results) {
        match r {
            None => report.not_applicable(),
            Some(r) => {
                total += 1;
                if r.is_none() {
                    passed += 1;
                }
                if let Some(f) = r {
                    failing.push((c.id.clone(), classify(meta, f)));
                }
                report.record(&c.id, r.clone());
            }
        }
    }
    eprintln!(
        "test262 runtime (vendored subset): {passed}/{total} = {:.2}%",
        passed as f64 * 100.0 / total.max(1) as f64
    );
    print_groups(&cases, &results);
    if std::env::var_os("RESINCORE_WRITE_EXPECTATIONS").is_some() {
        let mut out = String::from(
            "# case-id<TAB>reason — known failures of the runtime test262 run (phase-4 design §13.1)\n",
        );
        for (id, reason) in &failing {
            let _ = writeln!(out, "{id}\t{reason}");
        }
        std::fs::write(expectations_path(), out).expect("write expectations");
        eprintln!("wrote {}", expectations_path().display());
        return;
    }
    report.finish();
}

/// Every in-scope ES2020 test of a full upstream checkout (see the module documentation).
#[test]
#[ignore = "needs a full test262 checkout"]
fn full_checkout() {
    let Some(dir) = std::env::var_os("RESINCORE_TEST262_DIR") else {
        eprintln!("RESINCORE_TEST262_DIR not set");
        return;
    };
    let test_root = PathBuf::from(dir);
    let h = Harness {
        dir: test_root.join("../harness"),
        cache: Mutex::new(HashMap::new()),
    };
    let only = std::env::var("RESINCORE_TEST262_ONLY").ok();
    let dirs: Vec<&str> = match &only {
        Some(d) => vec![d.as_str()],
        None => SUITE_DIRS.to_vec(),
    };
    let cases = collect(&test_root, &dirs);
    let results = run_cases(&h, &cases);
    let mut passed = 0usize;
    let mut total = 0usize;
    let mut failures = String::new();
    for (c, (meta, r)) in cases.iter().zip(&results) {
        if let Some(r) = r {
            total += 1;
            match r {
                None => passed += 1,
                Some(f) => {
                    let _ = writeln!(failures, "{}\t{}\t{f}", c.id, classify(meta, f));
                }
            }
        }
    }
    eprintln!(
        "full test262 (ES2020 in scope): {passed}/{total} = {:.2}%",
        passed as f64 * 100.0 / total.max(1) as f64
    );
    print_groups(&cases, &results);
    if let Some(out) = std::env::var_os("RESINCORE_TEST262_FAILURES") {
        std::fs::write(out, failures).expect("write failures");
    }
}

#[test]
fn frontmatter_parsing() {
    let m = parse_meta(
        "/*---\nincludes: [compareArray.js]\nflags: [onlyStrict]\nnegative:\n  phase: runtime\n  type: TypeError\n---*/\n",
    );
    assert_eq!(m.includes, ["compareArray.js"]);
    assert_eq!(m.negative_phase.as_deref(), Some("runtime"));
    assert_eq!(m.negative_type.as_deref(), Some("TypeError"));
}
