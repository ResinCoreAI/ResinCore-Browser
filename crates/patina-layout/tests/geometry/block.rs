//! Box model and block layout (CSS 2.1 §8, §10.3.3, §10.6.3, §10.7, §10.4).
use crate::{Case, case};

pub const CASES: &[Case] = &[
    case!(
        "box-auto-width",
        800,
        r#"<div id=a style="height:50px"></div>"#,
        ["a = 0 0 800 50"]
    ),
    case!(
        "box-fixed-width",
        800,
        r#"<div id=a style="width:200px;height:50px"></div>"#,
        ["a = 0 0 200 50"]
    ),
    case!(
        "box-padding",
        800,
        r#"<div id=a style="width:200px;height:50px;padding:10px"></div>"#,
        ["a = 0 0 220 70"]
    ),
    case!(
        "box-border",
        800,
        r#"<div id=a style="width:200px;height:50px;border:5px solid"></div>"#,
        ["a = 0 0 210 60"]
    ),
    case!(
        "box-border-box",
        800,
        r#"<div id=a style="box-sizing:border-box;width:200px;height:50px;padding:10px;border:5px solid"></div>"#,
        ["a = 0 0 200 50"]
    ),
    case!(
        "box-border-box-too-small",
        800,
        r#"<div id=a style="box-sizing:border-box;width:10px;height:10px;padding:20px"></div>"#,
        ["a = 0 0 40 40"]
    ),
    case!(
        "box-margin",
        800,
        r#"<div id=a style="margin:10px;height:20px"></div>"#,
        ["a = 10 10 780 20"]
    ),
    case!(
        "box-margin-auto-center",
        800,
        r#"<div id=a style="margin:0 auto;width:200px"></div>"#,
        ["a = 300 0 200 0"]
    ),
    case!(
        "box-margin-left-auto",
        800,
        r#"<div id=a style="margin-left:auto;width:200px"></div>"#,
        ["a = 600 0 200 0"]
    ),
    case!(
        "box-margin-right-auto",
        800,
        r#"<div id=a style="margin-right:auto;margin-left:30px;width:200px"></div>"#,
        ["a = 30 0 200 0"]
    ),
    case!(
        "box-overconstrained",
        800,
        r#"<div id=a style="width:200px;margin-left:50px;margin-right:50px"></div>"#,
        ["a = 50 0 200 0"]
    ),
    case!(
        "box-negative-margin",
        800,
        r#"<div id=a style="margin-left:-20px;height:5px"></div>"#,
        ["a = -20 0 820 5"]
    ),
    case!(
        "box-negative-margin-right",
        800,
        r#"<div id=a style="margin-right:-20px;height:5px"></div>"#,
        ["a = 0 0 820 5"]
    ),
    case!(
        "box-percent-width",
        800,
        r#"<div id=a style="width:50%;height:10px"></div>"#,
        ["a = 0 0 400 10"]
    ),
    case!(
        "box-percent-padding",
        800,
        r#"<div id=a style="width:100px;padding:5%"></div>"#,
        ["a = 0 0 180 80"]
    ),
    case!(
        "box-percent-padding-top-uses-width",
        400,
        r#"<div id=a style="padding-top:10%"></div>"#,
        ["a = 0 0 400 40"]
    ),
    case!(
        "box-percent-margin",
        800,
        r#"<div id=a style="margin-left:10%;height:1px"></div>"#,
        ["a = 80 0 720 1"]
    ),
    case!(
        "box-min-width",
        800,
        r#"<div id=a style="width:100px;min-width:300px"></div>"#,
        ["a = 0 0 300 0"]
    ),
    case!(
        "box-max-width",
        800,
        r#"<div id=a style="max-width:100px"></div>"#,
        ["a = 0 0 100 0"]
    ),
    case!(
        "box-max-width-centered",
        800,
        r#"<div id=a style="max-width:100px;margin:0 auto"></div>"#,
        ["a = 350 0 100 0"]
    ),
    case!(
        "box-min-over-max-width",
        800,
        r#"<div id=a style="min-width:300px;max-width:100px"></div>"#,
        ["a = 0 0 300 0"]
    ),
    case!(
        "box-max-width-percent",
        800,
        r#"<div id=a style="max-width:25%"></div>"#,
        ["a = 0 0 200 0"]
    ),
    case!(
        "box-min-height",
        800,
        r#"<div id=a style="min-height:40px"></div>"#,
        ["a = 0 0 800 40"]
    ),
    case!(
        "box-max-height",
        800,
        r#"<div id=a style="height:100px;max-height:30px"></div>"#,
        ["a = 0 0 800 30"]
    ),
    case!(
        "box-min-height-with-content",
        800,
        r#"<div id=a style="min-height:10px"><div style="height:30px"></div></div>"#,
        ["a = 0 0 800 30"]
    ),
    case!(
        "box-max-height-overflowing-content",
        800,
        r#"<div id=a style="max-height:10px"><div style="height:30px"></div></div><div id=b></div>"#,
        ["a = 0 0 800 10", "b = 0 10 800 0"]
    ),
    case!(
        "box-border-box-min-height",
        800,
        r#"<div id=a style="box-sizing:border-box;min-height:50px;padding:10px"></div>"#,
        ["a = 0 0 800 50"]
    ),
    case!(
        "box-nested-padding",
        800,
        r#"<div style="width:400px;padding:10px"><div id=b style="height:10px"></div></div>"#,
        ["b = 10 10 400 10"]
    ),
    case!(
        "box-nested-percent",
        800,
        r#"<div style="width:400px"><div id=b style="width:50%"></div></div>"#,
        ["b = 0 0 200 0"]
    ),
    case!(
        "box-nested-border-padding",
        800,
        r#"<div style="border:2px solid;padding:3px"><div id=b style="height:4px"></div></div>"#,
        ["b = 5 5 790 4"]
    ),
    case!(
        "box-height-percent-auto-parent",
        800,
        r#"<div><div id=a style="height:50%"></div></div>"#,
        ["a = 0 0 800 0"]
    ),
    case!(
        "box-height-percent-definite-parent",
        800,
        r#"<div style="height:200px"><div id=a style="height:50%"></div></div>"#,
        ["a = 0 0 800 100"]
    ),
    case!(
        "box-height-percent-chain",
        800,
        r#"<div style="height:200px"><div style="height:50%"><div id=a style="height:50%"></div></div></div>"#,
        ["a = 0 0 800 50"]
    ),
    case!(
        "box-siblings",
        800,
        r#"<div id=a style="height:10px"></div><div id=b style="height:20px"></div><div id=c style="height:5px"></div>"#,
        ["a = 0 0 800 10", "b = 0 10 800 20", "c = 0 30 800 5"]
    ),
    case!(
        "box-display-none",
        800,
        r#"<div id=a style="height:10px"></div><div style="display:none;height:50px"></div><div id=b style="height:10px"></div>"#,
        ["b = 0 10 800 10"]
    ),
    case!(
        "box-display-none-subtree",
        800,
        r#"<div style="display:none"><div id=x style="height:50px"></div></div><div id=b style="height:10px"></div>"#,
        ["x.count = 0", "b = 0 0 800 10"]
    ),
    case!(
        "box-border-one-side",
        800,
        r#"<div id=a style="border-top:3px solid;height:10px"></div>"#,
        ["a = 0 0 800 13"]
    ),
    case!(
        "box-border-no-style",
        800,
        r#"<div id=a style="border-width:5px;height:10px"></div>"#,
        ["a = 0 0 800 10"]
    ),
    case!(
        "box-border-style-none",
        800,
        r#"<div id=a style="border:5px none;height:10px"></div>"#,
        ["a = 0 0 800 10"]
    ),
    case!(
        "box-border-dashed-keeps-width",
        800,
        r#"<div id=a style="border:5px dashed;height:10px"></div>"#,
        ["a = 0 0 800 20"]
    ),
    case!(
        "box-auto-height-sum",
        800,
        r#"<div id=a><div style="height:10px"></div><div style="height:15px"></div></div>"#,
        ["a = 0 0 800 25"]
    ),
    case!(
        "box-auto-height-padding",
        800,
        r#"<div id=a style="padding:5px 0"><div style="height:10px"></div></div>"#,
        ["a = 0 0 800 20"]
    ),
    case!(
        "box-width-larger-than-cb",
        300,
        r#"<div id=a style="width:500px;height:1px"></div>"#,
        ["a = 0 0 500 1"]
    ),
    case!(
        "box-auto-margins-too-wide",
        300,
        r#"<div id=a style="width:500px;margin:0 auto;height:1px"></div>"#,
        ["a = 0 0 500 1"]
    ),
    case!(
        "box-body-margin",
        800,
        r#"<div id=a style="height:10px"></div>"#,
        ["a = 0 0 800 10", "height = 600"]
    ),
    case!(
        "box-document-height",
        800,
        r#"<div style="height:1000px"></div>"#,
        ["height = 1000"]
    ),
    case!(
        "box-padding-auto-width",
        800,
        r#"<div id=a style="padding:0 50px"><div id=b style="height:1px"></div></div>"#,
        ["a = 0 0 800 1", "b = 50 0 700 1"]
    ),
    case!(
        "box-table-as-block",
        800,
        r#"<table id=t><tr id=r><td id=c1 style="height:10px">x</td><td id=c2 style="height:10px">y</td></tr></table>"#,
        ["t = 0 0 800 20", "c1 = 0 0 800 10", "c2 = 0 10 800 10"]
    ),
    case!(
        "box-deep-nesting-width",
        800,
        r#"<div style="padding-left:10px"><div style="padding-left:10px"><div style="padding-left:10px"><div id=a style="height:1px"></div></div></div></div>"#,
        ["a = 30 0 770 1"]
    ),
    case!(
        "box-zero-width",
        800,
        r#"<div id=a style="width:0;height:10px;padding:2px"></div>"#,
        ["a = 0 0 4 14"]
    ),
    case!(
        "box-em-units",
        800,
        r#"<div id=a style="font-size:20px;width:10em;height:2em"></div>"#,
        ["a = 0 0 200 40"]
    ),
    case!(
        "box-fractional",
        800,
        r#"<div id=a style="width:100.5px;height:10.25px"></div>"#,
        ["a = 0 0 100.5 10.25"]
    ),
    case!(
        "box-percent-of-padding-box-parent",
        800,
        r#"<div style="width:200px;padding:0 100px"><div id=a style="width:50%"></div></div>"#,
        ["a = 100 0 100 0"]
    ),
    case!(
        "box-min-width-percent",
        800,
        r#"<div style="width:200px"><div id=a style="width:10px;min-width:50%"></div></div>"#,
        ["a = 0 0 100 0"]
    ),
    case!(
        "box-max-height-percent-indefinite",
        800,
        r#"<div><div id=a style="height:100px;max-height:50%"></div></div>"#,
        ["a = 0 0 800 100"]
    ),
    case!(
        "box-border-box-max-width",
        800,
        r#"<div id=a style="box-sizing:border-box;max-width:100px;padding:0 10px"></div>"#,
        ["a = 0 0 100 0"]
    ),
];
