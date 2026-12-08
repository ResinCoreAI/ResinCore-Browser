//! Multi-column layout (CSS Multi-column Layout 1; layout-m5 design §3). The fixture styles have no body margin.

use crate::{Case, case};

pub const CASES: &[Case] = &[
    case!(
        "multicol-count-balances-blocks",
        800,
        r#"<div id=m style="column-count:2;column-gap:20px;width:220px"><div id=a style="height:40px"></div><div id=b style="height:40px"></div></div>"#,
        ["m = 0 0 220 40", "a = 0 0 100 40", "b = 120 0 100 40"]
    ),
    case!(
        "multicol-lines-go-to-columns",
        800,
        r#"<div id=m style="columns:2;column-gap:0;width:160px">aaaa bbbb cccc dddd</div>"#,
        ["m = 0 0 160 16", "m.lines = 1"]
    ),
    case!(
        "multicol-sliced-block-keeps-one-border-each",
        800,
        r#"<div id=m style="column-count:2;column-gap:0;width:200px"><div id=p style="border:2px solid"><div id=a style="height:40px"></div><div id=b style="height:40px"></div></div></div>"#,
        [
            "m = 0 0 200 42",
            "p.count = 2",
            "p = 0 0 100 42",
            "p#1 = 100 0 100 42",
            "a = 2 2 96 40",
            "b = 102 0 96 40"
        ]
    ),
    case!(
        "multicol-fill-auto-uses-the-height",
        800,
        r#"<div id=m style="column-count:3;column-fill:auto;height:40px;column-gap:0;width:300px"><div id=a style="height:30px"></div><div id=b style="height:30px"></div><div id=c style="height:30px"></div></div>"#,
        [
            "m = 0 0 300 40",
            "a = 0 0 100 30",
            "b = 100 0 100 30",
            "c = 200 0 100 30"
        ]
    ),
    case!(
        "multicol-column-width",
        800,
        r#"<div id=m style="column-width:100px;column-gap:10px;width:320px"><div id=a style="height:20px"></div><div id=b style="height:20px"></div><div id=c style="height:20px"></div></div>"#,
        [
            "m = 0 0 320 20",
            "a = 0 0 100 20",
            "b = 110 0 100 20",
            "c = 220 0 100 20"
        ]
    ),
    case!(
        "multicol-height-makes-overflow-columns",
        800,
        r#"<div id=m style="column-count:2;height:20px;column-gap:0;width:200px"><div id=a style="height:20px"></div><div id=b style="height:20px"></div><div id=c style="height:20px"></div></div>"#,
        [
            "m = 0 0 200 20",
            "a = 0 0 100 20",
            "b = 100 0 100 20",
            "c = 200 0 100 20"
        ]
    ),
    case!(
        "multicol-shrink-to-fit-counts-columns",
        800,
        r#"<div style="float:left"><div id=m style="columns:2;column-gap:10px">aaaa</div></div>"#,
        ["m = 0 0 74 16"]
    ),
    case!(
        "multicol-monolithic-unit-is-not-split",
        800,
        r#"<div id=m style="column-count:2;column-gap:0;width:200px"><div id=a style="height:10px"></div><div id=b style="height:50px;overflow:hidden"></div><div id=c style="height:10px"></div></div>"#,
        [
            "m = 0 0 200 60",
            "a = 0 0 100 10",
            "b = 0 10 100 50",
            "c = 100 0 100 10"
        ]
    ),
    case!(
        "multicol-one-column-is-a-block",
        800,
        r#"<div id=m style="column-width:300px;width:200px"><div id=a style="height:20px"></div><div id=b style="height:20px"></div></div>"#,
        ["m = 0 0 200 40", "a = 0 0 200 20", "b = 0 20 200 20"]
    ),
];
