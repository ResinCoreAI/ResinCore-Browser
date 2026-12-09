//! `@media` query lists (Media Queries 4 subset): media types `all`/`screen`/`print`,
//! `not`/`only`, `and`-chains of features, and the features `width`, `height` (plain,
//! `min-`/`max-` and range syntax), `orientation`, `prefers-reduced-motion` and
//! `prefers-color-scheme` (the user's preferences come in [`MediaPrefs`]).
//!
//! Anything else makes that one query `not all` (Media Queries 4 §3.2 error handling); the
//! other queries of the list are still evaluated.

use crate::syntax::{self, BlockKind, Item, Token};
use crate::values::{Unit, lower_into};

/// A comparison in a media feature.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmp {
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
}

/// The dimension a feature tests.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Dim {
    Width,
    Height,
}

/// A colour scheme: the user's `prefers-color-scheme`, or the scheme a page is drawn in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorScheme {
    /// Light (the default).
    #[default]
    Light,
    /// Dark.
    Dark,
}

impl ColorScheme {
    /// `"light"` or `"dark"`.
    pub fn as_str(self) -> &'static str {
        match self {
            ColorScheme::Light => "light",
            ColorScheme::Dark => "dark",
        }
    }

    /// Parses `light` or `dark` (ASCII case-insensitive).
    pub fn parse(s: &str) -> Option<ColorScheme> {
        if s.eq_ignore_ascii_case("light") {
            Some(ColorScheme::Light)
        } else if s.eq_ignore_ascii_case("dark") {
            Some(ColorScheme::Dark)
        } else {
            None
        }
    }
}

/// The user preferences media queries test. The browser reads them from the OS and passes
/// them to the renderer; the default is no reduced motion and a light scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MediaPrefs {
    /// `prefers-reduced-motion: reduce`.
    pub reduced_motion: bool,
    /// `prefers-color-scheme`.
    pub color_scheme: ColorScheme,
}

/// One feature test.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Feature {
    /// `dim cmp px`.
    Range(Dim, Cmp, f64),
    /// `orientation: portrait` (`true`) or `landscape` (`false`).
    Portrait(bool),
    /// `prefers-reduced-motion: reduce` (`true`, also the boolean form) or `no-preference`.
    ReducedMotion(bool),
    /// `prefers-color-scheme: light` or `dark`.
    PrefersScheme(ColorScheme),
    /// A feature whose value is fixed for this browser (`hover`, `pointer`, …).
    Const(bool),
    /// Always false (unknown feature or value).
    False,
}

/// One media query.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MediaQuery {
    negated: bool,
    /// `None` = all; `Some(true)` = screen; `Some(false)` = another type (never matches).
    screen: Option<bool>,
    features: Vec<Feature>,
}

/// A comma-separated media query list. An empty list matches.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct MediaQueryList {
    queries: Vec<MediaQuery>,
}

impl MediaQueryList {
    /// Evaluate for a viewport of `width` × `height` CSS px, with no motion preference.
    #[cfg(test)]
    pub fn matches(&self, width: f64, height: f64) -> bool {
        self.matches_with(width, height, MediaPrefs::default())
    }

    /// Evaluate for a viewport of `width` × `height` CSS px and the user's preferences.
    pub fn matches_with(&self, width: f64, height: f64, prefs: MediaPrefs) -> bool {
        self.queries.is_empty() || self.queries.iter().any(|q| q.matches(width, height, prefs))
    }
}

impl MediaQuery {
    fn not_all() -> Self {
        MediaQuery {
            negated: false,
            screen: Some(false),
            features: Vec::new(),
        }
    }

    fn matches(&self, width: f64, height: f64, prefs: MediaPrefs) -> bool {
        let type_ok = self.screen.unwrap_or(true);
        let feats = self.features.iter().all(|f| match *f {
            Feature::Range(d, c, v) => {
                let x = match d {
                    Dim::Width => width,
                    Dim::Height => height,
                };
                match c {
                    Cmp::Eq => x == v,
                    Cmp::Lt => x < v,
                    Cmp::Le => x <= v,
                    Cmp::Gt => x > v,
                    Cmp::Ge => x >= v,
                }
            }
            Feature::Portrait(p) => (height >= width) == p,
            Feature::ReducedMotion(r) => r == prefs.reduced_motion,
            Feature::PrefersScheme(c) => c == prefs.color_scheme,
            Feature::Const(b) => b,
            Feature::False => false,
        });
        (type_ok && feats) != self.negated
    }
}

