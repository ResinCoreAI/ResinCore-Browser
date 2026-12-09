//! Shapes and inline caches (phase-4 design §8.2, WP-VM2): property access in a loop does
//! not look keys up, and caches never change what a script observes.

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits};

fn eval(rt: &mut Runtime, src: &str) -> String {
    match rt.eval_script(src) {
        Ok(v) => rt.display(v),
        Err(EvalError::Thrown { message, .. }) => format!("throws {message}"),
        Err(EvalError::Syntax(e)) => format!("early {}", e.message),
        Err(EvalError::Terminated(t)) => format!("terminated {t:?}"),
    }
}

/// Run `src` on a fresh runtime; returns the result and the keyed property lookups made.
fn run_counted(src: &str) -> (String, u64) {
    let mut rt = Runtime::new(RuntimeLimits::default());
    let before = rt.property_lookups();
    let r = eval(&mut rt, src);
    (r, rt.property_lookups() - before)
}

#[test]
fn own_property_loop_does_not_look_up_keys() {
    let (r, n) = run_counted("var o={x:1,y:2}; var s=0; for (var i=0;i<100000;i++) s+=o.x+o.y; s");
    assert_eq!(r, "300000");
    eprintln!("own property loop: {n} lookups");
    assert!(n < 100, "{n} keyed lookups for 200000 property reads");
}

#[test]
fn prototype_method_loop_does_not_look_up_keys() {
    let (r, n) = run_counted(
        "function P(v){ this.v = v; }
         P.prototype.get = function(){ return this.v; };
         var p = new P(3); var s = 0;
         for (var i = 0; i < 100000; i++) s += p.get();
         s",
    );
    assert_eq!(r, "300000");
    eprintln!("prototype method loop: {n} lookups");
    assert!(n < 200, "{n} keyed lookups for 100000 method calls");
}

#[test]
fn constructor_adds_hit_transition_cache() {
    let (r, n) = run_counted(
        "function Pt(x, y){ this.x = x; this.y = y; }
         var s = 0;
         for (var i = 0; i < 20000; i++) { var p = new Pt(i, 1); s += p.x + p.y; }
         s",
    );
    assert_eq!(r, "200010000");
    eprintln!("constructor loop: {n} lookups");
    // `new` reads `prototype` once per construction; the adds and reads are cached.
    assert!(n < 25_000, "{n} keyed lookups");
}

