//! Engine limits (phase-4 design §14.1): every limit ends a hostile script with an error or a
//! termination, never a panic or a stack overflow, on a 1 MiB thread in debug builds. Also a
//! deterministic mutation smoke run over the vendored test262 sources (what the `js_eval`
//! fuzz target does, without libFuzzer).

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits, Termination};

/// Run `f` on a thread with a 1 MiB stack.
fn small_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("no panic, no stack overflow");
}

fn outcome(src: &str, limits: RuntimeLimits) -> String {
    let mut rt = Runtime::new(limits);
    let r = rt.eval_script(src);
    match r {
        Ok(v) => rt.display(v),
        Err(EvalError::Thrown { message, .. }) => format!("throws {message}"),
        Err(EvalError::Syntax(e)) => format!("syntax {:?}", e.kind),
        Err(EvalError::Terminated(t)) => format!("terminated {t:?}"),
    }
}

#[test]
fn deep_js_recursion_is_a_range_error() {
    small_stack(|| {
        let got = outcome(
            "function f(n) { return f(n + 1) } f(0)",
            RuntimeLimits::default(),
        );
        assert_eq!(got, "throws RangeError: Maximum call stack size exceeded");
        // Recursion through builtins (native → JS → native …) is bounded by the native depth.
        let got = outcome(
            "function f() { return [1].map(f) } f()",
            RuntimeLimits::default(),
        );
        assert_eq!(got, "throws RangeError: Maximum call stack size exceeded");
        let got = outcome(
            "var o = {}; o.toString = function () { return String(this) }; String(o)",
            RuntimeLimits::default(),
        );
        assert_eq!(got, "throws RangeError: Maximum call stack size exceeded");
        let got = outcome(
            "var o = { get x() { return this.x } }; o.x",
            RuntimeLimits::default(),
        );
        assert_eq!(got, "throws RangeError: Maximum call stack size exceeded");
    });
}

#[test]
fn deep_source_nesting_is_bounded() {
    small_stack(|| {
        for (open, close) in [("(", ")"), ("[", "]"), ("({a:", "})"), ("!(", ")")] {
            let n = 200;
            let src = format!("{}1{}", open.repeat(n), close.repeat(n));
            let got = outcome(&src, RuntimeLimits::default());
            assert!(!got.starts_with("terminated"), "{open}: {got}");
            let src = format!("{}1{}", open.repeat(100_000), close.repeat(100_000));
            assert_eq!(
                outcome(&src, RuntimeLimits::default()),
                "syntax NestingTooDeep"
            );
        }
        // Flat chains are iterative in the parser and the compiler.
        let src = format!("0{}", " + 1".repeat(50_000));
        assert_eq!(outcome(&src, RuntimeLimits::default()), "50000");
        let src = format!("var a = {{}}; a{}", ".b".repeat(20_000));
        assert!(outcome(&src, RuntimeLimits::default()).starts_with("throws TypeError"));
        let src = format!("{}0", "if (1) ".repeat(150));
        assert_eq!(outcome(&src, RuntimeLimits::default()), "0");
    });
}

#[test]
fn deep_data_is_bounded() {
    small_stack(|| {
        let deep_array = "var a = []; for (var i = 0; i < 100000; i++) a = [a];";
        let got = outcome(
            &format!("{deep_array} JSON.stringify(a).length"),
            RuntimeLimits::default(),
        );
        assert_eq!(got, "throws RangeError: JSON nesting too deep");
        let got = outcome(
            &format!("{deep_array} String(a).length"),
            RuntimeLimits::default(),
        );
        assert_eq!(got, "throws RangeError: Maximum call stack size exceeded");
        let got = outcome(
            "JSON.parse('['.repeat(100000) + ']'.repeat(100000)).length",
            RuntimeLimits::default(),
        );
        assert_eq!(got, "1");
        let got = outcome(
            "var p = {}; for (var i = 0; i < 100000; i++) p = Object.create(p); p.x",
            RuntimeLimits::default(),
        );
        assert_eq!(got, "undefined");
    });
}

#[test]
fn strings_and_heap_are_bounded() {
    small_stack(|| {
        let got = outcome(
            "var s = 'x'; while (true) s += s;",
            RuntimeLimits::default(),
        );
        assert!(
            got == "throws RangeError: Invalid string length" || got == "terminated OutOfMemory",
            "{got}"
        );
        assert_eq!(
            outcome("'ab'.repeat(2 ** 40)", RuntimeLimits::default()),
            "throws RangeError: Invalid string length"
        );
        let got = outcome(
            "var a = []; while (true) a.push(new Array(1000).fill(1));",
            RuntimeLimits {
                max_heap_bytes: 32 * 1024 * 1024,
                ..RuntimeLimits::default()
            },
        );
        assert_eq!(got, "terminated OutOfMemory");
        let got = outcome(
            "var a = []; a.length = 4294967295; a.push(1)",
            RuntimeLimits::default(),
        );
        assert!(
            got.starts_with("throws TypeError") || got.starts_with("throws RangeError"),
            "{got}"
        );
    });
}

