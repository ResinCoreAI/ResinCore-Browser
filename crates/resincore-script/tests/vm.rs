//! Engine behaviour tests (phase-4 design §20): each case runs a script and compares the
//! display string of its completion value, or the description of the uncaught exception.

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits, Termination};

fn run(src: &str) -> String {
    let mut rt = Runtime::new(RuntimeLimits::default());
    match rt.eval_script(src) {
        Ok(v) => rt.display(v),
        Err(EvalError::Thrown { message, .. }) => format!("throws {message}"),
        Err(EvalError::Syntax(e)) => format!("early {}", e.message),
        Err(EvalError::Terminated(t)) => format!("terminated {t:?}"),
    }
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (src, want) in cases {
        let got = run(src);
        if got != *want {
            failures.push(format!("  {src}\n    want: {want}\n    got:  {got}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn literals_and_operators() {
    check(&[
        ("1 + 2", "3"),
        ("'a' + 1", "a1"),
        ("0.1 + 0.2", "0.30000000000000004"),
        ("2 ** 10", "1024"),
        ("7 % -3", "1"),
        ("-7 % 3", "-1"),
        ("1 / 0", "Infinity"),
        ("-1 / 0", "-Infinity"),
        ("0 / 0", "NaN"),
        ("5 >>> 1", "2"),
        ("-1 >>> 0", "4294967295"),
        ("1 << 31", "-2147483648"),
        ("~5", "-6"),
        ("typeof null", "object"),
        ("typeof undefined", "undefined"),
        ("typeof function(){}", "function"),
        ("typeof Symbol()", "symbol"),
        ("typeof undeclared", "undefined"),
        ("null ?? 4", "4"),
        ("0 ?? 4", "0"),
        ("0 || 'x'", "x"),
        ("1 && 'y'", "y"),
        ("'b' > 'a'", "true"),
        ("null == undefined", "true"),
        ("null === undefined", "false"),
        ("'1' == 1", "true"),
        ("NaN == NaN", "false"),
        ("[] + {}", "[object Object]"),
        ("[1,2] + ''", "1,2"),
        ("`a${1+1}b`", "a2b"),
        ("void 0", "undefined"),
        ("(1, 2, 3)", "3"),
        ("'x' in {x: 1}", "true"),
        ("[] instanceof Array", "true"),
        ("var a = 1; a += 2; a", "3"),
        ("var b = 5; b++; b", "6"),
        ("var c = 5; c-- + --c", "8"),
        ("let o = {a: {b: 1}}; o?.a?.b", "1"),
        ("let p = null; p?.a.b.c", "undefined"),
        ("let q; q ??= 1; q", "1"),
    ]);
}

#[test]
fn control_flow() {
    check(&[
        ("let s = 0; for (let i = 0; i < 10; i++) s += i; s", "45"),
        ("let s = 0, i = 0; while (i < 5) { s += i; i++; } s", "10"),
        ("let i = 0; do { i++; } while (i < 3); i", "3"),
        ("let s = ''; for (const k in {a:1, b:2}) s += k; s", "ab"),
        ("let s = 0; for (const v of [1,2,3]) s += v; s", "6"),
        ("let s = ''; for (const c of 'héllo') s += c; s", "héllo"),
        (
            "let r = ''; outer: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j == 1) continue outer; if (i == 2) break outer; r += i + '' + j; } } r",
            "0010",
        ),
        (
            "switch (3) { case 1: 'a'; break; case 3: 'c'; default: 'd' }",
            "d",
        ),
        (
            "switch (3) { case 1: 'a'; break; case 3: 'c'; break; default: 'd' }",
            "c",
        ),
        ("try { throw 1 } catch (e) { e + 1 }", "2"),
        ("try { 1 } finally { 2 }", "1"),
        (
            "(function(){ try { return 1 } finally { return 2 } })()",
            "2",
        ),
        (
            "(function(){ for (;;) { try { break } finally { } } return 'out' })()",
            "out",
        ),
        (
            "let x = 0; try { try { throw 1 } finally { x = 5 } } catch (e) { x += e } x",
            "6",
        ),
        ("if (0) 1; else if (0) 2; else 3", "3"),
        (
            "let f = []; for (let i = 0; i < 3; i++) f.push(() => i); f.map(g => g()).join()",
            "0,1,2",
        ),
        ("throw new TypeError('boom')", "throws TypeError: boom"),
        (
            "null.x",
            "throws TypeError: Cannot read properties of null (reading 'x')",
        ),
        (
            "undeclaredVar",
            "throws ReferenceError: undeclaredVar is not defined",
        ),
        (
            "let z = z",
            "throws ReferenceError: Cannot access 'z' before initialization",
        ),
        (
            "const k = 1; k = 2",
            "throws TypeError: Assignment to constant variable 'k'.",
        ),
    ]);
}

#[test]
fn functions_and_closures() {
    check(&[
        ("function f(a, b) { return a + b } f(1, 2)", "3"),
        ("function f(a, b = 10) { return a + b } f(1)", "11"),
        ("function f(...r) { return r.length } f(1, 2, 3)", "3"),
        ("function f() { return arguments.length } f(1, 2)", "2"),
        ("function f(a) { arguments[0] = 9; return a } f(1)", "9"),
        ("function f(a) { a = 3; return arguments[0] } f(1)", "3"),
        (
            "function f(a) { delete arguments[0]; arguments[0] = 4; return a } f(1)",
            "1",
        ),
        (
            "function f(a) { Object.defineProperty(arguments, '0', {writable: false}); a = 5; return arguments[0] } f(1)",
            "1",
        ),
        (
            "function f(a, a) { arguments[1] = 7; return a } f(1, 2)",
            "7",
        ),
        (
            "function f(a) { arguments[0] = 9; return a } f()",
            "undefined",
        ),
        ("function f(a = 0) { arguments[0] = 9; return a } f(1)", "1"),
        (
            "function f(a) { 'use strict'; arguments[0] = 9; return a } f(1)",
            "1",
        ),
        ("const add = x => y => x + y; add(2)(3)", "5"),
        (
            "function counter() { let n = 0; return () => ++n } const c = counter(); c(); c()",
            "2",
        ),
        (
            "(function fact(n) { return n <= 1 ? 1 : n * fact(n - 1) })(10)",
            "3628800",
        ),
        ("f(); function f() { return 'hoisted' }", "hoisted"),
        ("var o = { m() { return this.v }, v: 7 }; o.m()", "7"),
        ("function F(x) { this.x = x } new F(3).x", "3"),
        ("function F() {} F.prototype.y = 4; new F().y", "4"),
        ("(function () { return typeof this })()", "object"),
        (
            "(function () { 'use strict'; return typeof this })()",
            "undefined",
        ),
        ("Math.max.apply(null, [1, 5, 3])", "5"),
        ("function f() { return this.a } f.call({a: 2})", "2"),
        (
            "function f(b) { return this.a + b } f.bind({a: 1}, 2)()",
            "3",
        ),
        ("(function(a, b) {}).length", "2"),
        ("(function foo() {}).name", "foo"),
        ("const g = () => {}; g.name", "g"),
        ("new Function('a', 'b', 'return a * b')(3, 4)", "12"),
        ("eval('1 + 1')", "2"),
        (
            "var ev = 1; (function() { var ev = 2; return eval('ev') })()",
            "2",
        ),
        (
            "var ev2 = 1; (function() { var ev2 = 2; return (0, eval)('ev2') })()",
            "1",
        ),
        ("function* g() {} typeof g().next", "function"),
        (
            "function r(n) { return n == 0 ? 0 : 1 + r(n - 1) } r(5000)",
            "5000",
        ),
        (
            "function r() { return r() } r()",
            "throws RangeError: Maximum call stack size exceeded",
        ),
    ]);
}

#[test]
fn objects_and_classes() {
    check(&[
        ("const o = {a: 1, ['b' + 1]: 2}; o.b1", "2"),
        (
            "const {a, ...rest} = {a: 1, b: 2, c: 3}; Object.keys(rest).join()",
            "b,c",
        ),
        (
            "const [x, , y = 5, ...z] = [1, 2, undefined, 4, 5]; [x, y, z.length].join()",
            "1,5,2",
        ),
        ("({get v() { return 3 }}).v", "3"),
        (
            "const o = {}; Object.defineProperty(o, 'x', {value: 1}); o.x = 2; o.x",
            "1",
        ),
        (
            "'use strict'; const o = Object.freeze({x: 1}); o.x = 2",
            "throws TypeError: Cannot assign to read only property 'x'",
        ),
        ("Object.getPrototypeOf([]) === Array.prototype", "true"),
        ("Object.create(null) instanceof Object", "false"),
        ("Object.entries({a: 1, b: 2}).join(';')", "a,1;b,2"),
        ("Object.assign({}, {a: 1}, {b: 2}).b", "2"),
        ("({}).toString()", "[object Object]"),
        ("Object.prototype.toString.call([])", "[object Array]"),
        ("Object.prototype.toString.call(null)", "[object Null]"),
        (
            "class A { constructor(x) { this.x = x } get d() { return this.x * 2 } static s() { return 's' } } new A(4).d + A.s()",
            "8s",
        ),
        (
            "class A { m() { return 'A' } } class B extends A { m() { return super.m() + 'B' } } new B().m()",
            "AB",
        ),
        (
            "class A { constructor() { this.a = 1 } } class B extends A { constructor() { super(); this.b = 2 } } const b = new B(); b.a + b.b",
            "3",
        ),
        (
            "class A {} class B extends A {} new B() instanceof A",
            "true",
        ),
        (
            "class A {} A()",
            "throws TypeError: Class constructor cannot be invoked without 'new'",
        ),
        (
            "class B extends Array {} const b = new B(); b.push(1); b.length",
            "1",
        ),
        (
            "class E extends Error {} new E('m') instanceof Error",
            "true",
        ),
        ("delete Object.prototype", "false"),
        ("const o = {a: 1}; delete o.a; 'a' in o", "false"),
    ]);
}

#[test]
fn builtins() {
    check(&[
        ("[3, 1, 2].sort().join()", "1,2,3"),
        ("[10, 9, 1].sort((a, b) => a - b).join()", "1,9,10"),
        (
            "[1, 2, 3].map(x => x * 2).filter(x => x > 2).reduce((a, b) => a + b)",
            "10",
        ),
        ("[1, [2, [3, [4]]]].flat(Infinity).join()", "1,2,3,4"),
        ("[1, 2, 3].includes(2)", "true"),
        ("[1, 2, 3].indexOf(4)", "-1"),
        ("Array.from('abc').reverse().join('')", "cba"),
        ("Array.from({length: 3}, (_, i) => i * i).join()", "0,1,4"),
        ("Array.of(7).length", "1"),
        ("[...'ab', ...[1]].length", "3"),
        (
            "const a = [1, 2, 3, 4, 5]; a.splice(1, 2, 'x').join() + '|' + a.join()",
            "2,3|1,x,4,5",
        ),
        ("[1, 2, 3].findIndex(x => x == 2)", "1"),
        ("[0, 1].fill(9).join()", "9,9"),
        ("const a = []; a[5] = 1; a.length", "6"),
        ("const a = [1, 2, 3]; a.length = 1; a.join()", "1"),
        ("'abc'.toUpperCase()", "ABC"),
        ("'  x '.trim() + '|'", "x|"),
        ("'a-b-c'.split('-').length", "3"),
        ("'abc'.padStart(5, '*')", "**abc"),
        ("'ab'.repeat(3)", "ababab"),
        ("'hello'.slice(-3)", "llo"),
        ("'hello'.substring(3, 1)", "el"),
        ("'aXbXc'.replace('X', '_')", "a_bXc"),
        ("'abc'.charCodeAt(1)", "98"),
        ("String.fromCharCode(72, 105)", "Hi"),
        ("'😀'.length", "2"),
        ("'😀'.codePointAt(0)", "128512"),
        ("String.raw`a\\nb`", "a\\nb"),
        ("(255).toString(16)", "ff"),
        ("(0.000001234).toString()", "0.000001234"),
        ("(1e21).toString()", "1e+21"),
        ("(1.005).toFixed(2)", "1.00"),
        ("(123.456).toPrecision(4)", "123.5"),
        ("(12345).toExponential(2)", "1.23e+4"),
        ("Number('0x1f')", "31"),
        ("Number('  12  ')", "12"),
        ("Number('')", "0"),
        ("Number('1e3')", "1000"),
        ("parseInt('08')", "8"),
        ("parseInt('ff', 16)", "255"),
        ("parseFloat('3.14abc')", "3.14"),
        ("Number.isInteger(5.0)", "true"),
        ("Number.MAX_SAFE_INTEGER", "9007199254740991"),
        ("Math.round(-2.5)", "-2"),
        ("Math.round(2.5)", "3"),
        ("Math.max()", "-Infinity"),
        ("Math.hypot(3, 4)", "5"),
        ("Math.sign(-3)", "-1"),
        ("Math.trunc(-4.7)", "-4"),
        ("Math.clz32(1)", "31"),
        ("Boolean('')", "false"),
        ("new Boolean(false) ? 1 : 2", "1"),
        ("Symbol('d').toString()", "Symbol(d)"),
        ("Symbol('d').description", "d"),
        ("Symbol.for('k') === Symbol.for('k')", "true"),
        ("Symbol.keyFor(Symbol.for('k'))", "k"),
        (
            "JSON.stringify({a: [1, 'x', null, true], b: undefined})",
            "{\"a\":[1,\"x\",null,true]}",
        ),
        (
            "JSON.stringify({a: 1, b: [1]}, null, 2)",
            "{\n  \"a\": 1,\n  \"b\": [\n    1\n  ]\n}",
        ),
        ("JSON.stringify('\\u2028\\ud800')", "\"\u{2028}\\ud800\""),
        ("JSON.parse('{\"a\":[1,2,{\"b\":null}]}').a[2].b", "null"),
        (
            "JSON.parse('[1, 2]', (k, v) => typeof v === 'number' ? v * 10 : v).join()",
            "10,20",
        ),
        (
            "JSON.parse('{')",
            "throws SyntaxError: Unexpected end of JSON input",
        ),
        (
            "const o = {}; o.o = o; JSON.stringify(o)",
            "throws TypeError: Converting circular structure to JSON",
        ),
        ("new Error('x').message", "x"),
        ("String(new RangeError('r'))", "RangeError: r"),
        (
            "Object.prototype.toString.call(new Error)",
            "[object Error]",
        ),
        ("/a+b/gi.flags", "gi"),
        ("String(/a\\/b/)", "/a\\/b/"),
        ("/a/.test('a')", "true"),
        (
            r"'2026-12-08'.replace(/(\d+)-(\d+)-(\d+)/, '$3/$2/$1')",
            "08/12/2026",
        ),
        (
            "new Date(Date.UTC(2026, 11, 8)).toISOString()",
            "2026-12-08T00:00:00.000Z",
        ),
        ("encodeURIComponent('a b&ü')", "a%20b%26%C3%BC"),
        ("decodeURIComponent('a%20b%26%C3%BC')", "a b&ü"),
        ("decodeURI('%')", "throws URIError: URI malformed"),
        ("isNaN('x')", "true"),
        ("globalThis.Array === Array", "true"),
        ("var gv = 1; globalThis.gv", "1"),
        ("let lv = 1; globalThis.lv", "undefined"),
        ("[1, 2, 3][Symbol.iterator]().next().value", "1"),
        (
            "Object.keys(Array.prototype[Symbol.unscopables]).includes('flat')",
            "true",
        ),
    ]);
}

#[test]
fn limits_terminate() {
    let limits = RuntimeLimits {
        max_steps: Some(100_000),
        ..RuntimeLimits::default()
    };
    let mut rt = Runtime::new(limits);
    match rt.eval_script("for (;;) {}") {
        Err(EvalError::Terminated(Termination::StepLimit)) => {}
        other => panic!("expected a step-limit termination, got {other:?}"),
    }
    let mut rt = Runtime::new(RuntimeLimits {
        max_heap_bytes: 8 * 1024 * 1024,
        ..RuntimeLimits::default()
    });
    match rt.eval_script("let a = []; for (;;) a.push({x: [1, 2, 3]});") {
        Err(EvalError::Terminated(Termination::OutOfMemory)) => {}
        other => panic!("expected an out-of-memory termination, got {other:?}"),
    }
    // The runtime stays usable after a termination.
    assert_eq!(run("1 + 1"), "2");
}

#[test]
fn gc_stress_keeps_live_values() {
    let mut rt = Runtime::new(RuntimeLimits {
        gc_stress: true,
        ..RuntimeLimits::default()
    });
    let src = "
        function mk(n) { const o = {n, s: 'v' + n, a: [n, {n}]}; return o }
        let keep = [];
        for (let i = 0; i < 200; i++) { keep.push(mk(i)); if (i % 3) keep[i].a.push(String(i)); }
        let s = 0;
        for (const k of keep) s += k.a[1].n + k.s.length;
        JSON.stringify(keep[199]) + ':' + s
    ";
    let v = rt.eval_script(src).expect("script runs");
    let shown = rt.display(v);
    assert!(
        shown.starts_with("{\"n\":199,\"s\":\"v199\",\"a\":[199,{\"n\":199},\"199\"]}"),
        "{shown}"
    );
    assert!(
        rt.collections() > 100,
        "gc_stress collected {} times",
        rt.collections()
    );
}