#[test]
fn caches_stay_correct_when_shapes_change() {
    let mut rt = Runtime::new(RuntimeLimits::default());
    let cases: &[(&str, &str)] = &[
        // Own property layout changes mid-loop: add, delete + re-add, accessor.
        (
            "var o = {x:1, y:2}; var s = 0;
             for (var i = 0; i < 1000; i++) {
               if (i == 500) o.z = 3;
               if (i == 700) { delete o.x; o.x = 10; }
               if (i == 800) Object.defineProperty(o, 'y', {get(){ return 100; }});
               s += o.x + o.y;
             } s",
            "25300",
        ),
        // Prototype value changes, own shadowing, delete, prototype swap.
        (
            "var proto = {m: 1}; var o = Object.create(proto); var s = 0;
             for (var i = 0; i < 100; i++) {
               if (i == 50) proto.m = 2;
               if (i == 60) o.m = 5;
               if (i == 70) delete o.m;
               if (i == 80) Object.setPrototypeOf(o, {m: 7});
               s += o.m;
             } s",
            "280",
        ),
        // A setter appears on the prototype: cached adds must stop.
        (
            "var log = 0; var P = {}; var s = 0;
             function mk(){ var o = Object.create(P); o.a = 1; return o; }
             for (var i = 0; i < 100; i++) {
               if (i == 50) Object.defineProperty(P, 'a', {set(v){ log++; }, configurable: true});
               if (mk().hasOwnProperty('a')) s++;
             } s + ',' + log",
            "50,50",
        ),
        // A read-only property appears on the prototype.
        (
            "var P = {}; var s = 0;
             function mk(){ var o = Object.create(P); o.r = 1; return o; }
             for (var i = 0; i < 100; i++) {
               if (i == 30) Object.defineProperty(P, 'r', {value: 0, writable: false});
               s += mk().r;
             } s",
            "30",
        ),
        // Non-extensible receivers with the cached shape.
        (
            "var s = 0;
             for (var i = 0; i < 10; i++) {
               var o = {}; if (i >= 5) Object.preventExtensions(o);
               o.q = 1; if (o.q === 1) s++;
             } s",
            "5",
        ),
        (
            "'use strict'; var s = '';
             for (var i = 0; i < 4; i++) {
               var o = {q: 0}; if (i >= 2) Object.freeze(o);
               try { o.q = 1; s += o.q; } catch (e) { s += 'T'; }
             } s",
            "11TT",
        ),
        // Accessors are never cached as data.
        (
            "var n = 0; var o = { get g(){ return ++n; } }; var s = 0;
             for (var i = 0; i < 10; i++) s += o.g; s",
            "55",
        ),
        // Exotic receivers at a cached site.
        (
            "function f(o){ return o.x; } var s = 0;
             for (var i = 0; i < 10; i++) s += f({x: 1});
             s += f(new Proxy({x: 1}, {get(){ return 100; }}));
             var a = [1, 2]; a.x = 1000; s += f(a);
             s += f(Object.assign(new Uint8Array(2), {x: 10000}));
             s",
            "11110",
        ),
        (
            "function len(o){ return o.length; } var s = 0;
             for (var i = 0; i < 5; i++) s += len({length: 1});
             s += len([1, 2, 3]) + len('abcd') + len(new String('xy'));
             s",
            "14",
        ),
        (
            "function setx(o){ o.x = 5; return o.x; } var s = 0;
             for (var i = 0; i < 5; i++) s += setx({});
             var log = []; var p = new Proxy({}, {set(t, k, v){ log.push(k); t[k] = v * 2; return true; }});
             s += setx(p);
             s + ',' + log",
            "35,x",
        ),
        // Typed arrays: canonical numeric string keys are not ordinary.
        (
            "function g(o){ return o.Infinity; }
             var s = 0; for (var i = 0; i < 5; i++) s += g({Infinity: 1});
             s + ',' + g(new Uint8Array(1))",
            "5,undefined",
        ),
        // Many properties (dictionary mode) and deletes of a middle property.
        (
            "var o = {}; for (var i = 0; i < 100; i++) o['p' + i] = i;
             var s = 0; for (var j = 0; j < 10; j++) s += o.p99 + o.p0;
             delete o.p50; s += o.p99 + Object.keys(o).length; s",
            "1188",
        ),
        (
            "var o = {b: 1, a: 2, 1: 'x', 0: 'y'}; o.c = 3; delete o.a; o.a = 4;
             Object.keys(o).join()",
            "0,1,b,c,a",
        ),
        // Deleting the last property returns to the parent shape.
        (
            "var o = {a: 1}; var s = 0;
             for (var i = 0; i < 10; i++) { o.b = i; s += o.b; delete o.b; s += (o.b === undefined) ? 0 : 1000; }
             s + ',' + JSON.stringify(o)",
            "45,{\"a\":1}",
        ),
        // Methods inherited through several levels (class hierarchy).
        (
            "class A { m(){ return 1; } } class B extends A {} class C extends B { n(){ return this.m() + 1; } }
             var c = new C(); var s = 0; for (var i = 0; i < 100; i++) s += c.n();
             B.prototype.m = function(){ return 10; }; s += c.n();
             s",
            "211",
        ),
    ];
    let mut failures = Vec::new();
    for (src, want) in cases {
        for stress in [false, true] {
            let mut fresh = Runtime::new(RuntimeLimits {
                gc_stress: stress,
                ..RuntimeLimits::default()
            });
            let got = eval(&mut fresh, src);
            if got != *want {
                failures.push(format!(
                    "  {src}\n    stress {stress} want {want}, got {got}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // Also run them all on one runtime, so caches and shapes are shared across scripts.
    for (src, want) in cases {
        let got = eval(&mut rt, src);
        assert_eq!(got, *want, "shared runtime: {src}");
    }
}

#[test]
fn global_caches_see_new_lexical_bindings_and_deletes() {
    let mut rt = Runtime::new(RuntimeLimits::default());
    assert_eq!(
        eval(
            &mut rt,
            "globalThis.gw = 1; function rd(){ return gw; } function wr(v){ gw = v; }
             var s = 0; for (var i = 0; i < 10; i++) { wr(i); s += rd(); } s"
        ),
        "45"
    );
    assert_eq!(
        eval(&mut rt, "let gw = 2; rd() + ',' + globalThis.gw"),
        "2,9"
    );
    assert_eq!(eval(&mut rt, "wr(7); gw + ',' + globalThis.gw"), "7,9");
    assert_eq!(
        eval(
            &mut rt,
            "globalThis.gz = 1; function rz(){ return gz; } rz(); rz(); delete globalThis.gz;
             try { rz(); } catch (e) { e.constructor.name }"
        ),
        "ReferenceError"
    );
    assert_eq!(
        eval(
            &mut rt,
            "var gq = 1; function wq(v){ gq = v; } wq(2); wq(3);
             Object.defineProperty(globalThis, 'gq', {writable: false}); wq(4); gq"
        ),
        "3"
    );
}

#[test]
fn shape_tree_is_compacted_by_the_collector() {
    let mut rt = Runtime::new(RuntimeLimits::default());
    let realm = rt.shape_count();
    eprintln!("shapes after realm creation: {realm}");
    assert_eq!(
        eval(
            &mut rt,
            "function rd(o){ return o.k; }
             var keep = {k: 1}; var s = rd(keep) + rd(keep);
             for (var i = 0; i < 80000; i++) { var o = {}; o['u' + i] = i; }
             s"
        ),
        "2"
    );
    rt.collect_garbage();
    let after = rt.shape_count();
    eprintln!("shapes after compaction: {after}");
    assert!(after < 1 << 16, "{after} shapes after collection");
    // Shape ids changed: caches were cleared and must refill correctly.
    assert_eq!(
        eval(
            &mut rt,
            "var t = 0; for (var i = 0; i < 10; i++) t += rd(keep) + rd({k: 2}) + rd({j: 0, k: 3}); t"
        ),
        "60"
    );
}