#[test]
fn steps_and_interrupt_end_loops() {
    small_stack(|| {
        let limits = RuntimeLimits {
            max_steps: Some(1_000_000),
            ..RuntimeLimits::default()
        };
        for src in [
            "while (true) {}",
            "for (;;) { try { continue } finally {} }",
            "function f() { f() } while (true) { try { f() } catch (e) {} }",
            "[1, 2, 3].sort(function () { while (true) {} })",
            "var a = new Array(1e6).fill(0); while (true) a.indexOf(1);",
        ] {
            assert_eq!(
                outcome(src, limits.clone()),
                "terminated StepLimit",
                "{src}"
            );
        }
    });
    let mut rt = Runtime::new(RuntimeLimits::default());
    let flag = rt.interrupt_handle();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    match rt.eval_script("while (true) {}") {
        Err(EvalError::Terminated(Termination::Interrupted)) => {}
        other => panic!("expected an interrupt, got {other:?}"),
    }
    t.join().expect("join");
    // A new run clears the flag.
    assert!(rt.eval_script("1").is_ok());
}

/// xorshift for the deterministic mutations.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const SNIPPETS: &[&str] = &[
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    ";",
    ",",
    "=>",
    "=",
    "...",
    "?.",
    "??",
    "function f(){",
    "class C extends Array{",
    "super.x",
    "new.target",
    "this",
    "arguments",
    "eval('x')",
    "with({}){",
    "try{",
    "}finally{",
    "throw 1;",
    "yield",
    "async ",
    "let ",
    "const x=",
    "var x;",
    "delete x;",
    "x++",
    "typeof x",
    "`${",
    "/a/g",
    "0x10",
    "1e308*10",
    "'\\u{10ffff}'",
    "Symbol()",
    "Object.defineProperty(this,'x',{get(){return 1}})",
    "Array.prototype.push.call(this, 1)",
    "JSON.parse('[1]')",
    "for(let i in this){",
    "for(const v of 'ab'){",
    "label: ",
    "break;",
    "continue;",
    "return;",
    "debugger;",
];

#[test]
fn mutation_smoke() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/test262/test/language/expressions");
    let mut files = Vec::new();
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "js") {
                files.push(p);
            }
        }
    }
    files.sort();
    assert!(!files.is_empty());
    let iterations = if cfg!(debug_assertions) { 300 } else { 5_000 };
    small_stack(move || {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..iterations {
            let path = &files[rng.below(files.len())];
            let Ok(mut src) = std::fs::read_to_string(path) else {
                continue;
            };
            for _ in 0..1 + rng.below(4) {
                let mut at = rng.below(src.len() + 1);
                while !src.is_char_boundary(at) {
                    at -= 1;
                }
                match rng.below(3) {
                    0 => src.insert_str(at, SNIPPETS[rng.below(SNIPPETS.len())]),
                    1 => {
                        let mut end = (at + rng.below(16)).min(src.len());
                        while !src.is_char_boundary(end) {
                            end -= 1;
                        }
                        src.replace_range(at..end, "");
                    }
                    _ => {
                        let mut end = (at + rng.below(64)).min(src.len());
                        while !src.is_char_boundary(end) {
                            end -= 1;
                        }
                        let piece = src[at..end].to_string();
                        src.insert_str(at, &piece);
                    }
                }
            }
            let mut rt = Runtime::new(RuntimeLimits {
                max_steps: Some(100_000),
                max_heap_bytes: 16 * 1024 * 1024,
                gc_stress: rng.below(4) == 0,
                ..RuntimeLimits::default()
            });
            rt.install_test262_host();
            let _ = rt.eval_script(&src);
            let v = rt.eval_script("1 + 1").expect("usable after any outcome");
            assert_eq!(rt.display(v), "2");
        }
    });
}

/// A module host whose module `m<i>` imports `m<i+1>`, up to `m<n>`.
struct Chain(usize);

impl resincore_script::vm::HostState for Chain {
    fn group(&self, _id: resincore_script::vm::HostId) -> resincore_script::vm::HostGroup {
        resincore_script::vm::HostGroup::Free
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
    fn resolve_module(&mut self, spec: &str, _referrer: Option<&str>) -> Result<String, String> {
        Ok(spec.to_string())
    }
    fn load_module(&mut self, key: &str) -> resincore_script::vm::ModuleSource {
        let i: usize = key[1..].parse().unwrap_or(0);
        let src = if i >= self.0 {
            "export var v = 1;".to_string()
        } else {
            format!("import {{ v }} from 'm{}'; export {{ v }};", i + 1)
        };
        resincore_script::vm::ModuleSource::Ready(src)
    }
}

fn module_chain(n: usize) -> String {
    let mut rt = Runtime::new(RuntimeLimits::default());
    rt.set_host_state(Box::new(Chain(n)));
    match rt.eval_module("main", "import { v } from 'm0'; globalThis.out = v;") {
        Ok(()) => {
            let v = rt.eval_script("out").expect("out");
            rt.display(v)
        }
        Err(EvalError::Thrown { message, .. }) => format!("throws {message}"),
        Err(e) => format!("{e:?}"),
    }
}

#[test]
fn b3_values_and_module_graphs_are_bounded() {
    small_stack(|| {
        // A long import chain links and evaluates; a deeper one is an error, not an overflow.
        assert_eq!(module_chain(500), "1");
        let deep = module_chain(5_000);
        assert!(deep.starts_with("throws RangeError"), "{deep}");
        let got = outcome("2n ** 100000000n", RuntimeLimits::default());
        assert!(got.starts_with("throws RangeError"), "{got}");
        let got = outcome("1n << 100000000n", RuntimeLimits::default());
        assert!(got.starts_with("throws RangeError"), "{got}");
        let got = outcome("new ArrayBuffer(2 ** 40)", RuntimeLimits::default());
        assert!(got.starts_with("throws RangeError"), "{got}");
        let got = outcome(
            "BigInt('9'.repeat(1000000)).toString().length",
            RuntimeLimits::default(),
        );
        assert!(!got.starts_with("terminated"), "{got}");
    });
}
