//! Math functions: `calc()`, `min()`, `max()`, `clamp()` (CSS Values 4 §10; modern-css
//! design §3).
//!
//! A math function is kept in the sheet as its items ([`crate::sheet::Value::Calc`]) and
//! evaluated when the value is computed, because `em`, `rem` and the viewport units are known
//! only then. The result is a linear form `px + pct%`: every unit except `%` folds into
//! pixels at computed-value time, so `min()`/`max()`/`clamp()` over absolute lengths
//! (`clamp(1rem, 3vw, 2rem)`) give a single length. A comparison that mixes percentages with
//! other lengths (`min(100%, 600px)`) cannot be decided before layout and makes the value
//! invalid at computed-value time (the declaration behaves as `unset`).
//!
//! Evaluation is bounded: nesting depth [`MAX_DEPTH`], and every value stays finite.

use crate::syntax::{BlockKind, Item, Token, next_sibling};
use crate::values::Unit;

/// Deepest nesting of math functions and parentheses evaluated.
pub(crate) const MAX_DEPTH: u32 = 32;

/// Largest magnitude of an intermediate result.
const MAX_ABS: f64 = 1e12;

/// The type and value of a math expression.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Calc {
    /// A `<number>`.
    Num(f64),
    /// A `<length-percentage>`: `px` CSS pixels plus `pct` percent.
    Len { px: f64, pct: f64 },
}

impl Calc {
    fn finite(self) -> Option<Calc> {
        let ok = |v: f64| v.is_finite() && v.abs() <= MAX_ABS;
        match self {
            Calc::Num(n) if ok(n) => Some(self),
            Calc::Len { px, pct } if ok(px) && ok(pct) => Some(self),
            _ => None,
        }
    }
}

/// `true` if `name` is a math function this module evaluates.
pub(crate) fn is_math_function(name: &str) -> bool {
    ["calc", "min", "max", "clamp", "-webkit-calc"]
        .iter()
        .any(|n| n.eq_ignore_ascii_case(name))
}

/// `true` if `items[k]` is a math function block.
pub(crate) fn is_math(items: &[Item], k: usize) -> bool {
    matches!(items.get(k), Some(Item::Block { kind: BlockKind::Function(n), .. }) if is_math_function(n))
}

/// Evaluate the math function at `items[k]`. `to_px` converts a dimension to CSS pixels
/// (`None` for a unit that is not a length).
pub(crate) fn eval(
    items: &[Item],
    k: usize,
    to_px: &dyn Fn(f64, Unit) -> Option<f64>,
) -> Option<Calc> {
    function(
        items,
        k,
        &Env {
            to_px,
            check: false,
            angle: false,
        },
        0,
    )
}

/// Evaluate the math function at `items[k]` as an `<angle>`, in degrees (`calc(-6deg + 0 *
/// 4deg)`); `None` if it is not a well-formed angle.
pub(crate) fn eval_angle(items: &[Item], k: usize) -> Option<f64> {
    let env = Env {
        to_px: &|v, _| Some(v),
        check: false,
        angle: true,
    };
    match function(items, k, &env, 0)? {
        Calc::Len { px, pct } => (pct == 0.0).then_some(px),
        Calc::Num(_) => None,
    }
}

/// Evaluation settings.
struct Env<'a> {
    to_px: &'a dyn Fn(f64, Unit) -> Option<f64>,
    /// Type checking only: a comparison that mixes percentages and lengths is well-typed.
    check: bool,
    /// Dimensions are angles (folded into degrees where lengths fold into pixels).
    angle: bool,
}

/// Check that the math function at `items[k]` is a well-formed `<length-percentage>` (or
/// `<length>` when `pct` is false), whatever the font and viewport sizes are.
pub(crate) fn valid_length(items: &[Item], k: usize, pct: bool) -> bool {
    // Every unit converts with factor 1: only the shape and the types are checked.
    let env = Env {
        to_px: &|v, _| Some(v),
        check: true,
        angle: false,
    };
    match function(items, k, &env, 0) {
        Some(Calc::Len { pct: p, .. }) => pct || p == 0.0,
        // `calc(0)` is a number, not a length (CSS Values 4 §10.9).
        _ => false,
    }
}