/// A length in px for a media feature (`em`/`rem` = 16 px, the initial font size).
fn length_px(it: &Item) -> Option<f64> {
    match it {
        Item::Token(Token::Number(n)) if n.value == 0.0 => Some(0.0),
        Item::Token(Token::Dimension(n, u)) => {
            let f = match Unit::from_name(u)? {
                Unit::Px => 1.0,
                Unit::Em | Unit::Rem => 16.0,
                Unit::Pt => 96.0 / 72.0,
                Unit::Pc => 16.0,
                Unit::In => 96.0,
                Unit::Cm => 96.0 / 2.54,
                Unit::Mm => 96.0 / 25.4,
                Unit::Q => 96.0 / 101.6,
                _ => return None,
            };
            Some(n.value * f)
        }
        _ => None,
    }
}

fn dim_of(name: &str) -> Option<(Dim, Option<Cmp>)> {
    let mut buf = [0u8; 16];
    Some(match lower_into(name, &mut buf)? {
        "width" => (Dim::Width, None),
        "height" => (Dim::Height, None),
        "min-width" => (Dim::Width, Some(Cmp::Ge)),
        "max-width" => (Dim::Width, Some(Cmp::Le)),
        "min-height" => (Dim::Height, Some(Cmp::Ge)),
        "max-height" => (Dim::Height, Some(Cmp::Le)),
        _ => return None,
    })
}

fn flip(c: Cmp) -> Cmp {
    match c {
        Cmp::Lt => Cmp::Gt,
        Cmp::Le => Cmp::Ge,
        Cmp::Gt => Cmp::Lt,
        Cmp::Ge => Cmp::Le,
        Cmp::Eq => Cmp::Eq,
    }
}

/// Parse the contents of one `( … )` feature.
fn feature(items: &[Item], s: usize, e: usize) -> Feature {
    let toks: Vec<usize> = syntax::siblings(items, s, e)
        .filter(|&k| !items[k].is_ws())
        .collect();
    let tok = |k: usize| items.get(k).and_then(Item::token);
    let ident = |k: usize| match tok(k) {
        Some(Token::Ident(n)) => Some(n.as_ref()),
        _ => None,
    };
    // Comparison operator starting at toks[i]: returns (cmp, tokens used).
    let cmp_at = |i: usize| -> Option<(Cmp, usize)> {
        let a = *toks.get(i)?;
        let next_eq = toks
            .get(i + 1)
            .is_some_and(|&b| b == a + 1 && tok(b) == Some(&Token::Delim('=')));
        match tok(a)? {
            Token::Delim('=') => Some((Cmp::Eq, 1)),
            Token::Delim('<') if next_eq => Some((Cmp::Le, 2)),
            Token::Delim('<') => Some((Cmp::Lt, 1)),
            Token::Delim('>') if next_eq => Some((Cmp::Ge, 2)),
            Token::Delim('>') => Some((Cmp::Gt, 1)),
            _ => None,
        }
    };
    let Some(&first) = toks.first() else {
        return Feature::False;
    };
    // `name: value`
    if toks.len() == 3 && tok(toks[1]) == Some(&Token::Colon) {
        let Some(name) = ident(first) else {
            return Feature::False;
        };
        if name.eq_ignore_ascii_case("prefers-reduced-motion") {
            return match ident(toks[2]) {
                Some(v) if v.eq_ignore_ascii_case("reduce") => Feature::ReducedMotion(true),
                Some(v) if v.eq_ignore_ascii_case("no-preference") => Feature::ReducedMotion(false),
                _ => Feature::False,
            };
        }
        if name.eq_ignore_ascii_case("prefers-color-scheme") {
            return match ident(toks[2]).and_then(ColorScheme::parse) {
                Some(c) => Feature::PrefersScheme(c),
                None => Feature::False,
            };
        }
        if name.eq_ignore_ascii_case("orientation") {
            return match ident(toks[2]) {
                Some(v) if v.eq_ignore_ascii_case("portrait") => Feature::Portrait(true),
                Some(v) if v.eq_ignore_ascii_case("landscape") => Feature::Portrait(false),
                _ => Feature::False,
            };
        }
        if let Some(f) = ident(toks[2]).and_then(|v| fixed_feature(name, Some(v))) {
            return f;
        }
        let (Some((d, c)), Some(v)) = (dim_of(name), length_px(&items[toks[2]])) else {
            return Feature::False;
        };
        return Feature::Range(d, c.unwrap_or(Cmp::Eq), v);
    }
    // Boolean context: `(prefers-reduced-motion)` is true unless `no-preference`.
    if toks.len() == 1
        && ident(first).is_some_and(|n| n.eq_ignore_ascii_case("prefers-reduced-motion"))
    {
        return Feature::ReducedMotion(true);
    }
    if toks.len() == 1
        && let Some(f) = ident(first).and_then(|n| fixed_feature(n, None))
    {
        return f;
    }
    // Range syntax: `width >= 600px` or `600px < width`.
    if let Some(name) = ident(first) {
        if let (Some((d, None)), Some((c, used))) = (dim_of(name), cmp_at(1)) {
            if toks.len() == 2 + used {
                if let Some(v) = length_px(&items[toks[1 + used]]) {
                    return Feature::Range(d, c, v);
                }
            }
        }
        return Feature::False;
    }
    if let (Some(v), Some((c, used))) = (length_px(&items[first]), cmp_at(1)) {
        let ni = 1 + used;
        if let Some((d, None)) = toks.get(ni).and_then(|&k| ident(k)).and_then(dim_of) {
            if toks.len() == ni + 1 {
                return Feature::Range(d, flip(c), v);
            }
        }
    }
    Feature::False
}

