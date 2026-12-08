//! WP-B1 behaviour (phase-4 design §9.2 groups 2–3): generators, promises and the job
//! queue, async functions and generators, collections, `Reflect` and `Proxy`.
//!
//! Each case runs a script (the job queue drains after it), then reads the global `out`
//! when the case defines it, otherwise the script's completion value.

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits};

fn run(src: &str) -> String {
    run_with(src, false)
}

fn run_with(src: &str, gc_stress: bool) -> String {
    let mut rt = Runtime::new(RuntimeLimits {
        gc_stress,
        ..RuntimeLimits::default()
    });
    let r = rt.eval_script(&format!("var out; {src}"));
    let completion = match r {
        Ok(v) => rt.display(v),
        Err(EvalError::Thrown { message, .. }) => return format!("throws {message}"),
        Err(EvalError::Syntax(e)) => return format!("early {}", e.message),
        Err(EvalError::Terminated(t)) => return format!("terminated {t:?}"),
    };
    match rt.eval_script("out === undefined ? undefined : String(out)") {
        Ok(v) if !v.is_undefined() => rt.display(v),
        _ => completion,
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
fn generators() {
    check(&[
        (
            "function* g() { yield 1; yield 2; return 3 } var it = g(); \
             [it.next().value, it.next().value, it.next().value, it.next().done].join()",
            "1,2,3,true",
        ),
        (
            "function* g(a) { var x = yield a; yield x * 2 } var it = g(5); it.next().value + ',' + it.next(10).value",
            "5,20",
        ),
        (
            "[...function* () { yield* [1, 2]; yield 3 }()].join()",
            "1,2,3",
        ),
        (
            "function* g() { try { yield 1 } finally { out = 'cleaned' } } var it = g(); it.next(); \
             var r = it.return(7); out += ',' + r.value + ',' + r.done",
            "cleaned,7,true",
        ),
        (
            "function* g() { try { yield 1 } catch (e) { yield 'caught ' + e } } var it = g(); it.next(); \
             it.throw('x').value",
            "caught x",
        ),
        (
            "function* g() { yield 1 } var it = g(); it.throw(new Error('boom'))",
            "throws Error: boom",
        ),
        (
            "function* g() { it.next() } var it = g(); try { it.next() } catch (e) { e instanceof TypeError }",
            "true",
        ),
        (
            "function* inner() { var x = yield 1; return x + 1 } \
             function* outer() { var r = yield* inner(); yield r } \
             var it = outer(); it.next(); it.next(41).value",
            "42",
        ),
        (
            "function* g() {} Object.getPrototypeOf(g) === Object.getPrototypeOf(function*(){})",
            "true",
        ),
        (
            "function* g() {} !g.prototype.hasOwnProperty('constructor') && Object.getPrototypeOf(g()) === g.prototype",
            "true",
        ),
        (
            "function* g() {} try { new g() } catch (e) { e instanceof TypeError }",
            "true",
        ),
        (
            "var o = { *m() { yield this.v }, v: 9 }; o.m().next().value",
            "9",
        ),
        (
            "class C { static *[Symbol.iterator]() { yield 'a'; yield 'b' } } [...C].join('')",
            "ab",
        ),
        (
            "function* g() { for (var i = 0; i < 3; i++) { if (i == 1) continue; yield i } } [...g()].join()",
            "0,2",
        ),
        (
            "var G = Object.getPrototypeOf(function*(){}).constructor; [...new G('a', 'yield a; yield a+1')(4)].join()",
            "4,5",
        ),
        (
            "function* g() { var a = arguments; yield a.length } g(1,2,3).next().value",
            "3",
        ),
        (
            "function* fib() { var a = 0, b = 1; for (;;) { yield a; [a, b] = [b, a + b] } } var r = []; for (var x of fib()) { if (x > 50) break; r.push(x) } r.join()",
            "0,1,1,2,3,5,8,13,21,34",
        ),
    ]);
}

#[test]
fn promises_and_jobs() {
    check(&[
        (
            "var log = []; Promise.resolve(1).then(v => log.push(v)); log.push(0); log.join()",
            "0",
        ),
        (
            "out = []; Promise.resolve(1).then(v => out.push(v)); out.push(0)",
            "0,1",
        ),
        (
            "out = ''; new Promise((r) => r('a')).then(v => { out += v; return v + 'b' }).then(v => out += v)",
            "aab",
        ),
        (
            "out = ''; Promise.reject(new Error('no')).catch(e => out = e.message)",
            "no",
        ),
        (
            "out = ''; Promise.resolve(2).finally(() => out += 'f').then(v => out += v)",
            "f2",
        ),
        (
            "out = ''; Promise.all([1, Promise.resolve(2), { then(r) { r(3) } }]).then(v => out = v.join())",
            "1,2,3",
        ),
        (
            "out = ''; Promise.allSettled([1, Promise.reject(2)]).then(v => out = v.map(x => x.status).join())",
            "fulfilled,rejected",
        ),
        (
            "out = ''; Promise.race([new Promise(() => {}), Promise.resolve('r')]).then(v => out = v)",
            "r",
        ),
        (
            "out = []; var p = Promise.resolve(); p.then(() => out.push(1)).then(() => out.push(3)); \
             p.then(() => out.push(2)).then(() => out.push(4))",
            "1,2,3,4",
        ),
        (
            "out = ''; var p = new Promise(r => r()); var q = p.then(() => q); q.catch(e => out = e instanceof TypeError)",
            "true",
        ),
        ("new Promise(function () {}) instanceof Promise", "true"),
        (
            "try { Promise() } catch (e) { e instanceof TypeError }",
            "true",
        ),
        (
            "class P extends Promise {} var p = P.resolve(1).then(x => x); p instanceof P",
            "true",
        ),
        (
            "Object.prototype.toString.call(Promise.resolve())",
            "[object Promise]",
        ),
    ]);
}

#[test]
fn async_functions() {
    check(&[
        (
            "out = []; async function f() { out.push(1); await null; out.push(3) } f(); out.push(2)",
            "1,2,3",
        ),
        (
            "out = ''; async function f(x) { return x * 2 } f(21).then(v => out = v)",
            "42",
        ),
        (
            "out = ''; async function f() { throw new Error('bad') } f().catch(e => out = e.message)",
            "bad",
        ),
        (
            "out = ''; async function f() { try { await Promise.reject('r') } catch (e) { return 'caught ' + e } } f().then(v => out = v)",
            "caught r",
        ),
        (
            "out = ''; var f = async (a = (() => { throw 'p' })()) => 1; f().catch(e => out = 'rejected ' + e)",
            "rejected p",
        ),
        (
            "out = ''; var o = { async m() { return this.v + await 1 }, v: 1 }; o.m().then(v => out = v)",
            "2",
        ),
        (
            "(async function () {}) instanceof Function && !('prototype' in async function () {})",
            "true",
        ),
        (
            "out = []; async function a() { out.push('a1'); await b(); out.push('a2') } \
             async function b() { out.push('b') } a(); Promise.resolve().then(() => out.push('p')); out.push('s')",
            "a1,b,s,a2,p",
        ),
        (
            "var AF = (async function(){}).constructor; out = ''; new AF('x', 'return await x')(5).then(v => out = v)",
            "5",
        ),
        (
            "out = 0; async function loop() { for (var i = 0; i < 100; i++) await i; out = i } loop()",
            "100",
        ),
    ]);
}

#[test]
fn async_generators_and_for_await() {
    check(&[
        (
            "out = []; async function* g() { yield 1; yield await Promise.resolve(2); return 3 } \
             (async () => { for await (var x of g()) out.push(x) })()",
            "1,2",
        ),
        (
            "out = []; (async () => { for await (var x of [Promise.resolve('a'), 'b']) out.push(x) })()",
            "a,b",
        ),
        (
            "out = ''; async function* g() { try { yield 1 } finally { out += 'f' } } \
             var it = g(); it.next().then(() => it.return('r')).then(r => out += r.value + r.done)",
            "frtrue",
        ),
        (
            "out = []; async function* g() { yield* [1, 2] } var it = g(); \
             it.next().then(r => out.push(r.value)); it.next().then(r => out.push(r.value)); it.next().then(r => out.push(r.done))",
            "1,2,true",
        ),
        (
            "out = ''; var it = { [Symbol.asyncIterator]() { return { i: 0, next() { return Promise.resolve({ value: this.i++, done: this.i > 3 }) }, return() { out += 'closed'; return {} } } } }; \
             (async () => { for await (var x of it) { out += x; if (x == 1) break } })()",
            "01closed",
        ),
        (
            "out = ''; async function* g() { throw new Error('e') } g().next().catch(e => out = e.message)",
            "e",
        ),
        (
            "Object.prototype.toString.call(async function*(){}())",
            "[object AsyncGenerator]",
        ),
    ]);
}

#[test]
fn collections() {
    check(&[
        (
            "var m = new Map([[1, 'a'], ['k', 'b']]); m.set(NaN, 'n').set(-0, 'z'); \
             [m.size, m.get(1), m.get('k'), m.get(NaN), m.get(0), m.has('x')].join()",
            "4,a,b,n,z,false",
        ),
        (
            "var m = new Map([[1, 1], [2, 2], [3, 3]]); var out = []; \
             for (var [k] of m) { out.push(k); if (k == 1) { m.delete(2); m.set(4, 4) } } out.join()",
            "1,3,4",
        ),
        (
            "var m = new Map(); for (var i = 0; i < 100; i++) m.set(i, i); \
             for (var i = 0; i < 95; i++) m.delete(i); [...m.keys()].join()",
            "95,96,97,98,99",
        ),
        (
            "var s = new Set('abca'); var it = s.values(); it.next(); s.clear(); s.add('z'); \
             [s.size, it.next().value, [...s.entries()][0].join('-')].join()",
            "1,z,z-z",
        ),
        (
            "var s = new Set([1]); var o = []; s.forEach(function (v, k, c) { o.push(v, k, c === s, this.t) }, { t: 'T' }); o.join()",
            "1,1,true,T",
        ),
        (
            "var k = {}; var w = new WeakMap([[k, 1]]); var ws = new WeakSet([k]); \
             [w.get(k), w.has({}), ws.has(k), w.delete(k), w.has(k)].join()",
            "1,false,true,true,false",
        ),
        (
            "try { new WeakMap().set(1, 1) } catch (e) { e instanceof TypeError }",
            "true",
        ),
        ("try { Map() } catch (e) { e instanceof TypeError }", "true"),
        (
            "Object.prototype.toString.call(new Map().entries()) + Map.prototype[Symbol.iterator].name",
            "[object Map Iterator]entries",
        ),
        ("Set.prototype.keys === Set.prototype.values", "true"),
    ]);
}

#[test]
fn reflect_and_proxy() {
    check(&[
        (
            "var log = []; var p = new Proxy({ a: 1 }, { get(t, k, r) { log.push(String(k)); return Reflect.get(t, k, r) } }); \
             [p.a, p.b, log.join()].join()",
            "1,,a,b",
        ),
        (
            "var p = new Proxy({}, { ownKeys() { return ['x', 'y'] }, getOwnPropertyDescriptor(t, k) { return { value: k, enumerable: true, configurable: true } } }); \
             Object.keys(p).join() + JSON.stringify(Object.getOwnPropertyDescriptor(p, 'x'))",
            "x,y{\"value\":\"x\",\"writable\":false,\"enumerable\":true,\"configurable\":true}",
        ),
        (
            "var t = {}; Object.defineProperty(t, 'k', { value: 1 }); var p = new Proxy(t, { get() { return 2 } }); \
             try { p.k } catch (e) { e instanceof TypeError }",
            "true",
        ),
        (
            "var r = Proxy.revocable({}, {}); r.revoke(); try { r.proxy.x } catch (e) { e instanceof TypeError }",
            "true",
        ),
        (
            "var f = new Proxy(function (a, b) { return a + b }, { apply(t, th, args) { return t(...args) * 10 } }); \
             [f(1, 2), typeof f, Array.isArray(new Proxy([], {}))].join()",
            "30,function,true",
        ),
        (
            "class A { constructor(x) { this.x = x } } var P = new Proxy(A, {}); var o = new P(5); \
             [o.x, o instanceof A, 'x' in new Proxy(o, { has() { return false } })].join()",
            "5,true,false",
        ),
        (
            "[Reflect.has({ a: 1 }, 'a'), Reflect.ownKeys({ b: 1, [Symbol.iterator]: 0 }).length, \
             Reflect.apply(Math.max, null, [1, 3]), Reflect.construct(Error, ['m']).message == 'm', \
             Reflect.defineProperty(Object.freeze({}), 'x', { value: 1 }), Reflect.getPrototypeOf([]) === Array.prototype].join()",
            "true,2,3,true,false,true",
        ),
        (
            "var p = new Proxy({}, { set(t, k, v) { t[k] = v * 2; return true }, deleteProperty(t, k) { return false } }); \
             p.a = 2; [p.a, delete p.a, Reflect.set(p, 'b', 1), p.b].join()",
            "4,false,true,2",
        ),
        (
            "var p = {}; for (var i = 0; i < 100000; i++) p = new Proxy(p, {}); try { p.x; 'ok' } catch (e) { e instanceof RangeError }",
            "true",
        ),
    ]);
}

/// Suspended frames, promise reactions, collection entries and WeakMap ephemerons survive a
/// collection at every safepoint.
#[test]
fn gc_stress_b1() {
    let cases = [
        (
            "var w = new WeakMap(); var keys = [];              for (var i = 0; i < 50; i++) { var k = { i }; keys.push(k); w.set(k, { v: i, back: k }) }              for (var i = 0; i < 50; i++) w.set({}, {});              var s = 0; for (var k of keys) s += w.get(k).v; s",
            "1225",
        ),
        (
            "var w = new WeakMap(); var a = {}; (function () { var b = {}; w.set(a, b); w.set(b, { x: 7 }) })();              for (var i = 0; i < 50; i++) [i]; w.get(w.get(a)).x",
            "7",
        ),
        (
            "var m = new Map(); for (var i = 0; i < 60; i++) m.set('k' + i, { i }); var it = m.values(); it.next();              for (var i = 0; i < 50; i++) m.delete('k' + i); var s = 0; for (var v of it) s += v.i; s",
            "545",
        ),
        (
            "async function f(n) { var t = 0; for (var i = 0; i < n; i++) t += await { i }.i; return t } f(30).then(v => out = v)",
            "435",
        ),
        (
            "function* g() { for (var i = 0; i < 30; i++) yield { i } } var s = 0; for (var o of g()) s += o.i; s",
            "435",
        ),
        (
            "var p = new Proxy({}, { get(t, k) { return [k, { k }].length } }); var s = 0; for (var i = 0; i < 30; i++) s += p['x' + i]; s",
            "60",
        ),
    ];
    for (src, want) in cases {
        assert_eq!(run_with(src, true), want, "{src}");
    }
}
