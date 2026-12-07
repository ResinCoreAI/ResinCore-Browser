//! The compiled UA sheet (`cargo xtask gen css-ua`, its own small parser) must describe the
//! same rules as parsing `data/ua.css` with the run-time parser. Test-only.

use std::fmt::Write as _;

use crate::sheet::{Decl, Family, R32, SheetView, Simple, Target, Value};
use crate::{CssLimits, Origin, parse_stylesheet, ua_stylesheet};

fn selector_list(v: &SheetView<'_>, list: R32, out: &mut String) {
    for (k, sel) in v.selectors(list).iter().enumerate() {
        if k > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "[spec {:x}]", sel.specificity);
        for c in v.compounds(sel.compounds) {
            out.push('{');
            for s in v.simples(c.simples) {
                match *s {
                    Simple::Type(r) => {
                        let _ = write!(out, "type {}", v.str(r));
                    }
                    Simple::Id(r) => {
                        let _ = write!(out, "#{}", v.str(r));
                    }
                    Simple::Class(r) => {
                        let _ = write!(out, ".{}", v.str(r));
                    }
                    Simple::Attr {
                        name,
                        op,
                        value,
                        ci,
                    } => {
                        let _ = write!(out, "[{} {op:?} {:?} {ci}]", v.str(name), v.str(value));
                    }
                    Simple::Lang(r) => {
                        let _ = write!(out, ":lang({})", v.str(r));
                    }
                    Simple::Not(l) => {
                        out.push_str(":not(");
                        selector_list(v, l, out);
                        out.push(')');
                    }
                    Simple::Is(l) => {
                        out.push_str(":is(");
                        selector_list(v, l, out);
                        out.push(')');
                    }
                    other => {
                        let _ = write!(out, "{other:?}");
                    }
                }
                out.push(' ');
            }
            let _ = write!(out, "}} {:?} ", c.combinator);
        }
    }
}

fn decl(v: &SheetView<'_>, d: &Decl, out: &mut String) {
    match d.target {
        Target::Prop(p) => {
            let _ = write!(out, "{p:?}");
        }
        Target::Custom(r) => out.push_str(v.str(r)),
    }
    out.push_str(": ");
    match d.value {
        Value::Families(r) => {
            for f in v.families(r) {
                match *f {
                    Family::Generic(k) => {
                        let _ = write!(out, "{k:?} ");
                    }
                    Family::Named(s) => {
                        let _ = write!(out, "{:?} ", v.str(s));
                    }
                }
            }
        }
        other => {
            let _ = write!(out, "{other:?}");
        }
    }
    if d.important {
        out.push_str(" !important");
    }
}

fn dump(v: &SheetView<'_>) -> String {
    let mut out = String::new();
    for r in v.rules {
        selector_list(v, r.selectors, &mut out);
        out.push_str("\n  media ");
        let _ = writeln!(
            out,
            "{:?}",
            v.media_refs.get(r.media.range()).unwrap_or(&[])
        );
        for d in v.decls(r.decls) {
            out.push_str("  ");
            decl(v, d, &mut out);
            out.push('\n');
        }
    }
    out
}

#[test]
fn compiled_ua_sheet_matches_runtime_parse() {
    check(
        "ua.css",
        include_str!("../data/ua.css"),
        &ua_stylesheet().view(),
    );
    assert!(ua_stylesheet().rule_count() > 50);
}

#[test]
fn compiled_controls_sheet_matches_runtime_parse() {
    let sheet = &crate::generated::UA_CONTROLS_SHEET;
    check(
        "ua-controls.css",
        include_str!("../data/ua-controls.css"),
        &sheet.view(),
    );
    assert!(sheet.rule_count() > 5);
}

fn check(name: &str, css: &str, compiled: &SheetView<'_>) {
    let (sheet, errors) = parse_stylesheet(css, Origin::UserAgent, &CssLimits::default());
    assert!(errors.is_empty(), "{name} parse errors: {errors:?}");
    let runtime = dump(&sheet.view());
    let compiled = dump(compiled);
    if runtime != compiled {
        let line = runtime
            .lines()
            .zip(compiled.lines())
            .position(|(a, b)| a != b)
            .unwrap_or(0);
        let show = |s: &str| {
            s.lines()
                .skip(line.saturating_sub(3))
                .take(8)
                .collect::<Vec<_>>()
                .join("\n")
        };
        panic!(
            "compiled sheet differs from data/{name} at dump line {line}\nruntime:\n{}\ncompiled:\n{}",
            show(&runtime),
            show(&compiled)
        );
    }
}
