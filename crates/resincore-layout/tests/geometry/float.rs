//! Floats and clear (CSS 2.1 §9.5, §10.3.5, §10.6.7).
use crate::{Case, case};

pub const CASES: &[Case] = &[
    case!(
        "fl-left",
        800,
        r#"<div id=f style="float:left;width:100px;height:50px"></div>"#,
        ["f = 0 0 100 50"]
    ),
    case!(
        "fl-right",
        800,
        r#"<div id=f style="float:right;width:100px;height:50px"></div>"#,
        ["f = 700 0 100 50"]
    ),
    case!(
        "fl-two-left",
        800,
        r#"<div id=a style="float:left;width:100px;height:50px"></div><div id=b style="float:left;width:100px;height:50px"></div>"#,
        ["a = 0 0 100 50", "b = 100 0 100 50"]
    ),
    case!(
        "fl-left-right",
        800,
        r#"<div id=a style="float:left;width:100px;height:50px"></div><div id=b style="float:right;width:100px;height:50px"></div>"#,
        ["a = 0 0 100 50", "b = 700 0 100 50"]
    ),
    case!(
        "fl-two-right",
        800,
        r#"<div id=a style="float:right;width:100px;height:50px"></div><div id=b style="float:right;width:100px;height:50px"></div>"#,
        ["a = 700 0 100 50", "b = 600 0 100 50"]
    ),
    case!(
        "fl-wrap-down",
        250,
        r#"<div id=a style="float:left;width:100px;height:50px"></div><div id=b style="float:left;width:100px;height:50px"></div><div id=c style="float:left;width:100px;height:50px"></div>"#,
        ["c = 0 50 100 50"]
    ),
    case!(
        "fl-wrap-down-shorter",
        250,
        r#"<div style="float:left;width:100px;height:50px"></div><div style="float:left;width:100px;height:30px"></div><div id=c style="float:left;width:100px;height:10px"></div>"#,
        ["c = 100 30 100 10"]
    ),
    case!(
        "fl-top-not-above-earlier",
        250,
        r#"<div style="float:left;width:200px;height:10px"></div><div id=b style="float:left;width:100px;height:10px"></div><div id=c style="float:right;width:40px;height:10px"></div>"#,
        ["b = 0 10 100 10", "c = 210 10 40 10"]
    ),
    case!(
        "fl-text-beside",
        800,
        r#"<div style="float:left;width:100px;height:50px"></div><div id=p>text</div>"#,
        ["p = 0 0 800 16", "p.line1 = 100 12 32"]
    ),
    case!(
        "fl-text-beside-right",
        800,
        r#"<div style="float:right;width:100px;height:50px"></div><div id=p style="text-align:right">text</div>"#,
        ["p.line1 = 668 12 32"]
    ),
    case!(
        "fl-text-wraps-below",
        200,
        r#"<div style="float:left;width:150px;height:20px"></div><p id=p>aaa bbb ccc</p>"#,
        [
            "p.lines = 3",
            "p.line1 = 150 12 24",
            "p.line2 = 150 28 24",
            "p.line3 = 0 44 24"
        ]
    ),
    case!(
        "fl-many-lines-around",
        200,
        r#"<div style="float:left;width:100px;height:40px"></div><p id=p>aa aa aa aa aa aa aa aa aa aa</p>"#,
        ["p.lines = 3", "p.line1 = 100 12 88", "p.line3 = 100 44 40"]
    ),
    case!(
        "fl-line-moves-below",
        200,
        r#"<div style="float:left;width:150px;height:20px"></div><p id=p>abcdefgh</p>"#,
        ["p.line1 = 0 32 64", "p = 0 0 200 36"]
    ),
    case!(
        "fl-two-sides-text",
        300,
        r#"<div style="float:left;width:100px;height:20px"></div><div style="float:right;width:100px;height:20px"></div><p id=p>abc</p>"#,
        ["p.line1 = 100 12 24"]
    ),
    case!(
        "fl-center-beside",
        800,
        r#"<div style="float:left;width:100px;height:20px"></div><p id=p style="text-align:center">abcd</p>"#,
        ["p.line1 = 434 12 32"]
    ),
    case!(
        "fl-clear-left",
        800,
        r#"<div style="float:left;width:10px;height:50px"></div><div id=d style="clear:left;height:10px"></div>"#,
        ["d = 0 50 800 10"]
    ),
    case!(
        "fl-clear-right-ignores-left",
        800,
        r#"<div style="float:left;width:10px;height:50px"></div><div id=d style="clear:right;height:10px"></div>"#,
        ["d = 0 0 800 10"]
    ),
    case!(
        "fl-clear-right",
        800,
        r#"<div style="float:right;width:10px;height:50px"></div><div id=d style="clear:right;height:10px"></div>"#,
        ["d = 0 50 800 10"]
    ),
    case!(
        "fl-clear-both",
        800,
        r#"<div style="float:left;width:10px;height:50px"></div><div style="float:right;width:10px;height:70px"></div><div id=d style="clear:both;height:10px"></div>"#,
        ["d = 0 70 800 10"]
    ),
    case!(
        "fl-clear-left-of-two",
        800,
        r#"<div style="float:left;width:10px;height:30px"></div><div style="float:right;width:10px;height:60px"></div><div id=d style="clear:left;height:10px"></div>"#,
        ["d = 0 30 800 10"]
    ),
    case!(
        "fl-clear-with-small-margin",
        800,
        r#"<div style="overflow:hidden"><div style="float:left;width:10px;height:50px"></div><div id=d style="clear:left;margin-top:20px;height:10px"></div></div>"#,
        ["d = 0 50 800 10"]
    ),
    case!(
        "fl-clear-with-large-margin",
        800,
        r#"<div style="overflow:hidden"><div style="float:left;width:10px;height:50px"></div><div id=d style="clear:left;margin-top:80px;height:10px"></div></div>"#,
        ["d = 0 80 800 10"]
    ),
    case!(
        "fl-clear-no-floats-collapses",
        800,
        r#"<div id=p style="margin-top:5px"><div id=d style="clear:both;margin-top:20px;height:10px"></div></div>"#,
        ["p = 0 20 800 10", "d = 0 20 800 10"]
    ),
    case!(
        "fl-clear-after-text",
        800,
        r#"<div style="float:left;width:50px;height:50px"></div>text<div id=d style="clear:both;height:5px"></div>"#,
        ["d = 0 50 800 5"]
    ),
    case!(
        "fl-clear-float-itself",
        800,
        r#"<div style="float:left;width:100px;height:50px"></div><div id=f style="float:left;clear:left;width:100px;height:10px"></div>"#,
        ["f = 0 50 100 10"]
    ),
    case!(
        "fl-clear-sibling-margins-dropped",
        800,
        r#"<div style="overflow:hidden"><div style="float:left;width:10px;height:50px"></div><div id=d style="clear:left;height:10px;margin-bottom:10px"></div><div id=e style="height:5px;margin-top:4px"></div></div>"#,
        ["d = 0 50 800 10", "e = 0 70 800 5"]
    ),
    case!(
        "fl-float-in-text",
        800,
        r#"<p id=p>aaa <span id=f style="float:right;width:50px;height:10px"></span>bbb</p>"#,
        ["f = 750 0 50 10", "p.line1 = 0 12 56"]
    ),
    case!(
        "fl-float-in-text-left",
        800,
        r#"<p id=p>aaa <span id=f style="float:left;width:50px;height:10px"></span>bbb</p>"#,
        ["f = 0 0 50 10", "p.line1 = 50 12 56"]
    ),
    case!(
        "fl-float-after-text-no-room",
        100,
        r#"<p id=p>aaaaaaaaaa<span id=f style="float:left;width:50px;height:10px"></span></p><div id=n style="height:1px"></div>"#,
        ["f = 0 16 50 10", "p = 0 0 100 16", "n = 0 16 100 1"]
    ),
    case!(
        "fl-shrink-to-fit",
        800,
        r#"<div id=f style="float:left">hello world</div>"#,
        ["f = 0 0 88 16"]
    ),
    case!(
        "fl-shrink-to-fit-narrow",
        50,
        r#"<div id=f style="float:left">hello world</div>"#,
        ["f = 0 0 50 32"]
    ),
    case!(
        "fl-shrink-to-fit-min",
        30,
        r#"<div id=f style="float:left">hello world</div>"#,
        ["f = 0 0 40 32"]
    ),
    case!(
        "fl-shrink-block-child",
        800,
        r#"<div id=f style="float:left"><div style="width:120px;height:5px"></div></div>"#,
        ["f = 0 0 120 5"]
    ),
    case!(
        "fl-shrink-padding",
        800,
        r#"<div id=f style="float:left;padding:4px">ab</div>"#,
        ["f = 0 0 24 24"]
    ),
    case!(
        "fl-percent-width",
        800,
        r#"<div id=f style="float:left;width:25%;height:1px"></div>"#,
        ["f = 0 0 200 1"]
    ),
    case!(
        "fl-margins",
        800,
        r#"<div id=f style="float:left;margin:10px;width:100px;height:50px"></div>"#,
        ["f = 10 10 100 50"]
    ),
    case!(
        "fl-margins-stack",
        800,
        r#"<div style="float:left;margin-right:10px;width:100px;height:50px"></div><div id=f style="float:left;margin-left:5px;width:10px;height:10px"></div>"#,
        ["f = 115 0 10 10"]
    ),
    case!(
        "fl-border-padding",
        800,
        r#"<div id=f style="float:left;width:100px;height:50px;padding:5px;border:1px solid"></div>"#,
        ["f = 0 0 112 62"]
    ),
    case!(
        "fl-bfc-height-includes",
        800,
        r#"<div id=p style="overflow:hidden"><div style="float:left;width:10px;height:50px"></div></div>"#,
        ["p = 0 0 800 50"]
    ),
    case!(
        "fl-bfc-height-includes-nested",
        800,
        r#"<div id=p style="overflow:hidden"><div><div style="float:left;width:10px;height:70px"></div></div></div>"#,
        ["p = 0 0 800 70"]
    ),
    case!(
        "fl-non-bfc-height-excludes",
        800,
        r#"<div id=p><div style="float:left;width:10px;height:50px"></div></div>"#,
        ["p = 0 0 800 0"]
    ),
    case!(
        "fl-float-height-includes-own-floats",
        800,
        r#"<div id=f style="float:left;width:50px"><div style="float:left;width:10px;height:30px"></div></div>"#,
        ["f = 0 0 50 30"]
    ),
    case!(
        "fl-bfc-beside-float",
        800,
        r#"<div style="float:left;width:100px;height:50px"></div><div id=b style="overflow:hidden;height:20px"></div>"#,
        ["b = 100 0 700 20"]
    ),
    case!(
        "fl-bfc-beside-right-float",
        800,
        r#"<div style="float:right;width:100px;height:50px"></div><div id=b style="overflow:hidden;height:20px"></div>"#,
        ["b = 0 0 700 20"]
    ),
    case!(
        "fl-bfc-too-wide-moves-down",
        800,
        r#"<div style="float:left;width:100px;height:50px"></div><div id=b style="overflow:hidden;width:750px;height:20px"></div>"#,
        ["b = 0 50 750 20"]
    ),
    case!(
        "fl-bfc-fits-fixed-width",
        800,
        r#"<div style="float:left;width:100px;height:50px"></div><div id=b style="overflow:hidden;width:300px;height:20px"></div>"#,
        ["b = 100 0 300 20"]
    ),
    case!(
        "fl-block-overlaps-float",
        800,
        r#"<div style="float:left;width:100px;height:50px"></div><div id=d style="height:20px"></div>"#,
        ["d = 0 0 800 20"]
    ),
    case!(
        "fl-nested-text-avoids",
        800,
        r#"<div style="float:left;width:100px;height:50px"></div><div><p id=p>text</p></div>"#,
        ["p.line1 = 100 12 32"]
    ),
    case!(
        "fl-nested-padding-text",
        800,
        r#"<div style="float:left;width:100px;height:50px"></div><div style="padding-left:30px"><p id=p>ab</p></div>"#,
        ["p.line1 = 100 12 16"]
    ),
    case!(
        "fl-nested-padding-wider",
        800,
        r#"<div style="float:left;width:10px;height:50px"></div><div style="padding-left:30px"><p id=p>ab</p></div>"#,
        ["p.line1 = 30 12 16"]
    ),
    case!(
        "fl-in-padded-container",
        800,
        r#"<div style="padding-left:30px"><div id=f style="float:left;width:10px;height:10px"></div></div>"#,
        ["f = 30 0 10 10"]
    ),
    case!(
        "fl-right-in-padded",
        800,
        r#"<div style="padding-right:30px"><div id=f style="float:right;width:10px;height:10px"></div></div>"#,
        ["f = 760 0 10 10"]
    ),
    case!(
        "fl-after-block",
        800,
        r#"<div style="height:30px"></div><div id=f style="float:left;width:10px;height:10px"></div>"#,
        ["f = 0 30 10 10"]
    ),
    case!(
        "fl-after-block-margin",
        800,
        r#"<div style="height:30px;margin-bottom:20px"></div><div id=f style="float:left;width:10px;height:10px"></div><div id=b style="height:5px"></div>"#,
        ["f = 0 50 10 10", "b = 0 50 800 5"]
    ),
    case!(
        "fl-empty-line-float-only",
        800,
        r#"<p id=p><span id=f style="float:left;width:20px;height:20px"></span></p><div id=n style="height:5px"></div>"#,
        ["p = 0 0 800 0", "f = 0 0 20 20", "n = 0 0 800 5"]
    ),
    case!(
        "fl-float-inline-start-of-line",
        100,
        r#"<p id=p>aaaa bbbb <span id=f style="float:left;width:30px;height:40px"></span>cccc</p>"#,
        ["f = 0 16 30 40", "p.line1 = 0 12 72", "p.line2 = 30 28 32"]
    ),
    case!(
        "fl-right-float-text-wrap",
        100,
        r#"<div style="float:right;width:60px;height:20px"></div><p id=p>ab cd</p>"#,
        ["p.line1 = 0 12 40"]
    ),
    case!(
        "fl-clear-inside-bfc-only",
        800,
        r#"<div style="float:left;width:10px;height:50px"></div><div id=b style="overflow:hidden"><div id=d style="clear:left;height:5px"></div></div>"#,
        ["d = 10 0 790 5"]
    ),
    case!(
        "fl-float-percent-height-indefinite",
        800,
        r#"<div id=f style="float:left;width:10px;height:50%"></div>"#,
        ["f = 0 0 10 0"]
    ),
    case!(
        "fl-inline-block-beside",
        800,
        r#"<div style="float:left;width:100px;height:30px"></div><p id=p><span id=ib style="display:inline-block;width:20px;height:10px"></span></p>"#,
        ["ib = 100 2 20 10"]
    ),
    case!(
        "fl-left-then-right-narrow",
        150,
        r#"<div id=a style="float:left;width:100px;height:20px"></div><div id=b style="float:right;width:100px;height:20px"></div>"#,
        ["b = 50 20 100 20"]
    ),
    case!(
        "fl-float-min-width",
        800,
        r#"<div id=f style="float:left;min-width:50px">a</div>"#,
        ["f = 0 0 50 16"]
    ),
    case!(
        "fl-float-max-width",
        800,
        r#"<div id=f style="float:left;max-width:30px">aaaaa bb</div>"#,
        ["f = 0 0 30 32"]
    ),
];
