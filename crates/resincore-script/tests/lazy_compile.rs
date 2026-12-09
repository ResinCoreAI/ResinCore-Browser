//! Lazy compilation of function bodies (phase-4 design §5.3, WP-VM2): behaviour checks and
//! an ignored measurement of parse + compile time and heap size of a ~1 MiB bundle.

use std::time::Instant;

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits};

fn eval(rt: &mut Runtime, src: &str) -> String {
    match rt.eval_script(src) {
        Ok(v) => rt.display(v),
        Err(EvalError::Thrown { message, .. }) => format!("throws {message}"),
        Err(EvalError::Syntax(e)) => format!("early {}", e.message),
        Err(EvalError::Terminated(t)) => format!("terminated {t:?}"),
    }
}

fn run(src: &str) -> String {
    let mut rt = Runtime::new(RuntimeLimits::default());
    eval(&mut rt, src)
}

#[test]
fn early_errors_in_uncalled_functions_are_reported_at_parse_time() {
    let got = run("function f() { let a; let a; } 1");
    assert!(got.starts_with("early"), "{got}");
    let got = run("function f() { return function () { 'use strict'; with (a) {} } } 1");
    assert!(got.starts_with("early"), "{got}");
}

#[test]
fn nested_functions_compile_on_first_call() {
    let src = r#"
        var log = [];
        function outer(a) {
            let x = a * 2;
            function inner(b) { return x + b + (typeof arguments); }
            const arrow = (c) => this === undefined ? c : x + c;
            return [inner(1), arrow(3)];
        }
        log.push(outer(5).join());
        log.push(outer(7).join());
        class B { constructor(v) { this.v = v; } get g() { return this.v; } }
        class D extends B { f = () => this.v + 1; constructor() { super(4); } static s = 9; }
        var d = new D();
        log.push(d.g, d.f(), D.s);
        function* gen() { yield 1; yield* [2, 3]; }
        log.push([...gen()].join());
        async function af() { return 5; }
        af().then(v => log.push('async' + v));
        log.push(String(function named(p, q = 1) { return p; }));
        log.push((function (a, b) { arguments[0] = 9; return a; })(1, 2));
        log.join('|')
    "#;
    let mut rt = Runtime::new(RuntimeLimits::default());
    let got = eval(&mut rt, src);
    assert_eq!(
        got,
        "11object,13|15object,17|4|5|9|1,2,3|function named(p, q = 1) { return p; }|9"
    );
    assert_eq!(eval(&mut rt, "log[log.length - 1]"), "async5");
}

#[test]
fn direct_eval_sees_lazily_compiled_scopes() {
    let src = r#"
        function f(a) { var b = 2; return function () { return eval('a + b'); }; }
        f(1)()
    "#;
    assert_eq!(run(src), "3");
    let src = r#"
        function g() { let t = 1; { let t = 2; return (() => eval('t'))(); } }
        g()
    "#;
    assert_eq!(run(src), "2");
}

#[test]
fn uncalled_functions_survive_collection() {
    let mut rt = Runtime::new(RuntimeLimits::default());
    eval(
        &mut rt,
        "var fs = []; for (var i = 0; i < 3; i++) fs.push(function (k) { return function () { return k * i; }; });",
    );
    rt.collect_garbage();
    assert_eq!(eval(&mut rt, "fs[1](2)()"), "6");
    rt.collect_garbage();
    assert_eq!(eval(&mut rt, "fs[2](5)()"), "15");
}

/// `cargo test --release -p resincore-script --test lazy_compile -- --ignored --nocapture`
#[test]
#[ignore = "measurement"]
fn measure_one_mib_bundle() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../resincore-browser/tests/data/vite-react/assets/index.js"
    );
    let bundle = std::fs::read_to_string(path).unwrap_or_default();
    assert!(!bundle.is_empty(), "missing {path}");
    let mut src = String::new();
    let mut kept = String::from("var k = [];\n");
    while src.len() < 1 << 20 {
        src.push_str("void function () {\n");
        src.push_str(&bundle);
        src.push_str("\n};\n");
        kept.push_str("k.push(function () {\n");
        kept.push_str(&bundle);
        kept.push_str("\n});\n");
    }
    let limits = resincore_script::ParseLimits::default();
    let t = Instant::now();
    let parsed = resincore_script::parse_script(&src, &limits);
    let parse_ms = t.elapsed().as_secs_f64() * 1e3;
    assert!(parsed.is_ok());
    drop(parsed);
    for round in 0..3 {
        // Eager compilation, for comparison on the same machine state.
        let mut rt = Runtime::new(RuntimeLimits::default());
        rt.set_lazy_compilation(false);
        let t = Instant::now();
        let _ = eval(&mut rt, &src);
        let eager_ms = t.elapsed().as_secs_f64() * 1e3;
        let eager_heap = rt.heap_bytes();
        let mut rt = Runtime::new(RuntimeLimits::default());
        rt.set_lazy_compilation(false);
        let t = Instant::now();
        let _ = eval(&mut rt, &kept);
        let eager_kept_ms = t.elapsed().as_secs_f64() * 1e3;
        rt.collect_garbage();
        eprintln!(
            "round {round}: eager: eval_script {eager_ms:.1} ms, heap {eager_heap} bytes; \
             kept: {eager_kept_ms:.1} ms, heap after collection {} bytes",
            rt.heap_bytes()
        );
        let mut rt = Runtime::new(RuntimeLimits::default());
        let before = rt.heap_bytes();
        let t = Instant::now();
        let r = eval(&mut rt, &src);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let after = rt.heap_bytes();
        eprintln!(
            "round {round}: {} bytes of source: parse {parse_ms:.1} ms, eval_script {ms:.1} ms, \
             heap {} -> {} bytes (+{}) ({r})",
            src.len(),
            before,
            after,
            after - before
        );
        // Keep every function alive across a collection.
        let mut rt = Runtime::new(RuntimeLimits::default());
        let r = eval(&mut rt, &kept);
        rt.collect_garbage();
        let kept_heap = rt.heap_bytes();
        // Then compile every function once, as a first call of each would.
        let t = Instant::now();
        let n = rt.compile_pending_functions();
        let all_ms = t.elapsed().as_secs_f64() * 1e3;
        rt.collect_garbage();
        eprintln!(
            "round {round}: kept + collected: heap {kept_heap} bytes ({r}); compiling all \
             {n} functions: {all_ms:.1} ms, heap then {} bytes",
            rt.heap_bytes()
        );
    }
}
