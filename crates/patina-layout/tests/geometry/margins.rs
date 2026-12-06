//! Margin collapsing (CSS 2.1 §8.3.1): siblings, parent/child, empty boxes, BFC roots.
use crate::{Case, case};

const H10: &str = "height:10px";
const _: &str = H10;

pub const CASES: &[Case] = &[
    case!(
        "mc-siblings",
        800,
        r#"<div id=a style="height:10px;margin-bottom:20px"></div><div id=b style="height:10px;margin-top:30px"></div>"#,
        ["a = 0 0 800 10", "b = 0 40 800 10"]
    ),
    case!(
        "mc-siblings-equal",
        800,
        r#"<div style="height:10px;margin-bottom:20px"></div><div id=b style="height:10px;margin-top:20px"></div>"#,
        ["b = 0 30 800 10"]
    ),
    case!(
        "mc-siblings-negative",
        800,
        r#"<div style="height:10px;margin-bottom:20px"></div><div id=b style="height:10px;margin-top:-10px"></div>"#,
        ["b = 0 20 800 10"]
    ),
    case!(
        "mc-siblings-both-negative",
        800,
        r#"<div style="height:10px;margin-bottom:-10px"></div><div id=b style="height:10px;margin-top:-20px"></div>"#,
        ["b = 0 -10 800 10"]
    ),
    case!(
        "mc-siblings-negative-larger",
        800,
        r#"<div style="height:10px;margin-bottom:5px"></div><div id=b style="height:10px;margin-top:-30px"></div>"#,
        ["b = 0 -15 800 10"]
    ),
    case!(
        "mc-siblings-percent",
        800,
        r#"<div style="height:10px;margin-bottom:5%"></div><div id=b style="height:10px;margin-top:30px"></div>"#,
        ["b = 0 50 800 10"]
    ),
    case!(
        "mc-first-child-top",
        800,
        r#"<div id=p style="margin-top:10px"><div id=c style="margin-top:20px;height:10px"></div></div>"#,
        ["p = 0 20 800 10", "c = 0 20 800 10"]
    ),
    case!(
        "mc-first-child-top-larger-parent",
        800,
        r#"<div id=p style="margin-top:30px"><div id=c style="margin-top:20px;height:10px"></div></div>"#,
        ["p = 0 30 800 10", "c = 0 30 800 10"]
    ),
    case!(
        "mc-first-child-negative",
        800,
        r#"<div style="height:10px"></div><div id=p style="margin-top:20px"><div id=c style="margin-top:-5px;height:10px"></div></div>"#,
        ["p = 0 25 800 10", "c = 0 25 800 10"]
    ),
    case!(
        "mc-three-levels",
        800,
        r#"<div id=a style="margin-top:10px"><div id=b style="margin-top:20px"><div id=c style="margin-top:30px;height:5px"></div></div></div>"#,
        ["a = 0 30 800 5", "b = 0 30 800 5", "c = 0 30 800 5"]
    ),
    case!(
        "mc-body-collapses",
        800,
        r#"<div id=c style="margin-top:20px;height:10px"></div>"#,
        ["c = 0 20 800 10", "height = 600"]
    ),
    case!(
        "mc-parent-border-top",
        800,
        r#"<div id=p style="border-top:1px solid;margin-top:10px"><div id=c style="margin-top:20px;height:10px"></div></div>"#,
        ["p = 0 10 800 31", "c = 0 31 800 10"]
    ),
    case!(
        "mc-parent-padding-top",
        800,
        r#"<div id=p style="padding-top:2px;margin-top:10px"><div id=c style="margin-top:20px;height:10px"></div></div>"#,
        ["p = 0 10 800 32", "c = 0 32 800 10"]
    ),
    case!(
        "mc-last-child-bottom",
        800,
        r#"<div id=p><div style="height:10px;margin-bottom:20px"></div></div><div id=n style="height:10px"></div>"#,
        ["p = 0 0 800 10", "n = 0 30 800 10"]
    ),
    case!(
        "mc-last-child-bottom-with-parent-margin",
        800,
        r#"<div id=p style="margin-bottom:10px"><div style="height:10px;margin-bottom:30px"></div></div><div id=n style="margin-top:20px;height:5px"></div>"#,
        ["p = 0 0 800 10", "n = 0 40 800 5"]
    ),
    case!(
        "mc-parent-border-bottom",
        800,
        r#"<div id=p style="border-bottom:1px solid"><div style="height:10px;margin-bottom:20px"></div></div><div id=n style="height:10px"></div>"#,
        ["p = 0 0 800 31", "n = 0 31 800 10"]
    ),
    case!(
        "mc-parent-padding-bottom",
        800,
        r#"<div id=p style="padding-bottom:5px"><div style="height:10px;margin-bottom:20px"></div></div><div id=n></div>"#,
        ["p = 0 0 800 35", "n = 0 35 800 0"]
    ),
    case!(
        "mc-parent-height-blocks-bottom",
        800,
        r#"<div id=p style="height:50px"><div style="height:10px;margin-bottom:20px"></div></div><div id=n style="height:10px"></div>"#,
        ["p = 0 0 800 50", "n = 0 50 800 10"]
    ),
    case!(
        "mc-empty-collapse-through",
        800,
        r#"<div style="height:10px;margin-bottom:10px"></div><div id=e style="margin-top:20px;margin-bottom:30px"></div><div id=b style="margin-top:5px;height:10px"></div>"#,
        ["b = 0 40 800 10"]
    ),
    case!(
        "mc-empty-negative",
        800,
        r#"<div style="height:10px"></div><div style="margin-top:10px;margin-bottom:-5px"></div><div id=b style="height:10px"></div>"#,
        ["b = 0 15 800 10"]
    ),
    case!(
        "mc-empty-with-border",
        800,
        r#"<div style="height:10px;margin-bottom:10px"></div><div id=e style="border-top:1px solid;margin-top:20px;margin-bottom:30px"></div><div id=b style="margin-top:5px;height:10px"></div>"#,
        ["e = 0 30 800 1", "b = 0 61 800 10"]
    ),
    case!(
        "mc-empty-with-height-zero",
        800,
        r#"<div style="height:10px;margin-bottom:10px"></div><div style="height:0;margin-top:25px"></div><div id=b style="height:10px"></div>"#,
        ["b = 0 35 800 10"]
    ),
    case!(
        "mc-empty-min-height-blocks",
        800,
        r#"<div style="height:10px;margin-bottom:10px"></div><div id=e style="min-height:1px;margin-top:25px;margin-bottom:5px"></div><div id=b style="height:10px"></div>"#,
        ["e = 0 35 800 1", "b = 0 41 800 10"]
    ),
    case!(
        "mc-empty-nested",
        800,
        r#"<div id=a style="height:10px"></div><div><div style="margin-top:50px"></div></div><div id=b style="height:10px"></div>"#,
        ["b = 0 60 800 10"]
    ),
    case!(
        "mc-empty-first-child",
        800,
        r#"<div id=p style="margin-top:5px"><div style="margin-bottom:15px"></div><div id=c style="height:10px"></div></div>"#,
        ["p = 0 15 800 10", "c = 0 15 800 10"]
    ),
    case!(
        "mc-empty-whitespace-only",
        800,
        "<div style=\"height:10px;margin-bottom:20px\"></div>\n  <div id=b style=\"height:10px;margin-top:10px\"></div>",
        ["b = 0 30 800 10"]
    ),
    case!(
        "mc-bfc-root-own-margin",
        800,
        r#"<div style="height:10px;margin-bottom:20px"></div><div id=b style="overflow:hidden;margin-top:30px;height:10px"></div>"#,
        ["b = 0 40 800 10"]
    ),
    case!(
        "mc-bfc-root-children",
        800,
        r#"<div id=p style="overflow:hidden;margin-top:10px"><div id=c style="margin-top:20px;height:10px"></div></div>"#,
        ["p = 0 10 800 30", "c = 0 30 800 10"]
    ),
    case!(
        "mc-bfc-root-bottom",
        800,
        r#"<div id=p style="overflow:hidden"><div style="height:10px;margin-bottom:20px"></div></div><div id=n style="height:1px"></div>"#,
        ["p = 0 0 800 30", "n = 0 30 800 1"]
    ),
    case!(
        "mc-text-before-child",
        800,
        r#"<div id=p style="margin-top:10px">x<div id=c style="margin-top:20px;height:10px"></div></div>"#,
        ["p = 0 10 800 46", "c = 0 46 800 10"]
    ),
    case!(
        "mc-child-then-text",
        800,
        r#"<div id=p style="margin-top:5px"><div id=c style="margin-top:15px;height:10px"></div>text</div>"#,
        ["p = 0 15 800 26", "c = 0 15 800 10", "p.line1 = 0 37 32"]
    ),
    case!(
        "mc-inline-block-no-collapse",
        800,
        r#"<div style="height:10px;margin-bottom:20px"></div><div id=w><span id=ib style="display:inline-block;margin-top:30px;width:10px;height:10px"></span></div>"#,
        ["w = 0 30 800 44", "ib = 0 60 10 10"]
    ),
    case!(
        "mc-float-no-collapse",
        800,
        r#"<div id=p style="margin-top:10px"><div id=f style="float:left;margin-top:20px;width:10px;height:10px"></div></div>"#,
        ["p = 0 10 800 0", "f = 0 30 10 10"]
    ),
    case!(
        "mc-negative-first-child-escapes",
        800,
        r#"<div id=p style="margin-top:0"><div id=c style="margin-top:-10px;height:10px"></div></div>"#,
        ["p = 0 -10 800 10", "c = 0 -10 800 10"]
    ),
    case!(
        "mc-mixed-chain",
        800,
        r#"<div style="height:10px;margin-bottom:10px"></div><div id=p style="margin-top:-5px"><div id=c style="margin-top:30px;height:10px"></div></div>"#,
        ["p = 0 35 800 10", "c = 0 35 800 10"]
    ),
    case!(
        "mc-bottom-chain-into-sibling",
        800,
        r#"<div id=p><div><div style="height:10px;margin-bottom:40px"></div></div></div><div id=n style="margin-top:10px;height:10px"></div>"#,
        ["p = 0 0 800 10", "n = 0 50 800 10"]
    ),
    case!(
        "mc-root-no-collapse",
        800,
        r#"<div id=a style="height:10px"></div>"#,
        ["a = 0 0 800 10"]
    ),
    case!(
        "mc-sibling-positive-negative-many",
        800,
        r#"<div style="height:10px;margin-bottom:30px"></div><div style="margin-top:-10px;margin-bottom:5px"></div><div id=b style="margin-top:-2px;height:10px"></div>"#,
        ["b = 0 30 800 10"]
    ),
    case!(
        "mc-padding-percent-prevents",
        800,
        r#"<div id=p style="padding-top:1%"><div id=c style="margin-top:20px;height:10px"></div></div>"#,
        ["p = 0 0 800 38", "c = 0 28 800 10"]
    ),
    case!(
        "mc-anon-block-between",
        800,
        r#"<div id=p><div id=a style="height:10px;margin-bottom:20px"></div>text<div id=b style="margin-top:20px;height:10px"></div></div>"#,
        ["b = 0 66 800 10"]
    ),
];