fn function(items: &[Item], k: usize, env: &Env<'_>, depth: u32) -> Option<Calc> {
    if depth >= MAX_DEPTH {
        return None;
    }
    let Some(Item::Block { kind, end }) = items.get(k) else {
        return None;
    };
    let (s, e) = (k + 1, (*end as usize).min(items.len()));
    let name = match kind {
        BlockKind::Function(n) => n.to_ascii_lowercase(),
        BlockKind::Paren => "calc".to_owned(),
        _ => return None,
    };
    match name.as_str() {
        "calc" | "-webkit-calc" => sum(items, s, e, env, depth + 1),
        "min" | "max" | "clamp" => {
            let mut args = Vec::new();
            let mut start = s;
            let mut i = s;
            while i < e {
                if matches!(items.get(i), Some(Item::Token(Token::Comma))) {
                    args.push((start, i));
                    start = i + 1;
                }
                i = next_sibling(items, i).max(i + 1);
            }
            args.push((start, e));
            if args.len() > 64 {
                return None;
            }
            let vals = args
                .iter()
                .map(|&(a, b)| sum(items, a, b, env, depth + 1))
                .collect::<Option<Vec<_>>>()?;
            match name.as_str() {
                "min" => fold(&vals, f64::min, env.check),
                "max" => fold(&vals, f64::max, env.check),
                _ => {
                    let [lo, v, hi] = vals.as_slice() else {
                        return None;
                    };
                    let inner = fold(&[*v, *hi], f64::min, env.check)?;
                    fold(&[*lo, inner], f64::max, env.check)
                }
            }
        }
        _ => None,
    }
}

/// Fold `min`/`max` over values of one type. Lengths must be all pixels or all percentages
/// (`mixed_ok`: any lengths, for type checking).
fn fold(vals: &[Calc], f: fn(f64, f64) -> f64, mixed_ok: bool) -> Option<Calc> {
    let first = *vals.first()?;
    match first {
        Calc::Num(_) => {
            let mut acc: Option<f64> = None;
            for v in vals {
                let Calc::Num(n) = v else { return None };
                acc = Some(acc.map_or(*n, |a| f(a, *n)));
            }
            Calc::Num(acc?).finite()
        }
        Calc::Len { .. } => {
            let all_px = vals
                .iter()
                .all(|v| matches!(v, Calc::Len { pct, .. } if *pct == 0.0));
            let all_pct = vals
                .iter()
                .all(|v| matches!(v, Calc::Len { px, .. } if *px == 0.0));
            let mut px_acc: Option<f64> = None;
            let mut pct_acc: Option<f64> = None;
            for v in vals {
                let Calc::Len { px, pct } = v else {
                    return None;
                };
                px_acc = Some(px_acc.map_or(*px, |a| f(a, *px)));
                pct_acc = Some(pct_acc.map_or(*pct, |a| f(a, *pct)));
            }
            if all_px {
                Calc::Len {
                    px: px_acc?,
                    pct: 0.0,
                }
                .finite()
            } else if all_pct {
                Calc::Len {
                    px: 0.0,
                    pct: pct_acc?,
                }
                .finite()
            } else if mixed_ok {
                // Type checking: keep a non-zero percentage part so a `<length>`-only
                // property rejects it.
                Calc::Len { px: 1.0, pct: 1.0 }.finite()
            } else {
                None
            }
        }
    }
}

