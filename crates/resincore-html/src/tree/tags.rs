//! Element categories and name tables of the tree construction stage (HTML Standard
//! §13.2.4.2, §13.2.4.3, §13.2.6.3, §13.2.6.5).
//!
//! Every function is a `match` on static atoms: no allocation, no table walk.

use resincore_common::Atom;
use resincore_common::atoms as a;
use resincore_dom::Namespace;

/// The "special" category (§13.2.4.2).
pub(crate) fn is_special(ns: Namespace, name: Atom) -> bool {
    match ns {
        Namespace::Html => matches!(
            name,
            a::ADDRESS
                | a::APPLET
                | a::AREA
                | a::ARTICLE
                | a::ASIDE
                | a::BASE
                | a::BASEFONT
                | a::BGSOUND
                | a::BLOCKQUOTE
                | a::BODY
                | a::BR
                | a::BUTTON
                | a::CAPTION
                | a::CENTER
                | a::COL
                | a::COLGROUP
                | a::DD
                | a::DETAILS
                | a::DIALOG
                | a::DIR
                | a::DIV
                | a::DL
                | a::DT
                | a::EMBED
                | a::FIELDSET
                | a::FIGCAPTION
                | a::FIGURE
                | a::FOOTER
                | a::FORM
                | a::FRAME
                | a::FRAMESET
                | a::H1
                | a::H2
                | a::H3
                | a::H4
                | a::H5
                | a::H6
                | a::HEAD
                | a::HEADER
                | a::HGROUP
                | a::HR
                | a::HTML
                | a::IFRAME
                | a::IMG
                | a::INPUT
                | a::KEYGEN
                | a::LI
                | a::LINK
                | a::LISTING
                | a::MAIN
                | a::MARQUEE
                | a::MENU
                | a::META
                | a::NAV
                | a::NOEMBED
                | a::NOFRAMES
                | a::NOSCRIPT
                | a::OBJECT
                | a::OL
                | a::P
                | a::PARAM
                | a::PLAINTEXT
                | a::PRE
                | a::SCRIPT
                | a::SEARCH
                | a::SECTION
                | a::SELECT
                | a::SOURCE
                | a::STYLE
                | a::SUMMARY
                | a::TABLE
                | a::TBODY
                | a::TD
                | a::TEMPLATE
                | a::TEXTAREA
                | a::TFOOT
                | a::TH
                | a::THEAD
                | a::TITLE
                | a::TR
                | a::TRACK
                | a::UL
                | a::WBR
                | a::XMP
        ),
        Namespace::MathMl => is_mathml_text_ip(name) || name == a::ANNOTATION_XML,
        Namespace::Svg => matches!(name, a::FOREIGN_OBJECT | a::DESC | a::TITLE),
        _ => false,
    }
}

/// MathML text integration points: `mi`, `mo`, `mn`, `ms`, `mtext` (§13.2.6.5 helper).
pub(crate) fn is_mathml_text_ip(name: Atom) -> bool {
    matches!(name, a::MI | a::MO | a::MN | a::MS | a::MTEXT)
}

/// The kinds of "has an element in … scope" (§13.2.4.3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Scope {
    /// "in scope".
    Default,
    /// "in list item scope".
    ListItem,
    /// "in button scope".
    Button,
    /// "in table scope".
    Table,
}

/// Is an element with this namespace and name a boundary of `scope`?
///
/// `select` is a boundary of the default scope (and the scopes built on it), as in the
/// customizable-`select` parsing the vendored html5lib-tests follow: a formatting element
/// outside an open `select` is not in scope, so its end tag inside the `select` is ignored
/// (`webkit02.dat`, `<font><select><option>a</option></font></select>`).
pub(crate) fn is_scope_boundary(scope: Scope, ns: Namespace, name: Atom) -> bool {
    let default = || match ns {
        Namespace::Html => matches!(
            name,
            a::APPLET
                | a::CAPTION
                | a::HTML
                | a::TABLE
                | a::TD
                | a::TH
                | a::MARQUEE
                | a::OBJECT
                | a::SELECT
                | a::TEMPLATE
        ),
        Namespace::MathMl => is_mathml_text_ip(name) || name == a::ANNOTATION_XML,
        Namespace::Svg => matches!(name, a::FOREIGN_OBJECT | a::DESC | a::TITLE),
        _ => false,
    };
    let html = ns == Namespace::Html;
    match scope {
        Scope::Default => default(),
        Scope::ListItem => default() || (html && matches!(name, a::OL | a::UL)),
        Scope::Button => default() || (html && name == a::BUTTON),
        Scope::Table => html && matches!(name, a::HTML | a::TABLE | a::TEMPLATE),
    }
}

/// Elements closed by "generate implied end tags" (§13.2.6.3).
pub(crate) fn has_implied_end_tag(name: Atom) -> bool {
    matches!(
        name,
        a::DD | a::DT | a::LI | a::OPTGROUP | a::OPTION | a::P | a::RB | a::RP | a::RT | a::RTC
    )
}

