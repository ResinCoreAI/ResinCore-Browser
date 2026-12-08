//! WP-B3 behaviour (phase-4 design §9.2 groups 6 and 7): BigInt, ArrayBuffer, the typed
//! arrays, DataView and modules.
//!
//! Each case runs a script (the job queue drains after it), then reads the global `out`
//! when the case defines it, otherwise the script's completion value.

use resincore_script::vm::{EvalError, Runtime, RuntimeLimits};

fn run(src: &str, gc_stress: bool) -> String {
    let mut rt = Runtime::new(RuntimeLimits {
        gc_stress,
        max_steps: Some(50_000_000),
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

const BIGINT_CASES: &[(&str, &str)] = &[
    ("typeof 1n", "bigint"),
    ("String(2n ** 100n)", "1267650600228229401496703205376"),
    ("(0x1fn + 0o7n + 0b1n + 1_000n).toString()", "1039"),
    ("String(-7n / 2n) + ',' + String(-7n % 2n)", "-3,-1"),
    (
        "String(-5n >> 1n) + ',' + String(1n << 70n)",
        "-3,1180591620717411303424",
    ),
    (
        "String(~5n) + ',' + String(-1n & 0xffn) + ',' + String(5n ^ -3n)",
        "-6,255,-8",
    ),
    (
        "1n == 1 && 1n == '1' && 2n > 1 && 1n < 1.5 && !(1n === 1)",
        "true",
    ),
    ("10n > '9' && '0x10' == 16n && !(1n == 'x')", "true"),
    (
        "1n + 1",
        "throws TypeError: Cannot mix BigInt and other types, use explicit conversions",
    ),
    ("1n / 0n", "throws RangeError: Division by zero"),
    (
        "+1n",
        "throws TypeError: Cannot convert a BigInt value to a number",
    ),
    ("1n >>> 0n", "throws TypeError*"),
    ("var x = 5n; x++; ++x; String(x) + typeof x", "7bigint"),
    ("'' + 12345678901234567890n", "12345678901234567890"),
    ("BigInt('0x10') + BigInt(' 42 ') + BigInt(true)", "59"),
    ("BigInt(1.5)", "throws RangeError*"),
    ("BigInt('1.5')", "throws SyntaxError*"),
    ("Number(2n ** 64n)", "18446744073709552000"),
    (
        "String(BigInt.asIntN(8, 255n)) + String(BigInt.asUintN(8, -1n))",
        "-1255",
    ),
    ("(255n).toString(16) + (-255n).toString(2)", "ff-11111111"),
    (
        "Object(1n) instanceof BigInt && typeof Object(1n) === 'object'",
        "true",
    ),
    ("Object.prototype.toString.call(1n)", "[object BigInt]"),
    (
        "JSON.stringify(1n)",
        "throws TypeError: Do not know how to serialize a BigInt",
    ),
    ("new Map([[1n, 'a']]).get(1n)", "a"),
    ("[0n, 1n].map(Boolean).join()", "false,true"),
    ("var o = {1n: 'x'}; o[1]", "x"),
    ("2n ** -1n", "throws RangeError*"),
    ("String(2n ** 1000000000n)", "throws RangeError*"),
    ("new BigInt(1)", "throws TypeError*"),
];

#[test]
fn bigint() {
    check_with(BIGINT_CASES, false);
}

#[test]
fn bigint_gc_stress() {
    check_with(BIGINT_CASES, true);
}

// ---- modules ----

/// Serves modules from a table; `async` delays every load until `provide_module`.
struct Modules {
    table: Vec<(String, String)>,
    asynchronous: bool,
    requested: Vec<String>,
}

impl resincore_script::vm::HostState for Modules {
    fn group(&self, _id: resincore_script::vm::HostId) -> resincore_script::vm::HostGroup {
        resincore_script::vm::HostGroup::Free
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
        _referrer: Option<&str>,
    ) -> Result<String, String> {
        Ok(specifier.to_string())
    }
    fn load_module(&mut self, key: &str) -> resincore_script::vm::ModuleSource {
        use resincore_script::vm::ModuleSource;
        if self.asynchronous {
            self.requested.push(key.to_string());
            return ModuleSource::Pending;
        }
        match self.table.iter().find(|(k, _)| k == key) {
            Some((_, s)) => ModuleSource::Ready(s.clone()),
            None => ModuleSource::Failed("not found".to_string()),
        }
    }
    fn import_meta(&mut self, key: &str) -> Vec<(String, String)> {
        vec![("url".to_string(), format!("test:{key}"))]
    }
}

/// Run module `main` of `table` (`name = source` entries separated by `---`), then report
/// the global `out` or the error.
fn run_modules(spec: &str, asynchronous: bool) -> String {
    let mut table = Vec::new();
    for part in spec.split("---") {
        if let Some((k, v)) = part.split_once('=') {
            table.push((k.trim().to_string(), v.to_string()));
        }
    }
    let mut rt = Runtime::new(RuntimeLimits {
        max_steps: Some(50_000_000),
        ..RuntimeLimits::default()
    });
    rt.set_host_state(Box::new(Modules {
        table: table.clone(),
        asynchronous,
        requested: Vec::new(),
    }));
    let main = table
        .iter()
        .find(|(k, _)| k == "main")
        .map(|(_, s)| s.clone())
        .unwrap_or_default();
    let mut r = rt.eval_module("main", &main);
    for _ in 0..100 {
        let req: Vec<String> = match rt.host_state_mut::<Modules>() {
            Some(h) => std::mem::take(&mut h.requested),
            None => Vec::new(),
        };
        if req.is_empty() {
            break;
        }
        for k in req {
            let src = table.iter().find(|(n, _)| *n == k).map(|(_, s)| s.clone());
            let res = match &src {
                Some(s) => rt.provide_module(&k, Ok(s)),
                None => rt.provide_module(&k, Err("not found")),
            };
            if r.is_ok() {
                r = res;
            }
        }
    }
    match r {
        Ok(()) => {}
        Err(EvalError::Thrown { message, .. }) => return format!("throws {message}"),
        Err(EvalError::Syntax(e)) => return format!("early {}", e.message),
        Err(EvalError::Terminated(t)) => return format!("terminated {t:?}"),
    }
    match rt.eval_script("String(globalThis.out)") {
        Ok(v) => rt.display(v),
        Err(_) => "?".to_string(),
    }
}

const MODULE_CASES: &[(&str, &str)] = &[
    (
        "main = import {a, f} from 'b'; globalThis.out = a + f(); --- b = export let a = 1; export function f() { return 2; }",
        "3",
    ),
    (
        "main = import d from 'b'; globalThis.out = d; --- b = export default 40 + 2;",
        "42",
    ),
    (
        "main = import d from 'b'; globalThis.out = d.name + d(); --- b = export default function () { return 1; }",
        "default1",
    ),
    (
        "main = import * as ns from 'b'; globalThis.out = Object.keys(ns).join() + ns[Symbol.toStringTag] + Object.isExtensible(ns) + Object.getPrototypeOf(ns); --- b = export var z = 1, a = 2; export { a as m };",
        "a,m,zModulefalsenull",
    ),
    // Live bindings.
    (
        "main = import {n, inc} from 'b'; inc(); inc(); globalThis.out = n; --- b = export let n = 0; export function inc() { n++; }",
        "2",
    ),
    // Cycles: hoisted functions are available before evaluation.
    (
        "main = import {f} from 'b'; export function g() { return 'g'; } globalThis.out = f(); --- b = import {g} from 'main'; export function f() { return g() + 'f'; }",
        "gf",
    ),
    // TDZ through a cycle.
    (
        "main = import 'b'; export let x = 1; --- b = import {x} from 'main'; try { x; globalThis.out = 'no'; } catch (e) { globalThis.out = e.constructor.name; }",
        "ReferenceError",
    ),
    // Re-exports and star exports.
    (
        "main = import {a, b, ns} from 'r'; globalThis.out = a + b + ns.c; --- r = export {a} from 'x'; export * from 'y'; export * as ns from 'y'; --- x = export const a = 'A'; --- y = export const b = 'B', c = 'C';",
        "ABC",
    ),
    (
        "main = import {nope} from 'b'; --- b = export const a = 1;",
        "throws SyntaxError*",
    ),
    (
        "main = import {a} from 'r'; --- r = export * from 'x'; export * from 'y'; --- x = export const a = 1; --- y = export const a = 2;",
        "throws SyntaxError*",
    ),
    ("main = import 'missing';", "throws TypeError*"),
    (
        "main = import 'b'; --- b = let x = ;",
        "throws SyntaxError*",
    ),
    // Evaluation order and errors.
    (
        "main = import 'b'; import 'c'; globalThis.out += 'm'; --- b = globalThis.out = 'b'; --- c = import 'b'; globalThis.out += 'c';",
        "bcm",
    ),
    (
        "main = import 'b'; --- b = throw new RangeError('boom');",
        "throws RangeError: boom",
    ),
    // Module code is strict; `this` is undefined.
    (
        "main = globalThis.out = [this, (() => this)(), typeof eval('var q = 1; q')].join();",
        ",,number",
    ),
    // import.meta
    (
        "main = globalThis.out = import.meta.url + (import.meta === import.meta) + Object.getPrototypeOf(import.meta);",
        "test:maintruenull",
    ),
    // Dynamic import.
    (
        "main = import('b').then(ns => { globalThis.out = ns.v; }); --- b = export const v = 7;",
        "7",
    ),
    (
        "main = import('nope').catch(e => { globalThis.out = e.constructor.name; });",
        "TypeError",
    ),
    (
        "main = globalThis.out = typeof import('b'); --- b = ;",
        "object",
    ),
    (
        "main = import('b').then(ns => import('b').then(ns2 => { globalThis.out = ns === ns2; })); --- b = export {};",
        "true",
    ),
    // Namespace objects.
    (
        "main = import * as ns from 'b'; globalThis.out = [Reflect.deleteProperty(ns, 'a'), Reflect.deleteProperty(ns, 'zz'), Reflect.set(ns, 'a', 1), 'a' in ns, Reflect.defineProperty(ns, 'a', {value: 1}), JSON.stringify(Object.getOwnPropertyDescriptor(ns, 'a'))].join(); --- b = export var a = 1;",
        "false,true,false,true,true,{\"value\":1,\"writable\":true,\"enumerable\":true,\"configurable\":false}",
    ),
    (
        "main = import * as ns from 'main'; try { ns.x; } catch (e) { globalThis.out = e.constructor.name; } export let x = 1;",
        "ReferenceError",
    ),
    (
        "main = import {x} from 'b'; x = 2; --- b = export let x = 1;",
        "throws TypeError*",
    ),
];

#[test]
fn modules() {
    let mut failures = Vec::new();
    for asynchronous in [false, true] {
        for (src, want) in MODULE_CASES {
            let got = run_modules(src, asynchronous);
            if !(got == *want || want.ends_with('*') && got.starts_with(&want[..want.len() - 1])) {
                failures.push(format!(
                    "  [{asynchronous}] {src}\n    want: {want}\n    got:  {got}"
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
