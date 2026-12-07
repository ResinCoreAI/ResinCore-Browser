//! Relative and absolute positioning (CSS 2.1 §9.3, §9.4.3, §10.1, §10.3.7, §10.6.4).
use crate::{Case, case};

pub const CASES: &[Case] = &[
    case!(
        "pos-relative",
        800,
        r#"<div id=a style="position:relative;left:10px;top:5px;height:20px"></div><div id=b style="height:10px"></div>"#,
        ["a = 10 5 800 20", "b = 0 20 800 10"]
    ),
    case!(
        "pos-relative-right-bottom",
        800,
        r#"<div id=a style="position:relative;right:10px;bottom:5px;height:20px"></div>"#,
        ["a = -10 -5 800 20"]
    ),
    case!(
        "pos-relative-left-wins",
        800,
        r#"<div id=a style="position:relative;left:10px;right:20px;height:1px"></div>"#,
        ["a = 10 0 800 1"]
    ),
    case!(
        "pos-relative-top-wins",
        800,
        r#"<div id=a style="position:relative;top:5px;bottom:7px;height:1px"></div>"#,
        ["a = 0 5 800 1"]
    ),
    case!(
        "pos-relative-percent",
        800,
        r#"<div id=a style="position:relative;left:10%;height:1px"></div>"#,
        ["a = 80 0 800 1"]
    ),
    case!(
        "pos-relative-percent-top-indefinite",
        800,
        r#"<div id=a style="position:relative;top:50%;height:1px"></div>"#,
        ["a = 0 0 800 1"]
    ),
    case!(
        "pos-relative-percent-top-definite",
        800,
        r#"<div style="height:200px"><div id=a style="position:relative;top:10%;height:10px"></div></div>"#,
        ["a = 0 20 800 10"]
    ),
    case!(
        "pos-relative-children-move",
        800,
        r#"<div style="position:relative;top:10px;left:3px"><div id=c style="height:5px"></div></div>"#,
        ["c = 3 10 800 5"]
    ),
    case!(
        "pos-relative-text-moves",
        800,
        r#"<p id=p style="position:relative;left:7px">ab</p>"#,
        ["p.line1 = 7 12 16"]
    ),
    case!(
        "pos-relative-inline",
        800,
        r#"<p><span id=s style="position:relative;left:5px;top:3px">ab</span></p>"#,
        ["s = 5 3 16 16"]
    ),
    case!(
        "pos-relative-float",
        800,
        r#"<div id=f style="float:left;position:relative;left:5px;width:10px;height:10px"></div>"#,
        ["f = 5 0 10 10"]
    ),
    case!(
        "pos-relative-float-placement-unaffected",
        800,
        r#"<div style="float:left;position:relative;left:50px;width:100px;height:10px"></div><div id=g style="float:left;width:10px;height:10px"></div>"#,
        ["g = 100 0 10 10"]
    ),
    case!(
        "pos-relative-negative",
        800,
        r#"<div id=a style="position:relative;left:-15px;top:-4px;height:1px"></div>"#,
        ["a = -15 -4 800 1"]
    ),
    case!(
        "pos-abs-viewport",
        800,
        r#"<div id=a style="position:absolute;left:10px;top:20px;width:100px;height:50px"></div>"#,
        ["a = 10 20 100 50"]
    ),
    case!(
        "pos-abs-right-bottom",
        800,
        r#"<div id=a style="position:absolute;right:10px;bottom:20px;width:100px;height:50px"></div>"#,
        ["a = 690 530 100 50"]
    ),
    case!(
        "pos-abs-stretch-width",
        800,
        r#"<div id=a style="position:absolute;left:10px;right:20px;top:0;height:5px"></div>"#,
        ["a = 10 0 770 5"]
    ),
    case!(
        "pos-abs-stretch-height",
        800,
        r#"<div id=a style="position:absolute;top:10px;bottom:20px;left:0;width:10px"></div>"#,
        ["a = 0 10 10 570"]
    ),
    case!(
        "pos-abs-stretch-both-padding",
        800,
        r#"<div id=a style="position:absolute;top:0;bottom:0;left:0;right:0;padding:10px"></div>"#,
        ["a = 0 0 800 600"]
    ),
    case!(
        "pos-abs-in-relative",
        800,
        r#"<div id=p style="position:relative;margin-left:50px;height:100px;padding:10px"><div id=a style="position:absolute;left:5px;top:5px;width:10px;height:10px"></div></div>"#,
        ["p = 50 0 750 120", "a = 55 5 10 10"]
    ),
    case!(
        "pos-abs-in-relative-border",
        800,
        r#"<div id=p style="position:relative;margin-left:50px;height:100px;border:3px solid"><div id=a style="position:absolute;left:5px;top:5px;width:10px;height:10px"></div></div>"#,
        ["a = 58 8 10 10"]
    ),
    case!(
        "pos-abs-right-in-relative",
        800,
        r#"<div style="position:relative;width:200px;height:50px"><div id=a style="position:absolute;right:0;top:0;width:10px;height:10px"></div></div>"#,
        ["a = 190 0 10 10"]
    ),
    case!(
        "pos-abs-right-bottom-padding-box",
        800,
        r#"<div style="position:relative;width:100px;height:100px;padding:10px"><div id=a style="position:absolute;right:0;bottom:0;width:10px;height:10px"></div></div>"#,
        ["a = 110 110 10 10"]
    ),
    case!(
        "pos-abs-static-block",
        800,
        r#"<div style="height:30px"></div><div id=a style="position:absolute;width:10px;height:10px"></div>"#,
        ["a = 0 30 10 10"]
    ),
    case!(
        "pos-abs-static-inline",
        800,
        r#"<p>abc<span id=a style="position:absolute;width:10px;height:10px"></span></p>"#,
        ["a = 24 0 10 10"]
    ),
    case!(
        "pos-abs-static-in-relative",
        800,
        r#"<div id=p style="position:relative;margin-top:40px;padding-left:20px"><div style="height:10px"></div><div id=a style="position:absolute;width:5px;height:5px"></div></div>"#,
        ["p = 0 40 800 10", "a = 20 50 5 5"]
    ),
    case!(
        "pos-abs-static-top-only-left-set",
        800,
        r#"<div style="height:30px"></div><div id=a style="position:absolute;left:100px;width:10px;height:10px"></div>"#,
        ["a = 100 30 10 10"]
    ),
    case!(
        "pos-abs-static-left-only-top-set",
        800,
        r#"<div style="padding-left:30px"><div id=a style="position:absolute;top:5px;width:10px;height:10px"></div></div>"#,
        ["a = 30 5 10 10"]
    ),
    case!(
        "pos-abs-shrink-width",
        800,
        r#"<div id=a style="position:absolute;left:0;top:0">hello</div>"#,
        ["a = 0 0 40 16"]
    ),
    case!(
        "pos-abs-shrink-right",
        800,
        r#"<div id=a style="position:absolute;right:0;top:0">abc</div>"#,
        ["a = 776 0 24 16"]
    ),
    case!(
        "pos-abs-shrink-wraps",
        800,
        r#"<div id=a style="position:absolute;left:770px;top:0">aa bb</div>"#,
        ["a = 770 0 30 32"]
    ),
    case!(
        "pos-abs-bottom-auto-height",
        800,
        r#"<div id=a style="position:absolute;bottom:0;left:0">x</div>"#,
        ["a = 0 584 8 16"]
    ),
    case!(
        "pos-abs-not-in-flow",
        800,
        r#"<div id=a style="position:absolute;height:50px;width:10px"></div><div id=b style="height:10px"></div>"#,
        ["b = 0 0 800 10"]
    ),
    case!(
        "pos-abs-margin",
        800,
        r#"<div id=a style="position:absolute;left:10px;top:10px;margin:5px;width:10px;height:10px"></div>"#,
        ["a = 15 15 10 10"]
    ),
    case!(
        "pos-abs-auto-margins-center",
        800,
        r#"<div id=a style="position:absolute;left:0;right:0;top:0;width:100px;height:10px;margin:0 auto"></div>"#,
        ["a = 350 0 100 10"]
    ),
    case!(
        "pos-abs-auto-margins-vertical",
        800,
        r#"<div id=a style="position:absolute;top:0;bottom:0;left:0;height:100px;width:10px;margin:auto 0"></div>"#,
        ["a = 0 250 10 100"]
    ),
    case!(
        "pos-abs-overconstrained",
        800,
        r#"<div id=a style="position:absolute;left:10px;right:10px;top:0;width:100px;height:1px"></div>"#,
        ["a = 10 0 100 1"]
    ),
    case!(
        "pos-abs-percent",
        800,
        r#"<div id=a style="position:absolute;left:50%;top:50%;width:10px;height:10px"></div>"#,
        ["a = 400 300 10 10"]
    ),
    case!(
        "pos-abs-percent-in-relative",
        800,
        r#"<div style="position:relative;width:200px;height:100px"><div id=a style="position:absolute;left:50%;top:50%;width:10px;height:10px"></div></div>"#,
        ["a = 100 50 10 10"]
    ),
    case!(
        "pos-abs-percent-size",
        800,
        r#"<div style="position:relative;width:200px;height:100px"><div id=a style="position:absolute;left:0;top:0;width:50%;height:50%"></div></div>"#,
        ["a = 0 0 100 50"]
    ),
    case!(
        "pos-abs-height-percent-viewport",
        800,
        r#"<div id=a style="position:absolute;top:0;left:0;width:1px;height:50%"></div>"#,
        ["a = 0 0 1 300"]
    ),
    case!(
        "pos-fixed",
        800,
        r#"<div style="position:relative;left:100px;top:50px"><div id=a style="position:fixed;left:5px;top:5px;width:10px;height:10px"></div></div>"#,
        ["a = 5 5 10 10"]
    ),
    case!(
        "pos-abs-nested",
        800,
        r#"<div id=o style="position:absolute;left:100px;top:100px;width:200px;height:200px"><div id=i style="position:absolute;left:10px;top:10px;width:10px;height:10px"></div></div>"#,
        ["i = 110 110 10 10"]
    ),
    case!(
        "pos-abs-skips-static-ancestors",
        800,
        r#"<div style="position:relative;padding:20px"><div style="margin:30px"><div id=a style="position:absolute;left:0;top:0;width:5px;height:5px"></div></div></div>"#,
        ["a = 0 0 5 5"]
    ),
    case!(
        "pos-abs-in-relative-moved",
        800,
        r#"<div style="position:relative;left:10px;top:10px;height:50px"><div id=a style="position:absolute;left:5px;top:5px;width:5px;height:5px"></div></div>"#,
        ["a = 15 15 5 5"]
    ),
    case!(
        "pos-abs-min-width",
        800,
        r#"<div id=a style="position:absolute;left:0;top:0;width:10px;min-width:50px;height:1px"></div>"#,
        ["a = 0 0 50 1"]
    ),
    case!(
        "pos-abs-max-width-shrink",
        800,
        r#"<div id=a style="position:absolute;left:0;top:0;max-width:20px">hello world</div>"#,
        ["a = 0 0 20 32"]
    ),
    case!(
        "pos-abs-box-sizing",
        800,
        r#"<div id=a style="position:absolute;left:0;top:0;width:100px;padding:10px;box-sizing:border-box;height:1px"></div>"#,
        ["a = 0 0 100 20"]
    ),
    case!(
        "pos-abs-bottom-with-margin",
        800,
        r#"<div id=a style="position:absolute;bottom:10px;left:0;margin-bottom:5px;height:20px;width:1px"></div>"#,
        ["a = 0 565 1 20"]
    ),
    case!(
        "pos-abs-document-height",
        800,
        r#"<div style="position:absolute;top:1000px;height:10px;width:1px"></div>"#,
        ["height = 1010"]
    ),
    case!(
        "pos-abs-content-laid-out",
        800,
        r#"<div style="position:absolute;left:10px;top:10px;width:100px"><div id=c style="height:20px;margin-top:5px"></div></div>"#,
        ["c = 10 15 100 20"]
    ),
    case!(
        "pos-abs-height-from-content",
        800,
        r#"<div id=a style="position:absolute;left:0;top:0;width:100px"><div style="height:20px"></div><div style="height:30px"></div></div>"#,
        ["a = 0 0 100 50"]
    ),
    case!(
        "pos-abs-in-float",
        800,
        r#"<div style="float:left;position:relative;width:100px;height:100px;margin-left:20px"><div id=a style="position:absolute;right:0;bottom:0;width:10px;height:10px"></div></div>"#,
        ["a = 110 90 10 10"]
    ),
    case!(
        "pos-abs-in-inline-block",
        800,
        r#"<p>ab<span style="display:inline-block;position:relative;width:50px;height:20px"><span id=a style="position:absolute;left:3px;top:3px;width:5px;height:5px"></span></span></p>"#,
        ["a = 19 3 5 5"]
    ),
    case!(
        "pos-relative-in-abs",
        800,
        r#"<div style="position:absolute;left:100px;top:0;width:100px"><div id=r style="position:relative;left:5px;height:10px"></div></div>"#,
        ["r = 105 0 100 10"]
    ),
    case!(
        "pos-abs-static-after-margin",
        800,
        r#"<div style="height:10px;margin-bottom:30px"></div><div id=a style="position:absolute;width:5px;height:5px"></div><div id=b style="height:5px"></div>"#,
        ["a = 0 40 5 5", "b = 0 40 800 5"]
    ),
    case!(
        "pos-abs-left-auto-width-auto-right-set",
        800,
        r#"<div style="position:relative;width:300px;height:10px"><div id=a style="position:absolute;right:50px;top:0;width:100px;height:5px"></div></div>"#,
        ["a = 150 0 100 5"]
    ),
    case!(
        "pos-abs-cb-relative-inline",
        800,
        r#"<p>ab<span style="position:relative">cd<span id=a style="position:absolute;left:0;top:0;width:5px;height:5px"></span></span></p>"#,
        ["a = 16 0 5 5"]
    ),
    case!(
        "pos-abs-static-after-text-line",
        800,
        r#"<div>ab</div><div id=a style="position:absolute;width:5px;height:5px"></div>"#,
        ["a = 0 16 5 5"]
    ),
    case!(
        "pos-abs-auto-height-bottom-in-relative",
        800,
        r#"<div style="position:relative;height:100px"><div id=a style="position:absolute;bottom:10px;left:0">ab</div></div>"#,
        ["a = 0 74 16 16"]
    ),
];