/// Features whose value is fixed for a desktop browser with a mouse:
/// `prefers-color-scheme` in the boolean form (always true), `hover: hover`, `pointer: fine`, `any-*`, `color`,
/// `scripting: enabled`, `display-mode: browser`, and the "no preference" values of the
/// other user preferences. `value` is `None` in the boolean form `(feature)`.
fn fixed_feature(name: &str, value: Option<&str>) -> Option<Feature> {
    let mut nb = [0u8; 32];
    let mut vb = [0u8; 32];
    let name = lower_into(name, &mut nb)?;
    let value = match value {
        Some(v) => Some(lower_into(v, &mut vb)?),
        None => None,
    };
    let yes: &[&str] = match name {
        "prefers-color-scheme" => &["light", "dark"],
        "hover" | "any-hover" => &["hover"],
        "pointer" | "any-pointer" => &["fine"],
        "scripting" => &["enabled"],
        "display-mode" => &["browser"],
        "prefers-contrast" | "prefers-reduced-transparency" | "prefers-reduced-data" => {
            &["no-preference"]
        }
        "forced-colors" | "inverted-colors" => &["none"],
        "update" => &["fast"],
        "color" | "color-index" | "monochrome" | "grid" => {
            // `(color)` is true; `(monochrome)` and `(grid)` are false.
            return match value {
                None => Some(Feature::Const(matches!(name, "color"))),
                Some(_) => Some(Feature::False),
            };
        }
        _ => return None,
    };
    Some(Feature::Const(match value {
        // Boolean context: true unless the feature's value is its "none" value.
        None => {
            !matches!(name, "prefers-contrast" | "prefers-reduced-transparency")
                && !matches!(
                    name,
                    "prefers-reduced-data" | "forced-colors" | "inverted-colors"
                )
        }
        Some(v) => yes.contains(&v),
    }))
}

/// Whether the media query list `text` (as given to `window.matchMedia`) matches a viewport
/// of `width` × `height` CSS px for a user with preferences `prefs`.
pub fn media_matches(text: &str, width: f64, height: f64, prefs: MediaPrefs) -> bool {
    let (items, _) = syntax::tokenize_items(text, 10_000, 100);
    parse_media_list(&items, 0, items.len()).matches_with(width, height, prefs)
}

/// `true` if the item is a whitespace-free `and` ident.
fn is_word(it: &Item, w: &str) -> bool {
    matches!(it, Item::Token(Token::Ident(n)) if n.eq_ignore_ascii_case(w))
}

/// Parse one query from its non-whitespace sibling indices.
fn query(items: &[Item], toks: &[usize]) -> MediaQuery {
    let mut q = MediaQuery {
        negated: false,
        screen: None,
        features: Vec::new(),
    };
    let mut i = 0;
    let at = |i: usize| toks.get(i).and_then(|&k| items.get(k));
    if let Some(Item::Token(Token::Ident(w))) = at(0) {
        let mut j = 0;
        if w.eq_ignore_ascii_case("not") {
            q.negated = true;
            j = 1;
        } else if w.eq_ignore_ascii_case("only") {
            j = 1;
        }
        match at(j) {
            Some(Item::Token(Token::Ident(t))) => {
                let mut buf = [0u8; 16];
                q.screen = match lower_into(t, &mut buf) {
                    Some("all") => None,
                    Some("screen") => Some(true),
                    Some("print" | "speech" | "tty" | "tv" | "projection" | "handheld")
                    | Some("braille" | "embossed" | "aural") => Some(false),
                    _ => return MediaQuery::not_all(),
                };
                i = j + 1;
                if i < toks.len() {
                    if !at(i).is_some_and(|it| is_word(it, "and")) {
                        return MediaQuery::not_all();
                    }
                    i += 1;
                    if i >= toks.len() {
                        return MediaQuery::not_all();
                    }
                }
            }
            _ if q.negated => {
                // `not (feature)` (Media Queries 4).
                i = 1;
            }
            _ => return MediaQuery::not_all(),
        }
    }
    let mut want_feature = true;
    while i < toks.len() {
        let k = toks[i];
        match items.get(k) {
            Some(Item::Block {
                kind: BlockKind::Paren,
                ..
            }) if want_feature => {
                let (s, e) = syntax::block_contents(items, k);
                q.features.push(feature(items, s, e));
                want_feature = false;
            }
            Some(it) if !want_feature && is_word(it, "and") => want_feature = true,
            _ => return MediaQuery::not_all(),
        }
        i += 1;
    }
    if want_feature && !q.features.is_empty() {
        return MediaQuery::not_all();
    }
    q
}

