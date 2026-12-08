//! WP-B4 behaviour (phase-4 design §21 item 3): the ES2022 syntax production bundles ship
//! (class fields, private names, static blocks, logical assignment, numeric separators)
//! and the small library additions that go with it.
//!
//! Each case runs a script (the job queue drains after it), then reads the global `out`
//! when the case defines it, otherwise the script's completion value.

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits};

fn run(src: &str, gc_stress: bool) -> String {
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
fn check_with(cases: &[(&str, &str)], gc_stress: bool) {
    let mut failures = Vec::new();
    for (src, want) in cases {
        let got = run(src, gc_stress);
        if !(got == *want || want.ends_with('*') && got.starts_with(&want[..want.len() - 1])) {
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

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    check_with(cases, false);
}

const CLASS_CASES: &[(&str, &str)] = &[
    // Public fields.
    (
        "class A { x = 1; y = this.x + 1; static s = 5 } var a = new A(); [a.x, a.y, A.s].join()",
        "1,2,5",
    ),
    (
        "class A { x; } Object.getOwnPropertyNames(new A()).join() + ':' + ('x' in new A())",
        "x:true",
    ),
    (
        "var i = 0; class A { [`k${++i}`] = i; } var a = new A(), b = new A(); \
         [Object.keys(a).join(), a.k1, b.k1, i].join()",
        "k1,1,1,1",
    ),
    (
        "class A { constructor() { this.seen = this.x } x = 1 } new A().seen",
        "1",
    ),
    (
        "class B { constructor() { this.b = 1 } } class D extends B { d = this.b + 1 } \
         var o = new D(); [o.b, o.d].join()",
        "1,2",
    ),
    (
        "class B {} class D extends B { d = 7; constructor() { var f = () => super(); f(); } } new D().d",
        "7",
    ),
    (
        "class A { f = () => this; } var a = new A(); a.f() === a",
        "true",
    ),
    (
        "class A { fn = function() {}; static g = () => 1 } [new A().fn.name, A.g.name].join()",
        "fn,g",
    ),
    (
        "class B { get x() { return 'proto' } } class D extends B { y = super.x } new D().y",
        "proto",
    ),
    (
        "class A { x = 1 } Object.getOwnPropertyDescriptor(new A(), 'x').enumerable",
        "true",
    ),
    // Private fields and methods.
    (
        "class A { #x = 1; get() { return this.#x } inc() { this.#x++; return this.#x } } \
         var a = new A(); [a.get(), a.inc(), a.inc()].join()",
        "1,2,3",
    ),
    (
        "class A { #x = 1; static read(o) { return o.#x } } try { A.read({}) } catch (e) { out = e instanceof TypeError }",
        "true",
    ),
    (
        "class A { #x; static has(o) { return #x in o } } [A.has(new A()), A.has({})].join()",
        "true,false",
    ),
    (
        "class A { #m() { return 42 } call() { return this.#m() } } new A().call()",
        "42",
    ),
    (
        "class A { #m() {} write() { this.#m = 1 } } try { new A().write() } catch (e) { out = e.constructor.name }",
        "TypeError",
    ),
    (
        "class A { #v = 0; get #x() { return this.#v } set #x(v) { this.#v = v * 2 } \
         run() { this.#x = 5; return this.#x } } new A().run()",
        "10",
    ),
    (
        "class A { static #c = 3; static #s() { return A.#c } static get() { return A.#s() } } A.get()",
        "3",
    ),
    (
        "class A { #x = 1; keys() { return Reflect.ownKeys(this).length + Object.getOwnPropertySymbols(this).length } } new A().keys()",
        "0",
    ),
    (
        "class A { #x = 1; f() { return Object.freeze(this), this.#x = 2, this.#x } } new A().f()",
        "2",
    ),
    (
        "class A { #x = 1; static g(o) { return o?.#x } } [A.g(null), A.g(new A())].join()",
        ",1",
    ),
    (
        "class A { #x = 'p'; m() { return this.#x } } var p = new Proxy(new A(), {}); \
         try { p.m() } catch (e) { out = e.constructor.name }",
        "TypeError",
    ),
    (
        "class O { constructor(o) { return o } } class S extends O { #t = 1; static has(o) { return #t in o } } \
         var o = {}; new S(o); try { new S(o) } catch (e) { out = S.has(o) + ':' + e.constructor.name }",
        "true:TypeError",
    ),
    (
        "class A { #x = 1; m() { class B { #x = 2; get(o) { return o.#x } } return new B().get(this) } } \
         try { new A().m() } catch (e) { out = 'TypeError' == e.constructor.name }",
        "true",
    ),
    (
        "class A { #x = 1; m() { var self = this; return (class { get() { return self.#x } }) } } \
         new (new A().m())().get()",
        "1",
    ),
    (
        "class A { #m() {} static same(a, b) { return a.#m === b.#m } } A.same(new A(), new A())",
        "true",
    ),
    (
        "class A { #x = 1; m() { return eval('this.#x') } } new A().m()",
        "1",
    ),
    // `super()` in an arrow called from another function binds the constructor's `this`.
    (
        "var n = 0; class B {} class D extends B { f = ++n; constructor() { super();          function call(g) { return g() } try { call(() => super()) } catch (e) { out = e.constructor.name + n } } }          new D(); out",
        "ReferenceError1",
    ),
    (
        "class B {} class D extends B { constructor() { var a = () => super(); [0].forEach(a); } }          new D() instanceof D",
        "true",
    ),
    // Static blocks.
    (
        "var log = []; class A { static x = 1; static { log.push(this.x, typeof A); } static y = 2 } \
         log.push(A.y); log.join()",
        "1,function,2",
    ),
    ("class A { static #p = 9; static { out = A.#p } }", "9"),
    (
        "var r; class A { static { var v = 1; r = v } } [r, typeof v].join()",
        "1,undefined",
    ),
    // Order: keys evaluate in order, static initializers afterwards.
    (
        "var log = []; class A { static [(log.push('k1'), 'a')] = log.push('i1'); \
         [(log.push('k2'), 'b')] = 0; static { log.push('blk') } } log.join()",
        "k1,k2,i1,blk",
    ),
];

#[test]
fn class_fields_and_private_names() {
    check(CLASS_CASES);
}

#[test]
fn gc_stress_b4() {
    check_with(CLASS_CASES, true);
}

#[test]
fn early_errors() {
    check(&[
        ("class A { m() { this.#x } }", "early *"),
        ("this.#x", "early *"),
        ("class A { #x; #x; }", "early *"),
        ("class A { #constructor() {} }", "early *"),
        ("class A { constructor = 1 }", "early *"),
        ("class A { static prototype = 1 }", "early *"),
        ("class A { x = arguments }", "early *"),
        ("class A { #x; m() { delete this.#x } }", "early *"),
        ("class A { static { await } }", "early *"),
        ("class A { static { return } }", "early *"),
        ("class A extends Object { x = super() }", "early *"),
        ("class A { #x; m() { super.#x } }", "early *"),
        ("class A { #x; m() { 1 + #x in this } }", "early *"),
        ("({a: 1}) ??= 2", "early *"),
        ("1_", "early *"),
        ("1__0", "early *"),
        ("0_1", "early *"),
        // Not errors.
        ("class A { get #x() {} set #x(v) {} }", "undefined"),
        (
            "class A { static; get; set; async; x = function() { return arguments } }",
            "undefined",
        ),
        ("class A { x = () => arguments }", "early *"),
        (
            "class A { 'constructor'() {} static constructor() {} }",
            "undefined",
        ),
        ("class A { #x; m(o) { return #x in o && #x in o } } 1", "1"),
    ]);
}

#[test]
fn logical_assignment_and_literals() {
    check(&[
        (
            "var a = 0; a ||= 5; var b = 1; b &&= 7; var c = null; c ??= 3; [a, b, c].join()",
            "5,7,3",
        ),
        (
            "var n = 0; var o = { get x() { n++; return 1 }, set x(v) { n += 100 } }; o.x ||= 2; n",
            "1",
        ),
        (
            "var f; f ??= function() {}; var o = {}; o.g ??= function() {}; f.name + ':' + o.g.name",
            "f:",
        ),
        ("const k = 1; k ||= 2; k", "1"),
        (
            "const k = 0; try { k ||= 2 } catch (e) { out = e.constructor.name }",
            "TypeError",
        ),
        ("var i = 0, o = {}; o[i++] ??= i; [i, o[0]].join()", "1,1"),
        ("1_000_000 + 0x_1 === 1000001", "early *"),
        (
            "1_000_000 + 0xF_F + 0b1_0 + 0o1_7 + 1.5_0e1_0",
            "15001000272",
        ),
        ("eval('#!/usr/bin/env node\\n1')", "1"),
        ("eval(' #!x\\n1')", "throws *"),
    ]);
}

#[test]
fn library_additions() {
    check(&[
        (
            "[Object.hasOwn({ a: 1 }, 'a'), Object.hasOwn({}, 'toString'), Object.hasOwn([], 'length')].join()",
            "true,false,true",
        ),
        (
            "try { Object.hasOwn(null, 'a') } catch (e) { out = e.constructor.name }",
            "TypeError",
        ),
        (
            "[[1, 2, 3].at(-1), [1, 2, 3].at(0), [1, 2].at(5), 'abc'.at(-2)].join()",
            "3,1,,b",
        ),
        (
            "[[1, 2, 3, 4].findLast(x => x % 2), [1, 2, 3, 4].findLastIndex(x => x > 9)].join()",
            "3,-1",
        ),
        (
            "'a-b-c'.replaceAll('-', '+') + 'aa'.replaceAll('', '.')",
            "a+b+c.a.a.",
        ),
        ("'x'.replaceAll('x', '$&$&')", "xx"),
        (
            "try { 'a'.replaceAll(/a/, 'b') } catch (e) { out = e.constructor.name }",
            "TypeError",
        ),
        (
            "var e = new Error('m', { cause: 7 }); [e.cause, Object.hasOwn(new Error('m', {}), 'cause'), \
          Object.getOwnPropertyDescriptor(e, 'cause').enumerable].join()",
            "7,false,false",
        ),
        ("new TypeError('t', { cause: 'c' }).cause", "c"),
        (
            "var a = new AggregateError([1, 2], 'msg', { cause: 0 }); \
          [a.errors.join(), a.message, a.cause, a instanceof Error, AggregateError.prototype.name].join()",
            "1,2,msg,0,true,AggregateError",
        ),
        (
            "Promise.any([Promise.reject(1), Promise.resolve(2)]).then(v => { out = v })",
            "2",
        ),
        (
            "Promise.any([Promise.reject(1), Promise.reject(2)]).catch(e => { out = e.constructor.name + ':' + e.errors })",
            "AggregateError:1,2",
        ),
        ("Promise.any([]).catch(e => { out = e.errors.length })", "0"),
        (
            "var o = {}; var w = new WeakRef(o); w.deref() === o && Object.prototype.toString.call(w)",
            "[object WeakRef]",
        ),
        (
            "try { new WeakRef(1) } catch (e) { out = e.constructor.name }",
            "TypeError",
        ),
        (
            "var r = new FinalizationRegistry(() => {}); var t = {}; r.register({}, 1, t); \
          [r.unregister(t), r.unregister(t)].join()",
            "true,false",
        ),
    ]);
}
