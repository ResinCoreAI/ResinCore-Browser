//! Inline formatting context (CSS 2.1 §9.4.2, §10.8, §16; ARCHITECTURE §10.2 Thai lines).
//!
//! Fixture font at 16 px: 8 px per character, ascent 12, descent 4 (line 16, baseline 12).
//! Thai fallback font: ascent 1 em, descent 0.5 em; Thai marks advance 0.
use crate::{Case, case};

pub const CASES: &[Case] = &[
    // ---- line breaking and white space
    case!(
        "il-single-line",
        800,
        r#"<p id=p>hello</p>"#,
        ["p = 0 0 800 16", "p.line1 = 0 12 40"]
    ),
    case!(
        "il-wrap-two",
        100,
        r#"<p id=p>aaaa bbbb cccc</p>"#,
        [
            "p.lines = 2",
            "p.line1 = 0 12 72",
            "p.line2 = 0 28 32",
            "p = 0 0 100 32"
        ]
    ),
    case!(
        "il-wrap-exact-fit",
        72,
        r#"<p id=p>aaaa bbbb</p>"#,
        ["p.lines = 1", "p.line1 = 0 12 72"]
    ),
    case!(
        "il-wrap-one-short",
        71,
        r#"<p id=p>aaaa bbbb</p>"#,
        ["p.lines = 2", "p.line1 = 0 12 32", "p.line2 = 0 28 32"]
    ),
    case!(
        "il-long-word-overflows",
        40,
        r#"<p id=p>abcdefghij</p>"#,
        ["p.lines = 1", "p.line1 = 0 12 80", "p = 0 0 40 16"]
    ),
    case!(
        "il-long-word-then-short",
        40,
        r#"<p id=p>abcdefghij ab</p>"#,
        ["p.line1 = 0 12 80", "p.line2 = 0 28 16"]
    ),
    case!(
        "il-short-then-long",
        40,
        r#"<p id=p>ab abcdefghij</p>"#,
        ["p.line1 = 0 12 16", "p.line2 = 0 28 80"]
    ),
    case!(
        "il-collapse-spaces",
        800,
        r#"<p id=p>a    b</p>"#,
        ["p.line1 = 0 12 24", "p.text = \"a b\""]
    ),
    case!(
        "il-leading-trailing-spaces",
        800,
        r#"<p id=p>   ab   </p>"#,
        ["p.line1 = 0 12 16"]
    ),
    case!(
        "il-newline-collapses",
        800,
        "<p id=p>a\nb</p>",
        ["p.lines = 1", "p.line1 = 0 12 24"]
    ),
    case!(
        "il-tab-collapses",
        800,
        "<p id=p>a\tb</p>",
        ["p.line1 = 0 12 24"]
    ),
    case!(
        "il-spaces-across-elements",
        800,
        r#"<p id=p>a <b>  b</b></p>"#,
        ["p.line1 = 0 12 24", "p.text = \"a b\""]
    ),
    case!(
        "il-nested-inline-styles",
        800,
        r#"<p id=p>a<b>b<i>c</i></b>d</p>"#,
        ["p.line1 = 0 12 32", "p.text = \"abcd\""]
    ),
    case!(
        "il-entity",
        800,
        r#"<p id=p>a&amp;b</p>"#,
        ["p.line1 = 0 12 24"]
    ),
    case!(
        "il-pre-keeps-spaces",
        800,
        r#"<pre id=p>a   b</pre>"#,
        ["p.line1 = 0 12 40", "p.text = \"a   b\""]
    ),
    case!(
        "il-pre-newlines",
        800,
        "<pre id=p>ab\ncd</pre>",
        [
            "p.lines = 2",
            "p.line1 = 0 12 16",
            "p.line2 = 0 28 16",
            "p = 0 0 800 32"
        ]
    ),
    case!(
        "il-pre-blank-line",
        800,
        "<pre id=p>ab\n\ncd</pre>",
        ["p = 0 0 800 48", "p.line2 = 0 44 16"]
    ),
    case!(
        "il-pre-trailing-newline",
        800,
        "<pre id=p>ab\n</pre>",
        ["p = 0 0 800 16"]
    ),
    case!(
        "il-pre-no-wrap",
        40,
        r#"<pre id=p>aaaa bbbb</pre>"#,
        ["p.lines = 1", "p.line1 = 0 12 72"]
    ),
    case!(
        "il-pre-tab-start",
        800,
        "<pre id=p>\tb</pre>",
        ["p.line1 = 0 12 72"]
    ),
    case!(
        "il-pre-tab-stop",
        800,
        "<pre id=p>a\tb</pre>",
        ["p.line1 = 0 12 72"]
    ),
    case!(
        "il-nowrap",
        40,
        r#"<p id=p style="white-space:nowrap">aaaa   bbbb</p>"#,
        ["p.lines = 1", "p.line1 = 0 12 72"]
    ),
    case!(
        "il-nowrap-span",
        100,
        r#"<p id=p>aaaa <span style="white-space:nowrap">bbbb cccc</span></p>"#,
        ["p.lines = 2", "p.line1 = 0 12 32", "p.line2 = 0 28 72"]
    ),
    case!(
        "il-pre-wrap-wraps",
        40,
        r#"<p id=p style="white-space:pre-wrap">aaaa bbbb</p>"#,
        ["p.lines = 2", "p.line1 = 0 12 _", "p.line2 = 0 28 32"]
    ),
    case!(
        "il-pre-wrap-keeps-spaces",
        800,
        r#"<p id=p style="white-space:pre-wrap">a   b</p>"#,
        ["p.line1 = 0 12 40"]
    ),
    case!(
        "il-pre-wrap-newline",
        800,
        "<p id=p style=\"white-space:pre-wrap\">a\nb</p>",
        ["p.lines = 2", "p.line2 = 0 28 8"]
    ),
    case!(
        "il-pre-line",
        800,
        "<p id=p style=\"white-space:pre-line\">a   b\nc</p>",
        ["p.lines = 2", "p.line1 = 0 12 24", "p.line2 = 0 28 8"]
    ),
    case!(
        "il-br",
        800,
        r#"<p id=p>ab<br>cd</p>"#,
        ["p.lines = 2", "p.line2 = 0 28 16", "p = 0 0 800 32"]
    ),
    case!(
        "il-br-double",
        800,
        r#"<p id=p>ab<br><br>cd</p>"#,
        ["p = 0 0 800 48", "p.line2 = 0 44 16"]
    ),
    case!(
        "il-br-trailing",
        800,
        r#"<p id=p>ab<br></p>"#,
        ["p = 0 0 800 16"]
    ),
    case!("il-br-only", 800, r#"<p id=p><br></p>"#, ["p = 0 0 800 16"]),
    case!(
        "il-break-all",
        40,
        r#"<p id=p style="word-break:break-all">abcdefghij</p>"#,
        ["p.lines = 2", "p.line1 = 0 12 40", "p.line2 = 0 28 40"]
    ),
    case!(
        "il-overflow-wrap-break-word",
        40,
        r#"<p id=p style="overflow-wrap:break-word">abcdefghij</p>"#,
        ["p.lines = 2", "p.line1 = 0 12 40", "p.line2 = 0 28 40"]
    ),
    case!(
        "il-overflow-wrap-anywhere",
        40,
        r#"<p id=p style="overflow-wrap:anywhere">abcdefghijkl</p>"#,
        ["p.lines = 3", "p.line3 = 0 44 16"]
    ),
    case!(
        "il-overflow-wrap-prefers-spaces",
        40,
        r#"<p id=p style="overflow-wrap:break-word">ab cd</p>"#,
        ["p.lines = 1", "p.line1 = 0 12 40"]
    ),
    case!(
        "il-overflow-wrap-after-word",
        40,
        r#"<p id=p style="overflow-wrap:break-word">ab abcdefghij</p>"#,
        [
            "p.lines = 3",
            "p.line1 = 0 12 16",
            "p.line2 = 0 28 40",
            "p.line3 = 0 44 40"
        ]
    ),
    case!(
        "il-wbr",
        40,
        r#"<p id=p>abcde<wbr>fghij</p>"#,
        ["p.lines = 2", "p.line1 = 0 12 40", "p.line2 = 0 28 40"]
    ),
    case!(
        "il-wbr-unused",
        800,
        r#"<p id=p>abc<wbr>def</p>"#,
        ["p.lines = 1", "p.line1 = 0 12 48"]
    ),
    case!(
        "il-zwsp-break",
        40,
        "<p id=p>abcde\u{200B}fghij</p>",
        ["p.lines = 2", "p.line1 = 0 12 40", "p.line2 = 0 28 40"]
    ),
    case!(
        "il-nbsp-no-break",
        40,
        "<p id=p>abc\u{00A0}def</p>",
        ["p.lines = 1", "p.line1 = 0 12 56"]
    ),
    case!(
        "il-narrow-one-word-per-line",
        1,
        r#"<p id=p>ab cd ef</p>"#,
        ["p.lines = 3", "p = 0 0 1 48"]
    ),
    // ---- text-align and justify
    case!(
        "il-align-right",
        800,
        r#"<p id=p style="text-align:right">abcd</p>"#,
        ["p.line1 = 768 12 32"]
    ),
    case!(
        "il-align-center",
        800,
        r#"<p id=p style="text-align:center">abcd</p>"#,
        ["p.line1 = 384 12 32"]
    ),
    case!(
        "il-align-center-fraction",
        101,
        r#"<p id=p style="text-align:center">ab</p>"#,
        ["p.line1 = 42.5 12 16"]
    ),
    case!(
        "il-align-right-wrapped",
        100,
        r#"<p id=p style="text-align:right">aaaa bbbb cccc</p>"#,
        ["p.line1 = 28 12 72", "p.line2 = 68 28 32"]
    ),
    case!(
        "il-align-inherited",
        800,
        r#"<div style="text-align:center"><p id=p>ab</p></div>"#,
        ["p.line1 = 392 12 16"]
    ),
    case!(
        "il-align-center-tag",
        800,
        r#"<center><p id=p>ab</p></center>"#,
        ["p.line1 = 392 12 16"]
    ),
    case!(
        "il-align-right-padding",
        800,
        r#"<p id=p style="text-align:right;padding-right:20px">ab</p>"#,
        ["p.line1 = 764 12 16"]
    ),
    case!(
        "il-align-overflowing-line-left",
        40,
        r#"<p id=p style="text-align:right">abcdefghij</p>"#,
        ["p.line1 = 0 12 80"]
    ),
    case!(
        "il-justify",
        100,
        r#"<p id=p style="text-align:justify">aaaa bbbb cccc</p>"#,
        ["p.line1 = 0 12 100", "p.line2 = 0 28 32"]
    ),
    case!(
        "il-justify-two-gaps",
        100,
        r#"<p id=p style="text-align:justify">aa bb cc dddddddd</p>"#,
        ["p.line1 = 0 12 100", "p.line2 = 0 28 64"]
    ),
    case!(
        "il-justify-fraction",
        101,
        r#"<p id=p style="text-align:justify">aa bb cc dddddddd</p>"#,
        ["p.line1 = 0 12 101"]
    ),
    case!(
        "il-justify-last-line-start",
        800,
        r#"<p id=p style="text-align:justify">ab cd</p>"#,
        ["p.line1 = 0 12 40"]
    ),
    case!(
        "il-justify-forced-break-line",
        800,
        r#"<p id=p style="text-align:justify">aa bb<br>cc</p>"#,
        ["p.line1 = 0 12 40"]
    ),
    case!(
        "il-justify-single-word-line",
        40,
        r#"<p id=p style="text-align:justify">abc defghi</p>"#,
        ["p.line1 = 0 12 24"]
    ),
    case!(
        "il-justify-thai-zwsp",
        90,
        "<p id=p style=\"text-align:justify\">\u{0E01}\u{0E02}\u{0E04}\u{200B}\u{0E01}\u{0E02}\u{0E04}\u{200B}\u{0E01}\u{0E02}\u{0E04}\u{200B}\u{0E01}\u{0E02}\u{0E04}</p>",
        [
            "p.lines = 2",
            "p.line1 = 0 16 90",
            "p.line2 = 0 40 24",
            "p = 0 0 90 48"
        ]
    ),
    // ---- text-indent
    case!(
        "il-indent",
        800,
        r#"<p id=p style="text-indent:20px">ab</p>"#,
        ["p.line1 = 20 12 16"]
    ),
    case!(
        "il-indent-first-line-only",
        100,
        r#"<p id=p style="text-indent:20px">aaaa bbbb cccc</p>"#,
        ["p.line1 = 20 12 72", "p.line2 = 0 28 32"]
    ),
    case!(
        "il-indent-pushes-wrap",
        100,
        r#"<p id=p style="text-indent:40px">aaaa bbbb cccc</p>"#,
        ["p.lines = 2", "p.line1 = 40 12 32", "p.line2 = 0 28 72"]
    ),
    case!(
        "il-indent-percent",
        800,
        r#"<p id=p style="text-indent:10%">ab</p>"#,
        ["p.line1 = 80 12 16"]
    ),
    case!(
        "il-indent-negative",
        800,
        r#"<p id=p style="text-indent:-10px">ab</p>"#,
        ["p.line1 = -10 12 16"]
    ),
    case!(
        "il-indent-center",
        800,
        r#"<p id=p style="text-indent:20px;text-align:center">ab</p>"#,
        ["p.line1 = 402 12 16"]
    ),
    case!(
        "il-indent-not-after-br",
        800,
        r#"<p id=p style="text-indent:20px">ab<br>cd</p>"#,
        ["p.line1 = 20 12 16", "p.line2 = 0 28 16"]
    ),
    case!(
        "il-indent-inherited",
        800,
        r#"<div style="text-indent:12px"><p id=p>ab</p></div>"#,
        ["p.line1 = 12 12 16"]
    ),
    // ---- line-height and vertical metrics
    case!(
        "il-line-height-px",
        800,
        r#"<p id=p style="line-height:30px">ab</p>"#,
        ["p = 0 0 800 30", "p.line1 = 0 19 16"]
    ),
    case!(
        "il-line-height-number",
        800,
        r#"<p id=p style="line-height:2">ab</p>"#,
        ["p = 0 0 800 32", "p.line1 = 0 20 16"]
    ),
    case!(
        "il-line-height-percent",
        800,
        r#"<p id=p style="line-height:150%">ab</p>"#,
        ["p = 0 0 800 24", "p.line1 = 0 16 16"]
    ),
    case!(
        "il-line-height-small",
        800,
        r#"<p id=p style="line-height:10px">ab</p>"#,
        ["p = 0 0 800 10", "p.line1 = 0 9 16"]
    ),
    // Half-leading is floored to a whole pixel (Chrome's `FontHeight::AddLeading`); the line
    // box keeps its height.
    case!(
        "il-line-height-half-pixel-leading",
        800,
        r#"<p id=p style="line-height:25px">ab</p>"#,
        ["p = 0 0 800 25", "p.line1 = 0 16 16"]
    ),
    case!(
        "il-line-height-negative-half-pixel-leading",
        800,
        r#"<p id=p style="line-height:13px">ab</p>"#,
        ["p = 0 0 800 13", "p.line1 = 0 10 16"]
    ),
    case!(
        "il-line-height-two-lines",
        100,
        r#"<p id=p style="line-height:20px">aaaa bbbb cccc</p>"#,
        ["p = 0 0 100 40", "p.line1 = 0 14 72", "p.line2 = 0 34 32"]
    ),
    case!(
        "il-line-height-number-inherits-factor",
        800,
        r#"<div style="line-height:2"><p id=p style="font-size:32px">ab</p></div>"#,
        ["p = 0 0 800 64", "p.line1 = 0 40 32"]
    ),
    case!(
        "il-line-height-px-inherits-value",
        800,
        r#"<div style="line-height:20px"><p id=p style="font-size:32px">ab</p></div>"#,
        ["p = 0 0 800 20", "p.line1 = 0 18 32"]
    ),
    case!(
        "il-font-size",
        800,
        r#"<p id=p style="font-size:32px">ab</p>"#,
        ["p = 0 0 800 32", "p.line1 = 0 24 32"]
    ),
    case!(
        "il-mixed-font-sizes",
        800,
        r#"<p id=p>ab<span style="font-size:32px">cd</span></p>"#,
        ["p = 0 0 800 32", "p.line1 = 0 24 48"]
    ),
    case!(
        "il-small-span-no-shrink",
        800,
        r#"<p id=p>ab<span style="font-size:8px">cd</span></p>"#,
        ["p = 0 0 800 16", "p.line1 = 0 12 24"]
    ),
    case!(
        "il-span-line-height-larger",
        800,
        r#"<p id=p>ab<span style="line-height:40px">cd</span></p>"#,
        ["p = 0 0 800 40", "p.line1 = 0 24 32"]
    ),
    case!(
        "il-span-line-height-smaller",
        800,
        r#"<p id=p style="line-height:20px">ab<span style="line-height:4px">cd</span></p>"#,
        ["p = 0 0 800 20", "p.line1 = 0 14 32"]
    ),
    case!(
        "il-thai-line-height",
        800,
        "<p id=p>\u{0E01}\u{0E02}\u{0E04}</p>",
        ["p = 0 0 800 24", "p.line1 = 0 16 24"]
    ),
    case!(
        "il-thai-mixed-latin",
        800,
        "<p id=p>ab \u{0E01}\u{0E02}</p>",
        ["p = 0 0 800 24", "p.line1 = 0 16 40"]
    ),
    case!(
        "il-thai-mark-zero-advance",
        800,
        "<p id=p>\u{0E01}\u{0E34}\u{0E02}</p>",
        ["p.line1 = 0 16 16", "p.text = \"\u{0E01}\u{0E34}\u{0E02}\""]
    ),
    case!(
        "il-thai-line-height-px",
        800,
        "<p id=p style=\"line-height:20px\">\u{0E01}\u{0E02}</p>",
        ["p = 0 0 800 20", "p.line1 = 0 14 16"]
    ),
    case!(
        "il-thai-two-lines",
        40,
        "<p id=p>\u{0E01}\u{0E02}\u{0E04}\u{200B}\u{0E01}\u{0E02}\u{0E04}</p>",
        [
            "p.lines = 2",
            "p.line1 = 0 16 24",
            "p.line2 = 0 40 24",
            "p = 0 0 40 48"
        ]
    ),
    case!(
        "il-thai-font-size",
        800,
        "<p id=p style=\"font-size:24px\">\u{0E01}\u{0E02}</p>",
        ["p = 0 0 800 36", "p.line1 = 0 24 24"]
    ),
    // A fallback font grows the line box only with `line-height: normal` (CSS 2.1 §10.8.1).
    // CJK fixture font at 16 px: ascent 16, descent 4.
    case!(
        "il-cjk-fallback-line-height-normal",
        800,
        "<p id=p>ab\u{65E5}\u{672C}</p>",
        ["p = 0 0 800 20", "p.line1 = 0 16 32"]
    ),
    case!(
        "il-cjk-fallback-line-height-px",
        800,
        "<p id=p style=\"line-height:20px\">ab\u{65E5}\u{672C}</p>",
        ["p = 0 0 800 20", "p.line1 = 0 14 32"]
    ),
    case!(
        "il-cjk-fallback-line-height-number",
        800,
        "<p id=p style=\"line-height:1.5\">\u{D55C}\u{AD6D}</p>",
        ["p = 0 0 800 24", "p.line1 = 0 16 16"]
    ),
    case!(
        "il-cjk-fallback-line-height-two-lines",
        30,
        "<p id=p style=\"line-height:20px\">\u{65E5}\u{672C} \u{4E2D}\u{6587}</p>",
        [
            "p.lines = 2",
            "p.line1 = 0 14 16",
            "p.line2 = 0 34 16",
            "p = 0 0 30 40"
        ]
    ),
    case!(
        "il-cjk-fallback-span-line-height-px",
        800,
        "<p id=p style=\"line-height:20px\">ab<span id=s>\u{65E5}</span></p>",
        ["p = 0 0 800 20", "s = 16 2 8 16"]
    ),
    case!(
        "il-thai-span-in-latin",
        800,
        "<p id=p>ab<span id=s>\u{0E01}</span>cd</p>",
        ["p = 0 0 800 24", "p.line1 = 0 16 40"]
    ),
    // ---- inline boxes
    case!(
        "il-span-padding",
        800,
        r#"<p id=p>ab<span id=s style="padding:0 10px">cd</span>ef</p>"#,
        ["s = 16 0 36 16", "p.line1 = 0 12 68"]
    ),
    case!(
        "il-span-vertical-padding",
        800,
        r#"<p id=p>ab<span id=s style="padding:5px 0">cd</span></p>"#,
        ["s = 16 -5 16 26", "p = 0 0 800 16"]
    ),
    case!(
        "il-span-border",
        800,
        r#"<p id=p>ab<span id=s style="border:2px solid">cd</span></p>"#,
        ["s = 16 -2 20 20", "p.line1 = 0 12 34"]
    ),
    case!(
        "il-span-margin",
        800,
        r#"<p id=p>ab<span id=s style="margin:0 10px">cd</span>ef</p>"#,
        ["s = 26 0 16 16", "p.line1 = 0 12 68"]
    ),
    case!(
        "il-span-vertical-margin-ignored",
        800,
        r#"<p id=p><span id=s style="margin:20px">ab</span></p>"#,
        ["s = 20 0 16 16", "p = 0 0 800 16"]
    ),
    case!(
        "il-span-width-ignored",
        800,
        r#"<p id=p><span id=s style="width:100px;height:100px">ab</span></p>"#,
        ["s = 0 0 16 16"]
    ),
    case!(
        "il-span-one-line-one-fragment",
        800,
        r#"<p id=p><span id=s>ab cd</span></p>"#,
        ["s.count = 1", "s = 0 0 40 16"]
    ),
    case!(
        "il-span-split-across-lines",
        100,
        r#"<p id=p>aaaa <span id=s style="padding:0 5px">bbbb cccc</span></p>"#,
        [
            "s.count = 2",
            "s = 40 0 _ 16",
            "s#1 = 0 16 37 16",
            "p.line2 = 0 28 32"
        ]
    ),
    case!(
        "il-nested-spans-padding",
        800,
        r#"<p id=p><span id=a style="padding-left:4px"><span id=b style="padding-left:4px">x</span></span></p>"#,
        ["a = 0 0 16 16", "b = 4 0 12 16", "p.line1 = 8 12 8"]
    ),
    case!(
        "il-span-font-size-box",
        800,
        r#"<p id=p>ab<span id=s style="font-size:32px">cd</span></p>"#,
        ["s = 16 0 32 32"]
    ),
    case!(
        "il-span-thai-box",
        800,
        "<p id=p>ab<span id=s>\u{0E01}</span></p>",
        ["s = 16 4 8 16"]
    ),
    // ---- atomic inlines
    case!(
        "il-inline-block",
        800,
        r#"<p id=p>ab<span id=ib style="display:inline-block;width:50px;height:30px"></span>cd</p>"#,
        ["ib = 16 0 50 30", "p.line1 = 0 30 82", "p = 0 0 800 34"]
    ),
    case!(
        "il-inline-block-text-baseline",
        800,
        r#"<p id=p>ab<span id=ib style="display:inline-block;width:50px">x<br>y</span></p>"#,
        [
            "ib = 16 0 50 32",
            "p.line1 = 16 12 8",
            "p.line2 = 0 28 24",
            "p = 0 0 800 32"
        ]
    ),
    case!(
        "il-inline-block-margin",
        800,
        r#"<p id=p>ab<span id=ib style="display:inline-block;width:10px;height:10px;margin:5px"></span></p>"#,
        ["ib = 21 5 10 10", "p = 0 0 800 24"]
    ),
    case!(
        "il-inline-block-clip-baseline",
        800,
        r#"<p id=p>ab<span id=ib style="display:inline-block;width:50px;overflow:hidden">x<br>y</span></p>"#,
        [
            "ib = 16 0 50 32",
            "p = 0 0 800 36",
            "p.lines = 3",
            "p.line2 = 16 28 8",
            "p.line3 = 0 32 16"
        ]
    ),
    case!(
        "il-inline-block-shrink",
        800,
        r#"<p id=p><span id=ib style="display:inline-block">hello world</span></p>"#,
        ["ib = 0 0 88 16"]
    ),
    case!(
        "il-inline-block-shrink-narrow",
        50,
        r#"<p id=p><span id=ib style="display:inline-block">hello world</span></p>"#,
        ["ib = 0 0 50 32"]
    ),
    case!(
        "il-inline-block-wraps-line",
        100,
        r#"<p id=p>aaaaaaaa <span id=ib style="display:inline-block;width:50px;height:10px"></span></p>"#,
        ["ib = 0 18 50 10", "p = 0 0 100 32"]
    ),
    case!(
        "il-inline-block-percent-width",
        800,
        r#"<p id=p><span id=ib style="display:inline-block;width:50%;height:1px"></span></p>"#,
        ["ib = 0 11 400 1"]
    ),
    case!(
        "il-inline-block-padding",
        800,
        r#"<p id=p><span id=ib style="display:inline-block;padding:4px">ab</span></p>"#,
        ["ib = 0 0 24 24", "p.line1 = 4 16 16", "p = 0 0 800 24"]
    ),
    case!(
        "il-inline-block-center",
        800,
        r#"<p id=p style="text-align:center"><span id=ib style="display:inline-block;width:100px;height:10px"></span></p>"#,
        ["ib = 350 2 100 10"]
    ),
    case!(
        "il-img-alt",
        800,
        r#"<p id=p><img id=i alt="hi"></p>"#,
        ["i = 0 0 16 16", "p = 0 0 800 20"]
    ),
    case!(
        "il-img-attr-size",
        800,
        r#"<p id=p><img id=i width=40 height=30 alt="x"></p>"#,
        ["i = 0 0 40 30", "p = 0 0 800 34"]
    ),
    case!(
        "il-img-css-size",
        800,
        r#"<p id=p><img id=i width=40 height=30 style="width:20px;height:20px" alt="x"></p>"#,
        ["i = 0 0 20 20", "p = 0 0 800 24"]
    ),
    case!(
        "il-img-in-text",
        800,
        r#"<p id=p>ab<img id=i width=10 height=10>cd</p>"#,
        ["i = 16 2 10 10", "p.line1 = 0 12 42"]
    ),
    case!(
        "il-img-block",
        800,
        r#"<img id=i width=40 height=30 style="display:block">"#,
        ["i = 0 0 40 30"]
    ),
];