/// Parse a media query list from the sibling range `start..end` (an `@media` prelude).
pub(crate) fn parse_media_list(items: &[Item], start: usize, end: usize) -> MediaQueryList {
    let mut list = MediaQueryList::default();
    let mut cur: Vec<usize> = Vec::new();
    let mut any = false;
    let sibs: Vec<usize> = syntax::siblings(items, start, end).collect();
    for (n, &k) in sibs.iter().enumerate() {
        let last = n + 1 == sibs.len();
        let is_comma = matches!(items.get(k), Some(Item::Token(Token::Comma)));
        if !is_comma && !items[k].is_ws() {
            cur.push(k);
            any = true;
        }
        if is_comma || last {
            if cur.is_empty() {
                if is_comma {
                    list.queries.push(MediaQuery::not_all());
                }
            } else {
                list.queries.push(query(items, &cur));
            }
            cur.clear();
        }
    }
    if !any && !list.queries.is_empty() {
        // Only commas: every query is `not all`.
        return list;
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(prelude: &str, w: f64) -> bool {
        let (items, _) = syntax::tokenize_items(prelude, 10_000, 10);
        parse_media_list(&items, 0, items.len()).matches(w, 800.0)
    }

    #[test]
    fn media_queries() {
        assert!(eval("", 100.0));
        assert!(eval("screen", 100.0));
        assert!(!eval("print", 100.0));
        assert!(eval("all and (min-width: 600px)", 800.0));
        assert!(!eval("screen and (min-width: 600px)", 500.0));
        assert!(eval("screen and (max-width: 40em)", 640.0));
        assert!(eval("print, (max-width: 700px)", 640.0));
        assert!(eval("not print", 640.0));
        assert!(!eval("not screen", 640.0));
        assert!(eval("(width >= 600px)", 600.0));
        assert!(eval("(400px < width)", 600.0));
        assert!(!eval("(color-gamut: p3)", 600.0));
        assert!(eval("(prefers-color-scheme: light)", 600.0));
        assert!(!eval("(prefers-color-scheme: dark)", 600.0));
        assert!(eval("(hover: hover) and (pointer: fine)", 600.0));
        assert!(!eval("(hover: none)", 600.0));
        assert!(eval("(hover)", 600.0));
        assert!(!eval("(forced-colors)", 600.0));
        assert!(media_matches(
            "(min-width: 500px)",
            600.0,
            400.0,
            MediaPrefs::default()
        ));
        assert!(!eval("screen and", 600.0));
        assert!(eval("only screen and (orientation: landscape)", 1200.0));
    }

    #[test]
    fn color_scheme_follows_the_preference() {
        let dark = MediaPrefs {
            color_scheme: ColorScheme::Dark,
            ..MediaPrefs::default()
        };
        let light = MediaPrefs::default();
        let m = |q: &str, p: MediaPrefs| media_matches(q, 800.0, 600.0, p);
        assert!(m("(prefers-color-scheme: dark)", dark));
        assert!(!m("(prefers-color-scheme: light)", dark));
        assert!(m("(prefers-color-scheme: light)", light));
        assert!(!m("(prefers-color-scheme: dark)", light));
        assert!(m("(PREFERS-COLOR-SCHEME: Dark)", dark));
        assert!(m("not all and (prefers-color-scheme: dark)", light));
        assert!(m(
            "screen and (prefers-color-scheme: dark) and (min-width: 500px)",
            dark
        ));
        assert!(!m(
            "(prefers-color-scheme: dark) and (min-width: 900px)",
            dark
        ));
        // The boolean form is true for both values; unknown values never match.
        assert!(m("(prefers-color-scheme)", dark) && m("(prefers-color-scheme)", light));
        assert!(!m("(prefers-color-scheme: no-preference)", dark));
        assert!(!m("(prefers-color-scheme: purple)", light));
        // The other preferences are independent.
        let both = MediaPrefs {
            reduced_motion: true,
            color_scheme: ColorScheme::Dark,
        };
        assert!(m(
            "(prefers-reduced-motion: reduce) and (prefers-color-scheme: dark)",
            both
        ));
        assert!(!m("(prefers-reduced-motion: reduce)", dark));
        assert_eq!(ColorScheme::parse("DARK"), Some(ColorScheme::Dark));
        assert_eq!(ColorScheme::parse("auto"), None);
        assert_eq!(ColorScheme::Dark.as_str(), "dark");
    }
}