/// Elements closed by "generate all implied end tags thoroughly" (§13.2.6.3).
pub(crate) fn has_implied_end_tag_thorough(name: Atom) -> bool {
    has_implied_end_tag(name)
        || matches!(
            name,
            a::CAPTION | a::COLGROUP | a::TBODY | a::TD | a::TFOOT | a::TH | a::THEAD | a::TR
        )
}

/// `h1` … `h6`.
pub(crate) fn is_heading(name: Atom) -> bool {
    matches!(name, a::H1 | a::H2 | a::H3 | a::H4 | a::H5 | a::H6)
}

/// Start tags that break out of foreign content (§13.2.6.5), except `font`, which breaks out
/// only with a `color`, `face` or `size` attribute.
pub(crate) fn breaks_out_of_foreign(name: Atom) -> bool {
    matches!(
        name,
        a::B | a::BIG
            | a::BLOCKQUOTE
            | a::BODY
            | a::BR
            | a::CENTER
            | a::CODE
            | a::DD
            | a::DIV
            | a::DL
            | a::DT
            | a::EM
            | a::EMBED
            | a::H1
            | a::H2
            | a::H3
            | a::H4
            | a::H5
            | a::H6
            | a::HEAD
            | a::HR
            | a::I
            | a::IMG
            | a::LI
            | a::LISTING
            | a::MENU
            | a::META
            | a::NOBR
            | a::OL
            | a::P
            | a::PRE
            | a::RUBY
            | a::S
            | a::SMALL
            | a::SPAN
            | a::STRONG
            | a::STRIKE
            | a::SUB
            | a::SUP
            | a::TABLE
            | a::TT
            | a::U
            | a::UL
            | a::VAR
    )
}

/// The SVG tag name fix-ups of "any other start tag" in foreign content (§13.2.6.5): the
/// lowercase atom to the camelCase one. Other names are returned unchanged.
pub(crate) fn adjust_svg_tag_name(name: Atom) -> Atom {
    match name {
        a::ALTGLYPH => a::ALT_GLYPH,
        a::ALTGLYPHDEF => a::ALT_GLYPH_DEF,
        a::ALTGLYPHITEM => a::ALT_GLYPH_ITEM,
        a::ANIMATECOLOR => a::ANIMATE_COLOR,
        a::ANIMATEMOTION => a::ANIMATE_MOTION,
        a::ANIMATETRANSFORM => a::ANIMATE_TRANSFORM,
        a::CLIPPATH => a::CLIP_PATH,
        a::FEBLEND => a::FE_BLEND,
        a::FECOLORMATRIX => a::FE_COLOR_MATRIX,
        a::FECOMPONENTTRANSFER => a::FE_COMPONENT_TRANSFER,
        a::FECOMPOSITE => a::FE_COMPOSITE,
        a::FECONVOLVEMATRIX => a::FE_CONVOLVE_MATRIX,
        a::FEDIFFUSELIGHTING => a::FE_DIFFUSE_LIGHTING,
        a::FEDISPLACEMENTMAP => a::FE_DISPLACEMENT_MAP,
        a::FEDISTANTLIGHT => a::FE_DISTANT_LIGHT,
        a::FEDROPSHADOW => a::FE_DROP_SHADOW,
        a::FEFLOOD => a::FE_FLOOD,
        a::FEFUNCA => a::FE_FUNC_A,
        a::FEFUNCB => a::FE_FUNC_B,
        a::FEFUNCG => a::FE_FUNC_G,
        a::FEFUNCR => a::FE_FUNC_R,
        a::FEGAUSSIANBLUR => a::FE_GAUSSIAN_BLUR,
        a::FEIMAGE => a::FE_IMAGE,
        a::FEMERGE => a::FE_MERGE,
        a::FEMERGENODE => a::FE_MERGE_NODE,
        a::FEMORPHOLOGY => a::FE_MORPHOLOGY,
        a::FEOFFSET => a::FE_OFFSET,
        a::FEPOINTLIGHT => a::FE_POINT_LIGHT,
        a::FESPECULARLIGHTING => a::FE_SPECULAR_LIGHTING,
        a::FESPOTLIGHT => a::FE_SPOT_LIGHT,
        a::FETILE => a::FE_TILE,
        a::FETURBULENCE => a::FE_TURBULENCE,
        a::FOREIGNOBJECT => a::FOREIGN_OBJECT,
        a::GLYPHREF => a::GLYPH_REF,
        a::LINEARGRADIENT => a::LINEAR_GRADIENT,
        a::RADIALGRADIENT => a::RADIAL_GRADIENT,
        a::TEXTPATH => a::TEXT_PATH,
        other => other,
    }
}