/// `<calc-sum>` over the siblings `s..e`.
fn sum(items: &[Item], s: usize, e: usize, env: &Env<'_>, depth: u32) -> Option<Calc> {
    // Split into operands and operators; whitespace is significant around `+` and `-`.
    let mut parts: Vec<usize> = Vec::new();
    let mut i = s;
    while i < e {
        if !matches!(items.get(i), Some(Item::Token(Token::Whitespace))) {
            parts.push(i);
        }
        i = next_sibling(items, i).max(i + 1);
    }
    if parts.is_empty() || parts.len() > 4096 {
        return None;
    }
    let mut total: Option<Calc> = None;
    let mut sign = 1.0;
    let mut idx = 0;
    loop {
        // One `<calc-product>`.
        let mut acc = value(items, *parts.get(idx)?, env, depth)?;
        idx += 1;
        while let Some(&p) = parts.get(idx) {
            match items.get(p) {
                Some(Item::Token(Token::Delim('*'))) => {
                    let rhs = value(items, *parts.get(idx + 1)?, env, depth)?;
                    acc = mul(acc, rhs)?;
                    idx += 2;
                }
                Some(Item::Token(Token::Delim('/'))) => {
                    let Calc::Num(d) = value(items, *parts.get(idx + 1)?, env, depth)? else {
                        return None;
                    };
                    if d == 0.0 {
                        return None;
                    }
                    acc = mul(acc, Calc::Num(1.0 / d))?;
                    idx += 2;
                }
                _ => break,
            }
        }
        let term = mul(acc, Calc::Num(sign))?;
        total = Some(match total {
            None => term,
            Some(t) => add(t, term)?,
        });
        let Some(&op) = parts.get(idx) else {
            return total?.finite();
        };
        sign = match items.get(op) {
            Some(Item::Token(Token::Delim('+'))) => 1.0,
            Some(Item::Token(Token::Delim('-'))) => -1.0,
            _ => return None,
        };
        // `+` and `-` must have whitespace on both sides.
        let ws = |j: usize| matches!(items.get(j), Some(Item::Token(Token::Whitespace)));
        if !ws(op.wrapping_sub(1)) || !ws(op + 1) {
            return None;
        }
        idx += 1;
    }
}

fn value(items: &[Item], k: usize, env: &Env<'_>, depth: u32) -> Option<Calc> {
    match items.get(k)? {
        Item::Token(Token::Number(n)) => Some(Calc::Num(n.value)),
        Item::Token(Token::Percentage(n)) if !env.angle => Some(Calc::Len {
            px: 0.0,
            pct: n.value,
        }),
        Item::Token(Token::Dimension(n, u)) if env.angle => {
            let deg = match u.to_ascii_lowercase().as_str() {
                "deg" => 1.0,
                "grad" => 0.9,
                "rad" => 180.0 / core::f64::consts::PI,
                "turn" => 360.0,
                _ => return None,
            };
            Some(Calc::Len {
                px: n.value * deg,
                pct: 0.0,
            })
        }
        Item::Token(Token::Dimension(n, u)) => {
            let unit = Unit::from_name(u)?;
            if unit == Unit::Percent {
                return None;
            }
            Some(Calc::Len {
                px: (env.to_px)(n.value, unit)?,
                pct: 0.0,
            })
        }
        Item::Token(Token::Ident(n)) => match n.to_ascii_lowercase().as_str() {
            "e" => Some(Calc::Num(core::f64::consts::E)),
            "pi" => Some(Calc::Num(core::f64::consts::PI)),
            _ => None,
        },
        Item::Block { .. } => function(items, k, env, depth + 1),
        _ => None,
    }
    .and_then(Calc::finite)
}

fn mul(a: Calc, b: Calc) -> Option<Calc> {
    match (a, b) {
        (Calc::Num(x), Calc::Num(y)) => Calc::Num(x * y).finite(),
        (Calc::Num(x), Calc::Len { px, pct }) | (Calc::Len { px, pct }, Calc::Num(x)) => {
            Calc::Len {
                px: px * x,
                pct: pct * x,
            }
            .finite()
        }
        _ => None,
    }
}

