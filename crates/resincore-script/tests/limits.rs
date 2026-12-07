//! Nesting, token and length limits: deep input returns an error, never overflows the stack.
//!
//! Each construct is checked on a thread with a fixed, small stack:
//! - at the deepest nesting the default limits accept (found on a large stack first), which
//!   must parse without overflowing;
//! - at 100,000 levels, which must return an error and not crash.
//!
//! The stack is [`STACK`] bytes. CI runs this file in release as well, because the 1 MiB
//! figure is about the shipped build.

use resincore_script::{ErrorKind, ParseLimits, parse_module, parse_script};

/// Stack of the parsing thread. Windows gives the main thread 1 MiB, and an optimized build
/// needs under 512 KiB at the deepest accepted nesting (measured with Rust 1.100).
#[cfg(not(debug_assertions))]
const STACK: usize = 1024 * 1024;

/// Unoptimized frames are several times larger and vary by machine: about 800 KiB on a
/// dev laptop, over 1 MiB on the Windows CI runner. Debug builds are never shipped.
#[cfg(debug_assertions)]
const STACK: usize = 4 * 1024 * 1024;

/// (name, prefix, suffix, open, close, tail): source = prefix + open×n + tail + close×n + suffix.
/// A `#` in `open` is replaced by the repetition index.
const CASES: &[(&str, &str, &str, &str, &str, &str)] = &[
    ("parens", "", ";", "(", ")", "x"),
    ("arrays", "", ";", "[", "]", ""),
    ("objects", "", ";", "({a:", "})", "0"),
    ("blocks", "", "", "{", "}", ""),
    ("functions", "", "", "function f(){", "}", ""),
    ("arrows", "", ";", "x=>", "", "0"),
    ("async arrows", "", ";", "async x=>", "", "0"),
    ("paren arrows", "", ";", "(x)=>", "", "0"),
    ("assignments", "", ";", "a=", "", "0"),
    ("conditionals", "", ";", "a?", ":0", "0"),
    ("templates", "", ";", "`${", "}`", "0"),
    ("computed members", "", ";", "a[", "]", "0"),
    ("calls", "", ";", "f(", ")", ""),
    ("new", "", ";", "new ", "", "X"),
    ("binding patterns", "let ", "=0;", "[", "]", "a"),
    ("object patterns", "let ", "=0;", "{a:", "}", "a"),
    ("assignment patterns", "", "=0;", "[", "]", "a"),
    ("parameters", "", "", "function f(a=function(){", "}){}", ""),
    ("class heritage", "", ";", "(class extends ", "{})", "X"),
    ("labels", "", "", "a#:", "", ";"),
    ("if bodies", "", "", "if(1)", "", ";"),
    ("while bodies", "", "", "while(0)", "", ";"),
    ("spread", "", ";", "[...", "]", "a"),
    ("object methods", "", ";", "({m(){return ", "}})", "0"),
    ("classes", "", ";", "(class{m(){return ", "}})", "0"),
    ("generators yield", "function*g(){", "}", "yield ", "", "0"),
    ("switch", "", "", "switch(0){case 0:", "}", ""),
    ("try", "", "", "try{", "}finally{}", ""),
    ("heritage chain", "(", ");", "class extends ", "{}", "X"),
    ("for", "", "", "for(;;)", "", ";"),
    ("for in", "", "", "for(a in b)", "", ";"),
    ("for of", "", "", "for(a of b)", "", ";"),
    ("do while", "", "", "do ", " while(0);", ";"),
    ("with", "", "", "with(a)", "", ";"),
    ("catch", "", "", "try{}catch(e){", "}", ""),
    ("computed keys", "", ";", "({[", "]:0})", "0"),
    ("class computed keys", "", ";", "(class{[", "](){}})", "0"),
    ("getters", "", ";", "({get a(){return ", "}})", "0"),
    (
        "async gen methods",
        "",
        ";",
        "({async*m(){return ",
        "}})",
        "0",
    ),
    ("block arrows", "", ";", "()=>{", "}", ""),
    ("default parameter arrows", "", ";", "(a=", ")=>0", "0"),
    ("new arguments", "", ";", "new a(", ")", ""),
    ("spread arguments", "", ";", "f(...", ")", "a"),
    ("optional calls", "", ";", "a?.(", ")", ""),
];

fn build(case: &(&str, &str, &str, &str, &str, &str), n: usize) -> String {
    let (_, prefix, suffix, open, close, tail) = *case;
    let mut s = String::with_capacity(n * (open.len() + close.len()) + 64);
    s.push_str(prefix);
    for i in 0..n {
        if open.contains('#') {
            s.push_str(&open.replace('#', &i.to_string()));
        } else {
            s.push_str(open);
        }
    }
    s.push_str(tail);
    for _ in 0..n {
        s.push_str(close);
    }
    s.push_str(suffix);
    s
}

fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("parser thread panicked or overflowed")
}

/// The largest repetition count the default limits accept, searched on a large stack.
fn max_accepted(case: &'static (&'static str, &str, &str, &str, &str, &str)) -> usize {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let ok = |n: usize| parse_script(&build(case, n), &ParseLimits::default()).is_ok();
            assert!(ok(1), "{} does not parse at depth 1", case.0);
            let (mut lo, mut hi) = (1usize, 300usize);
            assert!(!ok(hi), "{} is not limited by nesting", case.0);
            while hi - lo > 1 {
                let mid = (lo + hi) / 2;
                if ok(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        })
        .expect("spawn")
        .join()
        .expect("search thread")
}

#[test]
fn deepest_accepted_nesting_parses_on_a_small_stack() {
    for case in CASES {
        let n = max_accepted(case);
        // Every construct allows a useful depth.
        assert!(n >= 40, "{}: only {n} levels accepted", case.0);
        eprintln!("{}: {n} repetitions accepted", case.0);
        let src = build(case, n);
        let name = case.0;
        let r = on_small_stack(move || parse_script(&src, &ParseLimits::default()).map(|_| ()));
        assert!(r.is_ok(), "{name} at depth {n}: {r:?}");
    }
}

#[test]
fn excessive_nesting_is_an_error() {
    for case in CASES {
        let src = build(case, 100_000);
        let name = case.0;
        let r = on_small_stack(move || parse_script(&src, &ParseLimits::default()).map(|_| ()));
        let e = r.expect_err(name);
        assert_eq!(e.kind, ErrorKind::NestingTooDeep, "{name}: {e}");
    }
}

#[test]
fn unbalanced_deep_input_is_an_error() {
    for open in [
        "(", "[", "{", "`${", "a?", "!", "-", "new ", "a.", "a+", "[...", "({a:",
    ] {
        let src = open.repeat(100_000);
        let r = on_small_stack(move || {
            (
                parse_script(&src, &ParseLimits::default()).map(|_| ()),
                parse_module(&src, &ParseLimits::default()).map(|_| ()),
            )
        });
        assert!(r.0.is_err() && r.1.is_err(), "{open}");
    }
}

#[test]
fn flat_chains_are_not_limited_by_nesting() {
    // Iterative constructs: long chains parse at any length.
    let cases = [
        "a".to_string() + &"+a".repeat(100_000) + ";",
        "a".to_string() + &".b".repeat(100_000) + ";",
        "f".to_string() + &"()".repeat(100_000) + ";",
        "!".repeat(100_000) + "a;",
        "- ".repeat(50_000) + &"~".repeat(50_000) + "a;",
        "typeof ".repeat(50_000) + "a;",
        "a".to_string() + &",a".repeat(100_000) + ";",
        "if(a);".to_string() + &"else if(a);".repeat(100_000),
        "a".to_string() + &"?.b".repeat(100_000) + ";",
        "a".to_string() + &"``".repeat(100_000) + ";",
        "a".to_string() + &"[0]".repeat(100_000) + ";",
        "x".to_string() + &"||x&&x".repeat(50_000) + ";",
        "a".to_string() + &"**a".repeat(100_000) + ";",
    ];
    for src in cases {
        let head: String = src.chars().take(12).collect();
        let r = on_small_stack(move || {
            parse_script(&src, &ParseLimits::default()).map(|ast| {
                // The dump walks the tree iteratively.
                ast.dump().len()
            })
        });
        assert!(r.is_ok(), "{head}…: {r:?}");
    }
    let src = "async function f(){".to_string() + &"await ".repeat(100_000) + "0}";
    let r = on_small_stack(move || parse_script(&src, &ParseLimits::default()).map(|_| ()));
    assert!(r.is_ok(), "await chain: {r:?}");
}

#[test]
fn nesting_limit_is_configurable() {
    let limits = ParseLimits {
        max_nesting: 10,
        ..ParseLimits::default()
    };
    assert!(parse_script("((((x))));", &limits).is_ok());
    let e = parse_script(&"(".repeat(20), &limits).unwrap_err();
    assert_eq!(e.kind, ErrorKind::NestingTooDeep);
}

#[test]
fn source_and_token_limits() {
    let limits = ParseLimits {
        max_source_len: 10,
        ..ParseLimits::default()
    };
    let e = parse_script("var a = 12345;", &limits).unwrap_err();
    assert_eq!(e.kind, ErrorKind::SourceTooLong);

    let limits = ParseLimits {
        max_tokens: 5,
        ..ParseLimits::default()
    };
    assert!(parse_script("a+b;", &limits).is_ok());
    let e = parse_script("a+b+c+d;", &limits).unwrap_err();
    assert_eq!(e.kind, ErrorKind::TooManyTokens);
    let e = resincore_script::lexer::tokenize("a b c d e f", &limits, false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::TooManyTokens);
}
