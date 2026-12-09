//! Lists and markers, overflow clipping, visibility, anonymous boxes, block-in-inline,
//! blockification and empty line boxes (CSS 2.1 §9.2, §9.7, §11.1, §12.5).
use crate::{Case, case};

pub const CASES: &[Case] = &[
    // ---- closed <details>: only the first summary is rendered (HTML §15.5.4)
    case!(
        "misc-details-closed",
        800,
        r#"<details style="display:block"><summary id=s style="display:block">ab</summary><p id=p>cd</p>ef<summary id=t>gh</summary></details><div id=after style="display:block">x</div>"#,
        [
            "s = 0 0 800 16",
            "p.count = 0",
            "t.count = 0",
            "after = 0 16 800 16"
        ]
    ),
    case!(
        "misc-details-open",
        800,
        r#"<details open style="display:block"><summary id=s style="display:block">ab</summary><p id=p style="display:block">cd</p></details>"#,
        ["s = 0 0 800 16", "p = 0 16 800 16"]
    ),
    // ---- list markers (disc: 5/16 em square left of the content box, centered on x-height)
    case!(
        "misc-list-disc",
        800,
        r#"<ul><li id=l>ab</li></ul>"#,
        [
            "l = 40 0 760 16",
            "l.marker = 27 5.5 5 5",
            "l.line1 = 40 12 16"
        ]
    ),
    case!(
        "misc-list-decimal",
        800,
        r#"<ol><li id=l>ab</li></ol>"#,
        ["l.marker = 16 0 24 16"]
    ),
    case!(
        "misc-list-decimal-second",
        800,
        r#"<ol><li>a</li><li id=l>b</li></ol>"#,
        ["l = 40 16 760 16", "l.marker = 16 16 24 16"]
    ),
    case!(
        "misc-list-start",
        800,
        r#"<ol start=9><li>a</li><li id=l>b</li></ol>"#,
        ["l.marker = 8 16 32 16"]
    ),
    case!(
        "misc-list-value",
        800,
        r#"<ol><li id=l value=25>a</li></ol>"#,
        ["l.marker = 8 0 32 16"]
    ),
    case!(
        "misc-list-none",
        800,
        r#"<ul style="list-style-type:none"><li id=l>a</li></ul>"#,
        ["l.marker = none"]
    ),
    case!(
        "misc-list-thai",
        800,
        r#"<ol style="list-style-type:thai"><li id=l>a</li></ol>"#,
        ["l.marker = 16 _ 24 _"]
    ),
    case!(
        "misc-list-marker-nested-block",
        800,
        r#"<ul><li id=l><p>ab</p></li></ul>"#,
        ["l.marker = 27 5.5 5 5"]
    ),
    case!(
        "misc-list-marker-after-empty-block",
        800,
        r#"<ul><li id=l><div style="height:10px"></div>ab</li></ul>"#,
        ["l.marker = 27 15.5 5 5"]
    ),
    case!(
        "misc-list-nested",
        800,
        r#"<ul><li>a<ul><li id=l>b</li></ul></li></ul>"#,
        ["l = 80 16 720 16", "l.marker = 67 21.5 5 5"]
    ),
    case!(
        "misc-list-item-display",
        800,
        r#"<div id=l style="display:list-item;list-style-type:disc">ab</div>"#,
        ["l.marker = -13 5.5 5 5"]
    ),
    case!(
        "misc-list-font-size",
        800,
        r#"<ul style="font-size:32px"><li id=l>a</li></ul>"#,
        ["l.marker = 14 11 10 10"]
    ),
    case!(
        "misc-list-line-height",
        800,
        r#"<ul style="line-height:30px"><li id=l>a</li></ul>"#,
        ["l.marker = 27 12.5 5 5"]
    ),
    case!(
        "misc-list-hidden-no-marker",
        800,
        r#"<ul><li id=l style="visibility:hidden">a</li></ul>"#,
        ["l.marker = none"]
    ),
    case!(
        "misc-list-items-stack",
        800,
        r#"<ul><li id=a>x</li><li id=b>y</li><li id=c>z</li></ul>"#,
        ["c = 40 32 760 16", "c.marker = 27 37.5 5 5"]
    ),
    // ---- overflow clipping
    case!(
        "misc-overflow-hidden-clip",
        800,
        r#"<div id=a style="overflow:hidden;width:100px;height:50px;padding:5px;border:2px solid"></div>"#,
        ["a = 0 0 114 64", "a.clip = 2 2 110 60"]
    ),
    case!(
        "misc-overflow-visible-no-clip",
        800,
        r#"<div id=a style="width:100px;height:50px"></div>"#,
        ["a.clip = none"]
    ),
    case!(
        "misc-overflow-hidden-auto-height",
        800,
        r#"<div id=a style="overflow:hidden"><div style="height:30px"></div></div>"#,
        ["a = 0 0 800 30", "a.clip = 0 0 800 30"]
    ),
    case!(
        "misc-overflow-content-still-laid-out",
        800,
        r#"<div id=a style="overflow:hidden;height:50px"><div id=c style="height:100px"></div></div><div id=b></div>"#,
        [
            "a = 0 0 800 50",
            "c = 0 0 800 100",
            "a.clip = 0 0 800 50",
            "b = 0 50 800 0"
        ]
    ),
    case!(
        "misc-overflow-scroll-clips",
        800,
        r#"<div id=a style="overflow:scroll;height:20px"></div>"#,
        ["a.clip = 0 0 800 20"]
    ),
    case!(
        "misc-overflow-inline-block-clip",
        800,
        r#"<p><span id=a style="display:inline-block;overflow:hidden;width:30px;height:10px"></span></p>"#,
        ["a = 0 2 30 10", "a.clip = 0 2 30 10"]
    ),
    case!(
        "misc-overflow-relative-moves-clip",
        800,
        r#"<div id=a style="overflow:hidden;position:relative;left:10px;height:20px"></div>"#,
        ["a = 10 0 800 20", "a.clip = 10 0 800 20"]
    ),
    // ---- visibility and display:none
    case!(
        "misc-visibility-hidden-keeps-space",
        800,
        r#"<div style="visibility:hidden;height:10px"></div><div id=b style="height:5px"></div>"#,
        ["b = 0 10 800 5"]
    ),
    case!(
        "misc-visibility-hidden-text-space",
        800,
        r#"<p id=p>ab<span style="visibility:hidden">cd</span>ef</p>"#,
        ["p.line1 = 0 12 48"]
    ),
    case!(
        "misc-display-none-inline",
        800,
        r#"<p id=p>ab<span style="display:none">cd</span>ef</p>"#,
        ["p.line1 = 0 12 32", "p.text = \"abef\""]
    ),
    case!(
        "misc-display-none-float",
        800,
        r#"<div style="display:none;float:left;width:50px;height:50px"></div><p id=p>ab</p>"#,
        ["p.line1 = 0 12 16"]
    ),
    // ---- anonymous boxes and block-in-inline
    case!(
        "misc-anon-text-around-block",
        800,
        r#"<div id=p>text<div id=c style="height:10px"></div>more</div>"#,
        ["p = 0 0 800 42", "c = 0 16 800 10", "p.line2 = 0 38 32"]
    ),
    case!(
        "misc-block-in-inline",
        800,
        r#"<div id=p><span id=s>ab<div id=d style="height:10px"></div>cd</span></div>"#,
        [
            "s.count = 2",
            "d = 0 16 800 10",
            "p.line1 = 0 12 16",
            "p.line2 = 0 38 16",
            "p = 0 0 800 42"
        ]
    ),
    case!(
        "misc-block-in-inline-padding",
        800,
        r#"<div id=p><span id=s style="padding:0 5px">ab<div style="height:10px"></div>cd</span></div>"#,
        ["s = 0 0 21 16", "p.line2 = 0 38 16"]
    ),
    case!(
        "misc-anon-whitespace-between-blocks",
        800,
        "<div><div style=\"height:10px\"></div>\n   <div id=b style=\"height:10px\"></div></div>",
        ["b = 0 10 800 10"]
    ),
    case!(
        "misc-whitespace-only-block",
        800,
        r#"<div id=p>   </div>"#,
        ["p = 0 0 800 0"]
    ),
    case!(
        "misc-empty-span-no-line",
        800,
        r#"<p id=p><span></span></p>"#,
        ["p = 0 0 800 0"]
    ),
    case!(
        "misc-empty-span-with-padding-makes-line",
        800,
        r#"<p id=p><span style="padding-left:5px"></span></p>"#,
        ["p = 0 0 800 16"]
    ),
    case!(
        "misc-inline-block-whitespace-between",
        800,
        r#"<p><span style="display:inline-block;width:10px;height:10px"></span> <span id=b style="display:inline-block;width:10px;height:10px"></span></p>"#,
        ["b = 18 2 10 10"]
    ),
    case!(
        "misc-inline-block-no-whitespace",
        800,
        r#"<p><span style="display:inline-block;width:10px;height:10px"></span><span id=b style="display:inline-block;width:10px;height:10px"></span></p>"#,
        ["b = 10 2 10 10"]
    ),
    case!(
        "misc-inline-block-empty-line-height",
        800,
        r#"<p id=p><span style="display:inline-block;width:10px"></span></p>"#,
        ["p = 0 0 800 16"]
    ),
    // ---- blockification and ignored properties
    case!(
        "misc-float-blockifies-span",
        800,
        r#"<p><span id=f style="float:left;width:30px;height:5px"></span></p>"#,
        ["f = 0 0 30 5"]
    ),
    case!(
        "misc-abs-blockifies-span",
        800,
        r#"<span id=a style="position:absolute;left:5px;top:5px;width:30px;height:5px"></span>"#,
        ["a = 5 5 30 5"]
    ),
    case!(
        "misc-display-block-span",
        800,
        r#"<span id=s style="display:block;height:10px"></span>"#,
        ["s = 0 0 800 10"]
    ),
    case!(
        "misc-clear-on-inline-ignored",
        800,
        r#"<div style="float:left;width:10px;height:10px"></div><p id=p><span style="clear:both">ab</span></p>"#,
        ["p.line1 = 10 12 16"]
    ),
    case!(
        "misc-large-font",
        800,
        r#"<p id=p style="font-size:100px">a</p>"#,
        ["p = 0 0 800 100", "p.line1 = 0 75 50"]
    ),
    case!(
        "misc-table-cells-stack",
        800,
        r#"<table><tr><td id=a>x</td><td id=b>y</td></tr><tr><td id=c>z</td></tr></table>"#,
        ["a = 0 0 800 16", "b = 0 16 800 16", "c = 0 32 800 16"]
    ),
    case!(
        "misc-heading-and-paragraph",
        800,
        r#"<h1 id=h style="font-size:32px">Title</h1><p id=p>body</p>"#,
        ["h = 0 0 800 32", "p = 0 32 800 16"]
    ),
    // HTML §15.5.3: a button's content is centred in the block direction when the button is
    // taller than it (text 16 px tall, ascent 12 px).
    case!(
        "misc-button-block-height-centres-content",
        800,
        r#"<button id=a style="display:block;height:40px"><span id=t>Hi</span></button>"#,
        ["a = 0 0 800 40", "t = 0 12 16 16", "a.line1 = 0 24 16"]
    ),
    case!(
        "misc-button-inline-block-min-height-centres-content",
        800,
        r#"<div id=d><button id=a style="display:inline-block;min-height:40px;padding:2px 0;border:3px solid">Hi</button>x</div>"#,
        ["a = 0 0 22 50", "a.line1 = 3 29 16", "d.line1 = 3 29 27"]
    ),
    case!(
        "misc-button-content-taller-than-button-stays-at-top",
        800,
        r#"<button id=a style="display:block;height:8px"><span id=t>Hi</span></button>"#,
        ["a = 0 0 800 8", "t = 0 0 16 16"]
    ),
    case!(
        "misc-button-auto-height-unchanged",
        800,
        r#"<button id=a style="display:block"><span id=t>Hi</span></button>"#,
        ["a = 0 0 800 16", "t = 0 0 16 16"]
    ),
    case!(
        "misc-button-centres-block-children",
        800,
        r#"<button id=a style="display:block;height:50px"><div id=b style="height:10px"></div><div id=c style="height:20px"></div></button>"#,
        ["b = 0 10 800 10", "c = 0 20 800 20"]
    ),
    case!(
        "misc-button-flex-not-centred",
        800,
        r#"<button id=a style="display:flex;height:40px"><span id=t>Hi</span></button>"#,
        ["a = 0 0 800 40", "t = 0 0 16 16"]
    ),
    case!(
        "misc-button-inline-flex-not-centred",
        800,
        r#"<button id=a style="display:inline-flex;height:40px"><span id=t>Hi</span></button>"#,
        ["t = 0 0 16 16"]
    ),
    case!(
        "misc-div-with-height-not-centred",
        800,
        r#"<div id=a style="height:40px"><span id=t>Hi</span></div>"#,
        ["t = 0 0 16 16"]
    ),
];
