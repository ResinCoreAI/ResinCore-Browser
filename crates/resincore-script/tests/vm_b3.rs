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