/// "Adjust SVG attributes" (§13.2.6.3): the lowercase attribute name to the camelCase atom.
pub(crate) fn adjust_svg_attr(name: &str) -> Option<Atom> {
    Some(match name {
        "attributename" => a::ATTRIBUTE_NAME,
        "attributetype" => a::ATTRIBUTE_TYPE,
        "basefrequency" => a::BASE_FREQUENCY,
        "baseprofile" => a::BASE_PROFILE,
        "calcmode" => a::CALC_MODE,
        "clippathunits" => a::CLIP_PATH_UNITS,
        "diffuseconstant" => a::DIFFUSE_CONSTANT,
        "edgemode" => a::EDGE_MODE,
        "filterunits" => a::FILTER_UNITS,
        "glyphref" => a::GLYPH_REF,
        "gradienttransform" => a::GRADIENT_TRANSFORM,
        "gradientunits" => a::GRADIENT_UNITS,
        "kernelmatrix" => a::KERNEL_MATRIX,
        "kernelunitlength" => a::KERNEL_UNIT_LENGTH,
        "keypoints" => a::KEY_POINTS,
        "keysplines" => a::KEY_SPLINES,
        "keytimes" => a::KEY_TIMES,
        "lengthadjust" => a::LENGTH_ADJUST,
        "limitingconeangle" => a::LIMITING_CONE_ANGLE,
        "markerheight" => a::MARKER_HEIGHT,
        "markerunits" => a::MARKER_UNITS,
        "markerwidth" => a::MARKER_WIDTH,
        "maskcontentunits" => a::MASK_CONTENT_UNITS,
        "maskunits" => a::MASK_UNITS,
        "numoctaves" => a::NUM_OCTAVES,
        "pathlength" => a::PATH_LENGTH,
        "patterncontentunits" => a::PATTERN_CONTENT_UNITS,
        "patterntransform" => a::PATTERN_TRANSFORM,
        "patternunits" => a::PATTERN_UNITS,
        "pointsatx" => a::POINTS_AT_X,
        "pointsaty" => a::POINTS_AT_Y,
        "pointsatz" => a::POINTS_AT_Z,
        "preservealpha" => a::PRESERVE_ALPHA,
        "preserveaspectratio" => a::PRESERVE_ASPECT_RATIO,
        "primitiveunits" => a::PRIMITIVE_UNITS,
        "refx" => a::REF_X,
        "refy" => a::REF_Y,
        "repeatcount" => a::REPEAT_COUNT,
        "repeatdur" => a::REPEAT_DUR,
        "requiredextensions" => a::REQUIRED_EXTENSIONS,
        "requiredfeatures" => a::REQUIRED_FEATURES,
        "specularconstant" => a::SPECULAR_CONSTANT,
        "specularexponent" => a::SPECULAR_EXPONENT,
        "spreadmethod" => a::SPREAD_METHOD,
        "startoffset" => a::START_OFFSET,
        "stddeviation" => a::STD_DEVIATION,
        "stitchtiles" => a::STITCH_TILES,
        "surfacescale" => a::SURFACE_SCALE,
        "systemlanguage" => a::SYSTEM_LANGUAGE,
        "tablevalues" => a::TABLE_VALUES,
        "targetx" => a::TARGET_X,
        "targety" => a::TARGET_Y,
        "textlength" => a::TEXT_LENGTH,
        "viewbox" => a::VIEW_BOX,
        "viewtarget" => a::VIEW_TARGET,
        "xchannelselector" => a::X_CHANNEL_SELECTOR,
        "ychannelselector" => a::Y_CHANNEL_SELECTOR,
        "zoomandpan" => a::ZOOM_AND_PAN,
        _ => return None,
    })
}

/// "Adjust foreign attributes" (§13.2.6.3): token name to namespace and local name.
pub(crate) fn adjust_foreign_attr(name: &str) -> Option<(Namespace, Atom)> {
    Some(match name {
        "xlink:actuate" => (Namespace::XLink, a::ACTUATE),
        "xlink:arcrole" => (Namespace::XLink, a::ARCROLE),
        "xlink:href" => (Namespace::XLink, a::HREF),
        "xlink:role" => (Namespace::XLink, a::ROLE),
        "xlink:show" => (Namespace::XLink, a::SHOW),
        "xlink:title" => (Namespace::XLink, a::TITLE),
        "xlink:type" => (Namespace::XLink, a::TYPE),
        "xml:lang" => (Namespace::Xml, a::LANG),
        "xml:space" => (Namespace::Xml, a::SPACE),
        "xmlns" => (Namespace::XmlNs, a::XMLNS),
        "xmlns:xlink" => (Namespace::XmlNs, a::XLINK),
        _ => return None,
    })
}

/// ASCII whitespace as the tree builder sees it: tab, LF, FF, CR, space.
pub(crate) fn is_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

/// Split `s` into its leading whitespace and the rest.
pub(crate) fn split_ws(s: &str) -> (&str, &str) {
    let n = s.bytes().take_while(|&b| is_ws(b)).count();
    // Whitespace is ASCII, so `n` is a character boundary.
    (s.get(..n).unwrap_or(""), s.get(n..).unwrap_or(""))
}

/// Does `s` consist of whitespace only?
pub(crate) fn all_ws(s: &str) -> bool {
    s.bytes().all(is_ws)
}
