//! Static atoms: every line of `data/atoms.txt` round-trips (phase-1 design §4.1, §14.3 A).

use resincore_common::atom::STATIC_ATOM_COUNT;
use resincore_common::{Atom, AtomTable, atoms};

/// The string of every entry of `atoms.txt`.
fn entries() -> Vec<String> {
    let path = resincore_testutil::data_path("crates/resincore-common/data/atoms.txt");
    let text = std::fs::read_to_string(&path).expect("atoms.txt");
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .collect()
}

#[test]
fn every_line_round_trips() {
    let entries = entries();
    assert_eq!(
        entries.len() + 1,
        STATIC_ATOM_COUNT,
        "atoms.txt and generated.rs disagree (run `cargo xtask gen atoms`)"
    );
    let mut table = AtomTable::new();
    let mut seen = std::collections::HashSet::new();
    for s in &entries {
        let a = Atom::from_static_str(s).unwrap_or_else(|| panic!("`{s}` is not static"));
        assert!(a.is_static());
        assert_eq!(a.as_static_str(), Some(s.as_str()));
        assert!(seen.insert(a), "`{s}` shares an atom");
        assert_eq!(table.intern(s), Ok(a));
        assert_eq!(table.get(s), Some(a));
        assert_eq!(table.resolve(a), s);
    }
    assert_eq!(table.dynamic_len(), 0);
    assert_eq!(table.heap_bytes(), 0);
}

#[test]
fn near_misses_are_not_static() {
    for s in [
        "DIV",
        "Div",
        "foreignobjecT",
        "divv",
        "di",
        "x-unknown",
        " div",
        "div\0",
    ] {
        assert_eq!(Atom::from_static_str(s), None, "{s:?}");
    }
}

#[test]
fn constants_match_strings() {
    let cases = [
        (atoms::DIV, "div"),
        (atoms::A, "a"),
        (atoms::HREF, "href"),
        (atoms::TEMPLATE, "template"),
        (atoms::SVG, "svg"),
        (atoms::MATH, "math"),
        (atoms::ANNOTATION_XML, "annotation-xml"),
        (atoms::FOREIGNOBJECT, "foreignobject"),
        (atoms::FOREIGN_OBJECT, "foreignObject"),
        (atoms::DEFINITIONURL, "definitionurl"),
        (atoms::DEFINITION_URL, "definitionURL"),
        (atoms::VIEWBOX, "viewbox"),
        (atoms::VIEW_BOX, "viewBox"),
        (atoms::XLINK_HREF, "xlink:href"),
        (atoms::XMLNS_XLINK, "xmlns:xlink"),
        (atoms::ACCEPT_CHARSET, "accept-charset"),
        (atoms::HTTP_EQUIV, "http-equiv"),
        (atoms::CLIP_PATH, "clipPath"),
        (atoms::CLIP_PATH_ATTR, "clip-path"),
        (atoms::H1, "h1"),
        (atoms::XMP, "xmp"),
        (atoms::SELECTEDCONTENT, "selectedcontent"),
    ];
    for (a, s) in cases {
        assert_eq!(a.as_static_str(), Some(s));
        assert_eq!(Atom::from_static_str(s), Some(a));
    }
    // Usable as patterns.
    let kind = |a: Atom| match a {
        atoms::DIV | atoms::P => "block",
        atoms::SPAN => "inline",
        _ => "other",
    };
    assert_eq!(kind(Atom::from_static_str("p").unwrap()), "block");
    assert_eq!(kind(atoms::SPAN), "inline");
    assert_eq!(kind(atoms::TABLE), "other");
}

#[test]
fn every_tree_builder_adjustment_is_present() {
    // HTML Standard 13.2.6.5: "adjust SVG tag names", "adjust SVG attributes",
    // "adjust MathML attributes" and "adjust foreign attributes".
    let svg_tags = [
        "altGlyph",
        "altGlyphDef",
        "altGlyphItem",
        "animateColor",
        "animateMotion",
        "animateTransform",
        "clipPath",
        "feBlend",
        "feColorMatrix",
        "feComponentTransfer",
        "feComposite",
        "feConvolveMatrix",
        "feDiffuseLighting",
        "feDisplacementMap",
        "feDistantLight",
        "feDropShadow",
        "feFlood",
        "feFuncA",
        "feFuncB",
        "feFuncG",
        "feFuncR",
        "feGaussianBlur",
        "feImage",
        "feMerge",
        "feMergeNode",
        "feMorphology",
        "feOffset",
        "fePointLight",
        "feSpecularLighting",
        "feSpotLight",
        "feTile",
        "feTurbulence",
        "foreignObject",
        "glyphRef",
        "linearGradient",
        "radialGradient",
        "textPath",
    ];
    let svg_attrs = [
        "attributeName",
        "attributeType",
        "baseFrequency",
        "baseProfile",
        "calcMode",
        "clipPathUnits",
        "diffuseConstant",
        "edgeMode",
        "filterUnits",
        "glyphRef",
        "gradientTransform",
        "gradientUnits",
        "kernelMatrix",
        "kernelUnitLength",
        "keyPoints",
        "keySplines",
        "keyTimes",
        "lengthAdjust",
        "limitingConeAngle",
        "markerHeight",
        "markerUnits",
        "markerWidth",
        "maskContentUnits",
        "maskUnits",
        "numOctaves",
        "pathLength",
        "patternContentUnits",
        "patternTransform",
        "patternUnits",
        "pointsAtX",
        "pointsAtY",
        "pointsAtZ",
        "preserveAlpha",
        "preserveAspectRatio",
        "primitiveUnits",
        "refX",
        "refY",
        "repeatCount",
        "repeatDur",
        "requiredExtensions",
        "requiredFeatures",
        "specularConstant",
        "specularExponent",
        "spreadMethod",
        "startOffset",
        "stdDeviation",
        "stitchTiles",
        "surfaceScale",
        "systemLanguage",
        "tableValues",
        "targetX",
        "targetY",
        "textLength",
        "viewBox",
        "viewTarget",
        "xChannelSelector",
        "yChannelSelector",
        "zoomAndPan",
    ];
    for s in svg_tags.iter().chain(&svg_attrs).chain(&["definitionURL"]) {
        assert!(Atom::from_static_str(s).is_some(), "{s}");
        let lower = s.to_ascii_lowercase();
        assert!(Atom::from_static_str(&lower).is_some(), "{lower}");
    }
    for s in [
        "xlink:actuate",
        "xlink:arcrole",
        "xlink:href",
        "xlink:role",
        "xlink:show",
        "xlink:title",
        "xlink:type",
        "xml:lang",
        "xml:space",
        "xmlns",
        "xmlns:xlink",
        "xlink",
        "xml",
        "actuate",
        "arcrole",
        "href",
        "role",
        "show",
        "title",
        "type",
        "lang",
        "space",
    ] {
        assert!(Atom::from_static_str(s).is_some(), "{s}");
    }
}