fn add(a: Calc, b: Calc) -> Option<Calc> {
    match (a, b) {
        (Calc::Num(x), Calc::Num(y)) => Calc::Num(x + y).finite(),
        (Calc::Len { px: a, pct: p }, Calc::Len { px: b, pct: q }) => Calc::Len {
            px: a + b,
            pct: p + q,
        }
        .finite(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax;

    fn run(src: &str, em: f64) -> Option<Calc> {
        let items = syntax::tokenize_items(src, 100_000, 100).0;
        let k = (0..items.len()).find(|&i| !items[i].is_ws())?;
        eval(&items, k, &|v, u| match u {
            Unit::Px => Some(v),
            Unit::Em | Unit::Rem => Some(v * em),
            Unit::Vw => Some(v * 12.8),
            _ => None,
        })
    }

    fn len(px: f64, pct: f64) -> Option<Calc> {
        Some(Calc::Len { px, pct })
    }

    #[test]
    fn arithmetic() {
        assert_eq!(run("calc(100% - 20px)", 16.0), len(-20.0, 100.0));
        assert_eq!(run("calc(2 * 3em + 4px)", 10.0), len(64.0, 0.0));
        assert_eq!(run("calc((1px + 2px) * 2)", 16.0), len(6.0, 0.0));
        assert_eq!(run("calc(10px / 4)", 16.0), len(2.5, 0.0));
        assert_eq!(run("calc(2 * 3)", 16.0), Some(Calc::Num(6.0)));
        assert_eq!(run("calc(1px + calc(2px * 3))", 16.0), len(7.0, 0.0));
    }

    #[test]
    fn comparisons() {
        assert_eq!(run("min(10px, 2em)", 4.0), len(8.0, 0.0));
        assert_eq!(run("max(10px, 2em)", 4.0), len(10.0, 0.0));
        assert_eq!(run("clamp(22px, 3vw, 30px)", 16.0), len(30.0, 0.0));
        assert_eq!(run("clamp(22px, 1vw, 30px)", 16.0), len(22.0, 0.0));
        assert_eq!(run("min(1500px, 100vw)", 16.0), len(1280.0, 0.0));
        assert_eq!(run("min(50%, 20%)", 16.0), len(0.0, 20.0));
        assert_eq!(run("min(760px, 100vw - 40px)", 16.0), len(760.0, 0.0));
        // Mixed percentages and lengths cannot be compared before layout.
        assert_eq!(run("min(100%, 600px)", 16.0), None);
    }

    #[test]
    fn invalid() {
        for s in [
            "calc(1px+2px)",
            "calc(1px + 2)",
            "calc(1px * 2px)",
            "calc(1px / 0)",
            "calc(1px / 2px)",
            "calc()",
            "calc(1px 2px)",
            "calc(1deg)",
            "clamp(1px, 2px)",
            "calc(foo)",
            "calc(1px +)",
        ] {
            assert_eq!(run(s, 16.0), None, "{s}");
        }
    }

    #[test]
    fn deep_nesting_is_bounded() {
        let src = format!("{}1px{}", "calc(".repeat(200), ")".repeat(200));
        assert_eq!(run(&src, 16.0), None);
        let ok = format!("{}1px{}", "calc(".repeat(10), ")".repeat(10));
        assert_eq!(run(&ok, 16.0), len(1.0, 0.0));
    }

    #[test]
    fn mixed_comparisons_are_well_typed() {
        let items = syntax::tokenize_items("min(100%, 600px)", 100, 10).0;
        assert!(valid_length(&items, 0, true));
        assert!(!valid_length(&items, 0, false));
    }

    #[test]
    fn validation() {
        let items = syntax::tokenize_items("calc(100% - 1px)", 100, 10).0;
        assert!(valid_length(&items, 0, true));
        assert!(!valid_length(&items, 0, false));
        let items = syntax::tokenize_items("calc(2 * 3)", 100, 10).0;
        assert!(!valid_length(&items, 0, true));
    }
}
