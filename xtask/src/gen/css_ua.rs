//! Generator `css-ua` (phase-2 design §4, §14).
//!
//! Inputs (all in `crates/resincore-css/data/`):
//! - `properties.txt`: longhands (inherited flag, UA value kind), shorthands, aliases,
//! - `keywords.txt`: every keyword the crate knows,
//! - `colors.txt`: CSS named colors,
//! - `ua.css`: the user-agent stylesheet,
//! - `ua-controls.css`: the UA rules for form controls (phase-3 design §9.1), a separate sheet
//!   that the style engine applies only when `StyleOptions::form_controls` is on.
//!
//! Output: `crates/resincore-css/src/generated.rs` with the property, keyword and color tables
//! and both UA sheets compiled to the crate's flat sheet records (`CompiledSheet`), so that
//! nothing parses CSS for the UA sheets at run time.
//!
//! `ua.css` is compiled by a deliberately small, strict parser: anything outside its subset
//! (type/universal/attribute selectors with an optional `i` flag, `:link`, `:visited`, `:is()`,
//! descendant and child combinators; typed values per property kind; box, border and
//! `overflow` shorthands) is an error, not silently dropped. A test in `resincore-css` parses both
//! sheets with the real parser and checks that both give the same rules.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::{Generated, Output, header};
use crate::Result;

const PROPERTIES: &str = "crates/resincore-css/data/properties.txt";
const KEYWORDS: &str = "crates/resincore-css/data/keywords.txt";
const COLORS: &str = "crates/resincore-css/data/colors.txt";
const UA: &str = "crates/resincore-css/data/ua.css";
const UA_CONTROLS: &str = "crates/resincore-css/data/ua-controls.css";
const TARGET: &str = "crates/resincore-css/src/generated.rs";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Kw,
    Len,
    LenNum,
    Color,
    Family,
    Deco,
    Int,
    Num,
    Pair,
    Ratio,
    Tokens,
}

struct Longhand {
    name: String,
    inherited: bool,
    kind: Kind,
}

struct Tables {
    longhands: Vec<Longhand>,
    shorthands: Vec<(String, Vec<usize>)>,
    aliases: Vec<(String, usize)>,
    keywords: Vec<String>,
    colors: Vec<(String, [u8; 3])>,
}

impl Tables {
    fn longhand(&self, name: &str) -> Option<usize> {
        self.longhands.iter().position(|l| l.name == name)
    }

    fn keyword(&self, name: &str) -> Option<&str> {
        self.keywords
            .iter()
            .find(|k| k.as_str() == name)
            .map(String::as_str)
    }

    fn color(&self, name: &str) -> Option<[u8; 3]> {
        self.colors.iter().find(|(n, _)| n == name).map(|(_, c)| *c)
    }
}

/// Produce the generated files for `css-ua`.
pub fn generate(root: &Path) -> Result<Generated> {
    let read = |p: &str| -> Result<Vec<u8>> {
        std::fs::read(root.join(p)).map_err(|e| format!("{p}: {e}"))
    };
    let props_b = read(PROPERTIES)?;
    let kw_b = read(KEYWORDS)?;
    let colors_b = read(COLORS)?;
    let ua_b = read(UA)?;
    let controls_b = read(UA_CONTROLS)?;
    let text = |p: &str, b: &[u8]| -> Result<String> {
        String::from_utf8(b.to_vec()).map_err(|e| format!("{p}: {e}"))
    };
    let tables = Tables {
        longhands: Vec::new(),
        shorthands: Vec::new(),
        aliases: Vec::new(),
        keywords: parse_keywords(&text(KEYWORDS, &kw_b)?)?,
        colors: parse_colors(&text(COLORS, &colors_b)?)?,
    };
    let tables = parse_properties(&text(PROPERTIES, &props_b)?, tables)?;
    let sheet = compile_ua(&text(UA, &ua_b)?, &tables)?;
    let controls = compile_ua(&text(UA_CONTROLS, &controls_b)?, &tables)?;
    let mut out = header(
        "css-ua",
        &[
            (PROPERTIES, &props_b),
            (KEYWORDS, &kw_b),
            (COLORS, &colors_b),
            (UA, &ua_b),
            (UA_CONTROLS, &controls_b),
        ],
    );
    emit(&mut out, &tables, &sheet, &controls);
    Ok(Generated::Files(vec![Output {
        path: PathBuf::from(TARGET),
        contents: out,
    }]))
}

fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines().enumerate().filter_map(|(n, l)| {
        let l = l.trim_end_matches('\r').trim();
        (!l.is_empty() && !l.starts_with('#')).then_some((n + 1, l))
    })
}

fn parse_keywords(text: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for (n, l) in lines(text) {
        if !l.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') || l.starts_with('-') {
            return Err(format!("{KEYWORDS}:{n}: invalid keyword `{l}`"));
        }
        if out.iter().any(|k| k == l) {
            return Err(format!("{KEYWORDS}:{n}: duplicate keyword `{l}`"));
        }
        out.push(l.to_string());
    }
    let mut camels: Vec<String> = out.iter().map(|k| camel(k)).collect();
    camels.sort();
    camels.dedup();
    if camels.len() != out.len() {
        return Err(format!("{KEYWORDS}: two keywords map to one variant name"));
    }
    Ok(out)
}

fn parse_colors(text: &str) -> Result<Vec<(String, [u8; 3])>> {
    let mut out = Vec::new();
    for (n, l) in lines(text) {
        let f: Vec<&str> = l.split_whitespace().collect();
        let [name, r, g, b] = f.as_slice() else {
            return Err(format!("{COLORS}:{n}: expected `name r g b`"));
        };
        let ch = |s: &str| {
            s.parse::<u8>()
                .map_err(|_| format!("{COLORS}:{n}: bad channel `{s}`"))
        };
        if !name.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err(format!("{COLORS}:{n}: bad name `{name}`"));
        }
        out.push((name.to_string(), [ch(r)?, ch(g)?, ch(b)?]));
    }
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    Ok(out)
}

fn parse_properties(text: &str, mut t: Tables) -> Result<Tables> {
    for (n, l) in lines(text) {
        let f: Vec<&str> = l.split_whitespace().collect();
        match f.as_slice() {
            ["longhand", name, inh, kind] => {
                let inherited = match *inh {
                    "yes" => true,
                    "no" => false,
                    _ => return Err(format!("{PROPERTIES}:{n}: inherited must be yes|no")),
                };
                let kind = match *kind {
                    "kw" => Kind::Kw,
                    "len" => Kind::Len,
                    "lennum" => Kind::LenNum,
                    "color" => Kind::Color,
                    "family" => Kind::Family,
                    "deco" => Kind::Deco,
                    "int" => Kind::Int,
                    "num" => Kind::Num,
                    "pair" => Kind::Pair,
                    "ratio" => Kind::Ratio,
                    "tokens" => Kind::Tokens,
                    k => return Err(format!("{PROPERTIES}:{n}: unknown kind `{k}`")),
                };
                if t.longhand(name).is_some() {
                    return Err(format!("{PROPERTIES}:{n}: duplicate `{name}`"));
                }
                t.longhands.push(Longhand {
                    name: name.to_string(),
                    inherited,
                    kind,
                });
            }
            ["shorthand", name, rest @ ..] if !rest.is_empty() => {
                let mut ids = Vec::new();
                for r in rest {
                    ids.push(t.longhand(r).ok_or_else(|| {
                        format!("{PROPERTIES}:{n}: unknown longhand `{r}` in `{name}`")
                    })?);
                }
                t.shorthands.push((name.to_string(), ids));
            }
            ["alias", name, target] => {
                let id = t
                    .longhand(target)
                    .ok_or_else(|| format!("{PROPERTIES}:{n}: unknown longhand `{target}`"))?;
                t.aliases.push((name.to_string(), id));
            }
            _ => return Err(format!("{PROPERTIES}:{n}: cannot parse `{l}`")),
        }
    }
    if t.longhands.len() > 255 {
        return Err(format!("{PROPERTIES}: too many longhands"));
    }
    Ok(t)
}

/// `inline-block` -> `InlineBlock`.
fn camel(s: &str) -> String {
    let mut out = String::new();
    for part in s.split('-').filter(|p| !p.is_empty()) {
        let mut cs = part.chars();
        if let Some(c) = cs.next() {
            out.push(c.to_ascii_uppercase());
            out.extend(cs);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// ua.css: tokenizer

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Func(String),
    Hash(String),
    Str(String),
    Num(f64),
    Dim(f64, String),
    Pct(f64),
    Delim(char),
    Ws,
}

fn tokenize(src: &str) -> Result<Vec<Tok>> {
    let b: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    let name_char = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    while i < b.len() {
        let c = b[i];
        if c == '/' && b.get(i + 1) == Some(&'*') {
            let mut j = i + 2;
            while j + 1 < b.len() && !(b[j] == '*' && b[j + 1] == '/') {
                j += 1;
            }
            if j + 1 >= b.len() {
                return Err(format!("{UA}: unterminated comment"));
            }
            i = j + 2;
            continue;
        }
        if c.is_whitespace() {
            while i < b.len() && b[i].is_whitespace() {
                i += 1;
            }
            out.push(Tok::Ws);
            continue;
        }
        if c.is_ascii_alphabetic()
            || (c == '-' && b.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic()))
        {
            let s = i;
            while i < b.len() && name_char(b[i]) {
                i += 1;
            }
            let name: String = b[s..i].iter().collect();
            if b.get(i) == Some(&'(') {
                i += 1;
                out.push(Tok::Func(name));
            } else {
                out.push(Tok::Ident(name));
            }
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && b.get(i + 1).is_some_and(|c| c.is_ascii_digit())) {
            let s = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == '.') {
                i += 1;
            }
            let num: String = b[s..i].iter().collect();
            let v: f64 = num
                .parse()
                .map_err(|_| format!("{UA}: bad number `{num}`"))?;
            if b.get(i) == Some(&'%') {
                i += 1;
                out.push(Tok::Pct(v));
            } else if b.get(i).is_some_and(|c| c.is_ascii_alphabetic()) {
                let s = i;
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                out.push(Tok::Dim(
                    v,
                    b[s..i].iter().collect::<String>().to_ascii_lowercase(),
                ));
            } else {
                out.push(Tok::Num(v));
            }
            continue;
        }
        if c == '#' {
            let s = i + 1;
            i += 1;
            while i < b.len() && name_char(b[i]) {
                i += 1;
            }
            out.push(Tok::Hash(b[s..i].iter().collect()));
            continue;
        }
        if c == '"' {
            let s = i + 1;
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' || b[i] == '\n' {
                    return Err(format!(
                        "{UA}: escapes and newlines in strings are not supported"
                    ));
                }
                i += 1;
            }
            if i >= b.len() {
                return Err(format!("{UA}: unterminated string"));
            }
            out.push(Tok::Str(b[s..i].iter().collect()));
            i += 1;
            continue;
        }
        if "{}[]():;,.>*=!".contains(c) {
            out.push(Tok::Delim(c));
            i += 1;
            continue;
        }
        return Err(format!("{UA}: unsupported character `{c}`"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// ua.css: parser

#[derive(Clone, Debug)]
enum SimpleT {
    Universal,
    Type(String),
    Attr(String, Option<String>, bool),
    Link,
    Never,
    Is(Vec<SelT>),
}

#[derive(Clone, Debug)]
struct CompoundT {
    simples: Vec<SimpleT>,
}

/// Compounds left to right and the combinators between them (`' '` or `'>'`).
#[derive(Clone, Debug)]
struct SelT {
    compounds: Vec<CompoundT>,
    combinators: Vec<char>,
}

#[derive(Clone, Debug)]
enum ValueT {
    Wide(&'static str),
    Kw(String),
    Len(f64, String),
    Num(f64),
    Color([u8; 4]),
    Families(Vec<FamilyT>),
    Deco(u8),
    Int(i32),
    Pair(f64, String, f64, String),
}

#[derive(Clone, Debug)]
enum FamilyT {
    Generic(String),
    Named(String),
}

struct RuleT {
    selectors: Vec<SelT>,
    decls: Vec<(usize, bool, ValueT)>,
}

struct P<'a> {
    toks: &'a [Tok],
    i: usize,
}

impl P<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i)
    }

    fn skip_ws(&mut self) {
        while self.peek() == Some(&Tok::Ws) {
            self.i += 1;
        }
    }

    fn expect(&mut self, c: char) -> Result<()> {
        self.skip_ws();
        if self.peek() == Some(&Tok::Delim(c)) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("{UA}: expected `{c}`, found {:?}", self.peek()))
        }
    }
}

const GENERIC_FAMILIES: &[&str] = &[
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "math",
    "emoji",
    "fangsong",
];

const BORDER_STYLES: &[&str] = &[
    "none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset", "outset",
];

fn parse_compound(p: &mut P<'_>) -> Result<CompoundT> {
    let mut simples = Vec::new();
    match p.peek() {
        Some(Tok::Ident(n)) => {
            simples.push(SimpleT::Type(n.to_ascii_lowercase()));
            p.i += 1;
        }
        Some(Tok::Delim('*')) => {
            simples.push(SimpleT::Universal);
            p.i += 1;
        }
        _ => {}
    }
    loop {
        match p.peek() {
            Some(Tok::Delim('[')) => {
                p.i += 1;
                let name = match p.peek() {
                    Some(Tok::Ident(n)) => n.to_ascii_lowercase(),
                    t => return Err(format!("{UA}: expected attribute name, found {t:?}")),
                };
                p.i += 1;
                let value = if p.peek() == Some(&Tok::Delim('=')) {
                    p.i += 1;
                    let v = match p.peek() {
                        Some(Tok::Ident(v)) | Some(Tok::Str(v)) => v.clone(),
                        t => return Err(format!("{UA}: expected attribute value, found {t:?}")),
                    };
                    p.i += 1;
                    Some(v)
                } else {
                    None
                };
                p.skip_ws();
                let ci = match p.peek() {
                    Some(Tok::Ident(f)) if f == "i" && value.is_some() => {
                        p.i += 1;
                        p.skip_ws();
                        true
                    }
                    _ => false,
                };
                if p.peek() != Some(&Tok::Delim(']')) {
                    return Err(format!("{UA}: expected `]`"));
                }
                p.i += 1;
                simples.push(SimpleT::Attr(name, value, ci));
            }
            Some(Tok::Delim(':')) => {
                p.i += 1;
                match p.peek().cloned() {
                    Some(Tok::Ident(n)) if n == "link" => {
                        p.i += 1;
                        simples.push(SimpleT::Link);
                    }
                    Some(Tok::Ident(n)) if n == "visited" => {
                        p.i += 1;
                        simples.push(SimpleT::Never);
                    }
                    Some(Tok::Func(n)) if n == "is" => {
                        p.i += 1;
                        let mut list = Vec::new();
                        loop {
                            p.skip_ws();
                            let c = parse_compound(p)?;
                            list.push(SelT {
                                compounds: vec![c],
                                combinators: Vec::new(),
                            });
                            p.skip_ws();
                            match p.peek() {
                                Some(Tok::Delim(',')) => p.i += 1,
                                Some(Tok::Delim(')')) => {
                                    p.i += 1;
                                    break;
                                }
                                t => return Err(format!("{UA}: bad :is() list at {t:?}")),
                            }
                        }
                        simples.push(SimpleT::Is(list));
                    }
                    t => return Err(format!("{UA}: unsupported pseudo-class {t:?}")),
                }
            }
            _ => break,
        }
    }
    if simples.is_empty() {
        return Err(format!("{UA}: empty compound selector at {:?}", p.peek()));
    }
    Ok(CompoundT { simples })
}

fn parse_selector_list(p: &mut P<'_>) -> Result<Vec<SelT>> {
    let mut list = Vec::new();
    loop {
        p.skip_ws();
        let mut sel = SelT {
            compounds: vec![parse_compound(p)?],
            combinators: Vec::new(),
        };
        loop {
            let had_ws = p.peek() == Some(&Tok::Ws);
            p.skip_ws();
            match p.peek() {
                Some(Tok::Delim(',')) => {
                    p.i += 1;
                    break;
                }
                Some(Tok::Delim('{')) => {
                    list.push(sel);
                    return Ok(list);
                }
                Some(Tok::Delim('>')) => {
                    p.i += 1;
                    p.skip_ws();
                    sel.combinators.push('>');
                    sel.compounds.push(parse_compound(p)?);
                }
                _ if had_ws => {
                    sel.combinators.push(' ');
                    sel.compounds.push(parse_compound(p)?);
                }
                t => return Err(format!("{UA}: unexpected {t:?} in selector")),
            }
        }
        list.push(sel);
    }
}

fn parse_hex(h: &str) -> Result<[u8; 4]> {
    let d: Vec<u8> = h
        .chars()
        .map(|c| c.to_digit(16).map(|v| v as u8))
        .collect::<Option<_>>()
        .ok_or_else(|| format!("{UA}: bad hex color `#{h}`"))?;
    Ok(match d.as_slice() {
        [r, g, b] => [r * 17, g * 17, b * 17, 255],
        [r1, r2, g1, g2, b1, b2] => [r1 * 16 + r2, g1 * 16 + g2, b1 * 16 + b2, 255],
        _ => return Err(format!("{UA}: unsupported hex color `#{h}`")),
    })
}

/// Type one component value for a longhand of `kind`.
fn typed(t: &Tables, kind: Kind, tok: &Tok) -> Result<ValueT> {
    let kw = |n: &str| -> Result<ValueT> {
        t.keyword(n)
            .map(|k| ValueT::Kw(k.to_string()))
            .ok_or_else(|| format!("{UA}: unknown keyword `{n}`"))
    };
    match (kind, tok) {
        (Kind::Kw, Tok::Ident(n)) => kw(n),
        (Kind::Len | Kind::LenNum, Tok::Ident(n)) => kw(n),
        (Kind::Len | Kind::LenNum, Tok::Dim(v, u)) if !unit_variant(u).is_empty() => {
            Ok(ValueT::Len(*v, u.clone()))
        }
        (Kind::Len | Kind::LenNum, Tok::Pct(v)) => Ok(ValueT::Len(*v, "%".into())),
        (Kind::Len, Tok::Num(v)) if *v == 0.0 => Ok(ValueT::Len(0.0, "px".into())),
        (Kind::LenNum, Tok::Num(v)) => Ok(ValueT::Num(*v)),
        (Kind::Int | Kind::Num | Kind::Ratio | Kind::Tokens, Tok::Ident(n)) => kw(n),
        (Kind::Int, Tok::Num(v)) if v.fract() == 0.0 => {
            Ok(ValueT::Int(v.clamp(i32::MIN as f64, i32::MAX as f64) as i32))
        }
        (Kind::Num, Tok::Num(v)) => Ok(ValueT::Num(*v)),
        (Kind::Num, Tok::Pct(v)) => Ok(ValueT::Num(*v / 100.0)),
        (Kind::Color, Tok::Hash(h)) => Ok(ValueT::Color(parse_hex(h)?)),
        (Kind::Color, Tok::Ident(n)) => {
            if n == "transparent" {
                Ok(ValueT::Color([0, 0, 0, 0]))
            } else if n == "currentcolor" {
                kw(n)
            } else {
                let c = t
                    .color(n)
                    .ok_or_else(|| format!("{UA}: unknown color `{n}`"))?;
                Ok(ValueT::Color([c[0], c[1], c[2], 255]))
            }
        }
        (Kind::Deco, Tok::Ident(n)) => Ok(ValueT::Deco(match n.as_str() {
            "none" => 0,
            "underline" => 1,
            "overline" => 2,
            "line-through" => 4,
            "blink" => 8,
            _ => return Err(format!("{UA}: bad text-decoration-line `{n}`")),
        })),
        _ => Err(format!(
            "{UA}: value {tok:?} is not valid for a {kind:?} property"
        )),
    }
}

fn parse_value(t: &Tables, prop: &str, vals: &[Tok], out: &mut Vec<(usize, ValueT)>) -> Result<()> {
    let non_ws: Vec<&Tok> = vals.iter().filter(|t| **t != Tok::Ws).collect();
    if let [Tok::Ident(n)] = non_ws.as_slice() {
        let wide = match n.as_str() {
            "inherit" => Some("Inherit"),
            "initial" => Some("Initial"),
            "unset" => Some("Unset"),
            _ => None,
        };
        if let Some(w) = wide {
            let ids: Vec<usize> = match t.longhand(prop) {
                Some(i) => vec![i],
                None => t
                    .shorthands
                    .iter()
                    .find(|(s, _)| s == prop)
                    .map(|(_, l)| l.clone())
                    .ok_or_else(|| format!("{UA}: unknown property `{prop}`"))?,
            };
            out.extend(ids.into_iter().map(|i| (i, ValueT::Wide(w))));
            return Ok(());
        }
    }
    let alias = t.aliases.iter().find(|(a, _)| a == prop).map(|(_, i)| *i);
    if let Some(i) = t.longhand(prop).or(alias) {
        let lh = &t.longhands[i];
        let v = match lh.kind {
            Kind::Family => {
                let mut fams = Vec::new();
                for part in vals.split(|t| *t == Tok::Delim(',')) {
                    let part: Vec<&Tok> = part.iter().filter(|t| **t != Tok::Ws).collect();
                    match part.as_slice() {
                        [Tok::Ident(n)] if GENERIC_FAMILIES.contains(&n.as_str()) => {
                            fams.push(FamilyT::Generic(n.clone()))
                        }
                        [Tok::Str(s)] => fams.push(FamilyT::Named(s.clone())),
                        _ => return Err(format!("{UA}: unsupported font-family `{part:?}`")),
                    }
                }
                ValueT::Families(fams)
            }
            Kind::Pair => {
                let vs: Vec<&Tok> = vals.iter().filter(|t| **t != Tok::Ws).collect();
                let len = |t: &Tok| -> Result<(f64, String)> {
                    match t {
                        Tok::Dim(v, u) if !unit_variant(u).is_empty() && *v >= 0.0 => {
                            Ok((*v, u.clone()))
                        }
                        Tok::Num(v) if *v == 0.0 => Ok((0.0, "px".into())),
                        t => Err(format!("{UA}: `{prop}` takes lengths, found {t:?}")),
                    }
                };
                match vs.as_slice() {
                    [a] => {
                        let (v, u) = len(a)?;
                        ValueT::Pair(v, u.clone(), v, u)
                    }
                    [a, b] => {
                        let (v1, u1) = len(a)?;
                        let (v2, u2) = len(b)?;
                        ValueT::Pair(v1, u1, v2, u2)
                    }
                    _ => return Err(format!("{UA}: `{prop}` takes one or two lengths")),
                }
            }
            Kind::Deco => {
                let mut flags = 0u8;
                for v in vals.iter().filter(|t| **t != Tok::Ws) {
                    match typed(t, Kind::Deco, v)? {
                        ValueT::Deco(f) => flags |= f,
                        _ => unreachable_value()?,
                    }
                }
                ValueT::Deco(flags)
            }
            kind => {
                let vs: Vec<&Tok> = vals.iter().filter(|t| **t != Tok::Ws).collect();
                let [one] = vs.as_slice() else {
                    return Err(format!("{UA}: `{prop}` takes one value"));
                };
                typed(t, kind, one)?
            }
        };
        out.push((i, v));
        return Ok(());
    }
    let Some((_, longs)) = t.shorthands.iter().find(|(s, _)| s == prop) else {
        return Err(format!("{UA}: unknown property `{prop}`"));
    };
    let vs: Vec<&Tok> = vals.iter().filter(|t| **t != Tok::Ws).collect();
    match prop {
        "margin" | "padding" | "inset" | "border-width" | "border-style" | "border-color" => {
            let kind = t.longhands[longs[0]].kind;
            let typed_vs: Vec<ValueT> = vs
                .iter()
                .map(|v| typed(t, kind, v))
                .collect::<Result<_>>()?;
            let pick: [usize; 4] = match typed_vs.len() {
                1 => [0, 0, 0, 0],
                2 => [0, 1, 0, 1],
                3 => [0, 1, 2, 1],
                4 => [0, 1, 2, 3],
                _ => return Err(format!("{UA}: `{prop}` takes 1 to 4 values")),
            };
            for (k, &lh) in longs.iter().enumerate() {
                out.push((lh, typed_vs[pick[k]].clone()));
            }
        }
        "overflow" => {
            let typed_vs: Vec<ValueT> = vs
                .iter()
                .map(|v| typed(t, Kind::Kw, v))
                .collect::<Result<_>>()?;
            let pick: [usize; 2] = match typed_vs.len() {
                1 => [0, 0],
                2 => [0, 1],
                _ => return Err(format!("{UA}: `{prop}` takes 1 or 2 values")),
            };
            for (k, &lh) in longs.iter().enumerate() {
                out.push((lh, typed_vs[pick[k]].clone()));
            }
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let (mut w, mut s, mut c) = (None, None, None);
            for v in vs {
                match v {
                    Tok::Ident(n) if BORDER_STYLES.contains(&n.as_str()) && s.is_none() => {
                        s = Some(typed(t, Kind::Kw, v)?)
                    }
                    Tok::Ident(n)
                        if ["thin", "medium", "thick"].contains(&n.as_str()) && w.is_none() =>
                    {
                        w = Some(typed(t, Kind::Len, v)?)
                    }
                    Tok::Dim(..) | Tok::Num(_) if w.is_none() => w = Some(typed(t, Kind::Len, v)?),
                    _ if c.is_none() => c = Some(typed(t, Kind::Color, v)?),
                    _ => return Err(format!("{UA}: bad `{prop}` value")),
                }
            }
            let n = if prop == "border" { 4 } else { 1 };
            let init = ValueT::Wide("Initial");
            for (k, &lh) in longs.iter().enumerate() {
                let v = match k / n {
                    0 => w.clone(),
                    1 => s.clone(),
                    _ => c.clone(),
                };
                out.push((lh, v.unwrap_or_else(|| init.clone())));
            }
        }
        _ => {
            return Err(format!(
                "{UA}: shorthand `{prop}` is not supported in ua.css"
            ));
        }
    }
    Ok(())
}

fn unreachable_value() -> Result<()> {
    Err(format!("{UA}: internal error typing a value"))
}

fn parse_decls(p: &mut P<'_>, t: &Tables) -> Result<Vec<(usize, bool, ValueT)>> {
    let mut out = Vec::new();
    loop {
        p.skip_ws();
        match p.peek() {
            Some(Tok::Delim('}')) => {
                p.i += 1;
                return Ok(out);
            }
            Some(Tok::Ident(name)) => {
                let name = name.to_ascii_lowercase();
                p.i += 1;
                p.expect(':')?;
                let start = p.i;
                while !matches!(p.peek(), Some(Tok::Delim(';' | '}' | '!')) | None) {
                    p.i += 1;
                }
                let vals = &p.toks[start..p.i];
                let mut important = false;
                if p.peek() == Some(&Tok::Delim('!')) {
                    p.i += 1;
                    match p.peek() {
                        Some(Tok::Ident(n)) if n == "important" => {
                            p.i += 1;
                            important = true;
                        }
                        _ => return Err(format!("{UA}: bad `!` in `{name}`")),
                    }
                }
                let mut vs = Vec::new();
                parse_value(t, &name, vals, &mut vs)?;
                out.extend(vs.into_iter().map(|(i, v)| (i, important, v)));
                p.skip_ws();
                if p.peek() == Some(&Tok::Delim(';')) {
                    p.i += 1;
                }
            }
            t => return Err(format!("{UA}: unexpected {t:?} in declarations")),
        }
    }
}

fn compile_ua(src: &str, t: &Tables) -> Result<Vec<RuleT>> {
    let toks = tokenize(src)?;
    let mut p = P { toks: &toks, i: 0 };
    let mut rules = Vec::new();
    loop {
        p.skip_ws();
        if p.peek().is_none() {
            return Ok(rules);
        }
        let selectors = parse_selector_list(&mut p)?;
        p.expect('{')?;
        let decls = parse_decls(&mut p, t)?;
        rules.push(RuleT { selectors, decls });
    }
}

// ---------------------------------------------------------------------------------------
// Flattening into the crate's sheet records

#[derive(Default)]
struct Flat {
    strings: String,
    string_ix: HashMap<String, (u32, u32)>,
    rules: Vec<String>,
    selectors: Vec<String>,
    compounds: Vec<String>,
    simples: Vec<String>,
    decls: Vec<String>,
    families: Vec<String>,
}

impl Flat {
    fn s(&mut self, s: &str) -> String {
        let (a, b) = *self.string_ix.entry(s.to_string()).or_insert_with(|| {
            let a = self.strings.len() as u32;
            self.strings.push_str(s);
            (a, self.strings.len() as u32)
        });
        format!("R32::new({a}, {b})")
    }

    /// Emit a selector list contiguously; nested lists go after it. Returns (range, max spec).
    fn list(&mut self, list: &[SelT]) -> (String, u32) {
        let start = self.selectors.len();
        self.selectors.extend(list.iter().map(|_| String::new()));
        let mut max_spec = 0;
        for (k, sel) in list.iter().enumerate() {
            let (rec, spec) = self.selector(sel);
            max_spec = max_spec.max(spec);
            self.selectors[start + k] = rec;
        }
        (
            format!(
                "R32::new({start}, {})",
                self.selectors.len().min(start + list.len())
            ),
            max_spec,
        )
    }

    fn selector(&mut self, sel: &SelT) -> (String, u32) {
        let (mut a, mut b, mut c) = (0u32, 0u32, 0u32);
        // Build compounds right to left.
        let mut built = Vec::new();
        let n = sel.compounds.len();
        for idx in (0..n).rev() {
            let comp = &sel.compounds[idx];
            let mut simples = Vec::new();
            for s in &comp.simples {
                simples.push(match s {
                    SimpleT::Universal => "Simple::Universal".to_string(),
                    SimpleT::Type(n) => {
                        c += 1;
                        format!("Simple::Type({})", self.s(n))
                    }
                    SimpleT::Attr(n, v, ci) => {
                        b += 1;
                        let name = self.s(n);
                        match v {
                            None => format!(
                                "Simple::Attr {{ name: {name}, op: AttrOp::Exists, value: R32::EMPTY, ci: false }}"
                            ),
                            Some(v) => {
                                // The run-time parser lowercases values matched with `i`.
                                let v = if *ci {
                                    self.s(&v.to_ascii_lowercase())
                                } else {
                                    self.s(v)
                                };
                                format!(
                                    "Simple::Attr {{ name: {name}, op: AttrOp::Equals, value: {v}, ci: {ci} }}"
                                )
                            }
                        }
                    }
                    SimpleT::Link => {
                        b += 1;
                        "Simple::Pseudo(PseudoClass::Link)".to_string()
                    }
                    SimpleT::Never => {
                        b += 1;
                        "Simple::Never".to_string()
                    }
                    SimpleT::Is(list) => {
                        // Placeholder; filled after the simples of this compound are reserved.
                        let (r, spec) = self.list(list);
                        a += spec >> 20;
                        b += (spec >> 10) & 1023;
                        c += spec & 1023;
                        format!("Simple::Is({r})")
                    }
                });
            }
            let comb = if idx == 0 {
                "None"
            } else {
                match sel.combinators[idx - 1] {
                    '>' => "Child",
                    _ => "Descendant",
                }
            };
            built.push((simples, comb));
        }
        let cstart = self.compounds.len();
        for (simples, comb) in built {
            let s0 = self.simples.len();
            self.simples.extend(simples);
            let s1 = self.simples.len();
            self.compounds.push(format!(
                "Compound {{ simples: R32::new({s0}, {s1}), combinator: Combinator::{comb} }}"
            ));
        }
        let cend = self.compounds.len();
        let spec = (a.min(1023) << 20) | (b.min(1023) << 10) | c.min(1023);
        (
            format!("Selector {{ compounds: R32::new({cstart}, {cend}), specificity: {spec} }}"),
            spec,
        )
    }
}

fn unit_variant(u: &str) -> &'static str {
    match u {
        "px" => "Px",
        "em" => "Em",
        "rem" => "Rem",
        "ex" => "Ex",
        "ch" => "Ch",
        "vw" => "Vw",
        "vh" => "Vh",
        "vmin" => "Vmin",
        "vmax" => "Vmax",
        "q" => "Q",
        "pt" => "Pt",
        "pc" => "Pc",
        "in" => "In",
        "cm" => "Cm",
        "mm" => "Mm",
        "%" => "Percent",
        _ => "",
    }
}

fn f32_lit(v: f64) -> String {
    let s = format!("{:?}", v as f32);
    if s.contains('.') || s.contains('e') {
        s
    } else {
        format!("{s}.0")
    }
}

fn emit(out: &mut String, t: &Tables, ua: &[RuleT], controls: &[RuleT]) {
    out.push_str(
        "//! Property, keyword and named-color tables and the compiled UA stylesheet\n\
         //! (phase-2 design §4).\n\n",
    );
    out.push_str("#[allow(unused_imports)]\nuse crate::sheet::{\n    AttrOp, Combinator, CompiledSheet, Compound, Decl, Family, PseudoClass, R32, Rule, Selector,\n    Simple, Target, Value, Wide,\n};\nuse crate::values::{Rgba, Unit};\n\n");

    // PropId
    let n = t.longhands.len();
    out.push_str("/// A longhand property of the phase-2 set, in cascade computation order.\n");
    out.push_str("#[rustfmt::skip]\n#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]\n#[repr(u8)]\npub(crate) enum PropId {\n");
    for l in &t.longhands {
        let _ = writeln!(out, "    {},", camel(&l.name));
    }
    out.push_str("}\n\n");
    let _ = writeln!(
        out,
        "/// Number of longhands.\npub(crate) const PROP_COUNT: usize = {n};\n"
    );
    out.push_str("/// Every longhand, in `PropId` order.\n#[rustfmt::skip]\n");
    let _ = writeln!(out, "pub(crate) static ALL_PROPS: [PropId; PROP_COUNT] = [");
    for l in &t.longhands {
        let _ = writeln!(out, "    PropId::{},", camel(&l.name));
    }
    out.push_str("];\n\n");
    out.push_str("/// Longhand names, in `PropId` order.\n#[rustfmt::skip]\n");
    let _ = writeln!(out, "pub(crate) static PROP_NAMES: [&str; PROP_COUNT] = [");
    for l in &t.longhands {
        let _ = writeln!(out, "    \"{}\",", l.name);
    }
    out.push_str("];\n\n");
    out.push_str("/// Whether each longhand is inherited, in `PropId` order.\n#[rustfmt::skip]\n");
    let _ = writeln!(
        out,
        "pub(crate) static PROP_INHERITED: [bool; PROP_COUNT] = ["
    );
    for l in &t.longhands {
        let _ = writeln!(out, "    {},", l.inherited);
    }
    out.push_str("];\n\n");

    // Shorthands
    out.push_str("/// A shorthand property.\n#[rustfmt::skip]\n#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\npub(crate) enum Sh {\n");
    for (s, _) in &t.shorthands {
        let _ = writeln!(out, "    {},", camel(s));
    }
    out.push_str("}\n\n");
    out.push_str("/// The longhands of a shorthand, in `properties.txt` order.\n#[rustfmt::skip]\npub(crate) fn shorthand_longhands(sh: Sh) -> &'static [PropId] {\n    match sh {\n");
    for (s, ls) in &t.shorthands {
        let list: Vec<String> = ls
            .iter()
            .map(|&i| format!("PropId::{}", camel(&t.longhands[i].name)))
            .collect();
        let _ = writeln!(out, "        Sh::{} => &[{}],", camel(s), list.join(", "));
    }
    out.push_str("    }\n}\n\n");

    // Property lookup
    let mut names: BTreeMap<&str, String> = BTreeMap::new();
    for l in &t.longhands {
        names.insert(
            &l.name,
            format!("PropName::Long(PropId::{})", camel(&l.name)),
        );
    }
    for (s, _) in &t.shorthands {
        names.insert(s, format!("PropName::Short(Sh::{})", camel(s)));
    }
    for (a, i) in &t.aliases {
        names.insert(
            a,
            format!("PropName::Long(PropId::{})", camel(&t.longhands[*i].name)),
        );
    }
    out.push_str("/// A property name resolved to a longhand or a shorthand.\n#[derive(Clone, Copy, Debug, PartialEq, Eq)]\npub(crate) enum PropName {\n    /// A longhand (or an alias of one).\n    Long(PropId),\n    /// A shorthand.\n    Short(Sh),\n}\n\n");
    out.push_str("/// Every property name (longhands, shorthands, aliases), sorted by name.\n#[rustfmt::skip]\n");
    let _ = writeln!(
        out,
        "pub(crate) static PROPERTY_LOOKUP: [(&str, PropName); {}] = [",
        names.len()
    );
    for (k, v) in &names {
        let _ = writeln!(out, "    (\"{k}\", {v}),");
    }
    out.push_str("];\n\n");

    // Keywords
    out.push_str("/// A CSS keyword known to the crate.\n#[rustfmt::skip]\n#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]\npub(crate) enum Kw {\n");
    for k in &t.keywords {
        let _ = writeln!(out, "    {},", camel(k));
    }
    out.push_str("}\n\n");
    let mut kws: Vec<&String> = t.keywords.iter().collect();
    kws.sort();
    out.push_str("/// Every keyword, sorted by name.\n#[rustfmt::skip]\n");
    let _ = writeln!(
        out,
        "pub(crate) static KEYWORD_LOOKUP: [(&str, Kw); {}] = [",
        kws.len()
    );
    for k in kws {
        let _ = writeln!(out, "    (\"{k}\", Kw::{}),", camel(k));
    }
    out.push_str("];\n\n");

    // Colors
    out.push_str("/// CSS named colors, sorted by name.\n#[rustfmt::skip]\n");
    let _ = writeln!(
        out,
        "pub(crate) static NAMED_COLORS: [(&str, Rgba); {}] = [",
        t.colors.len()
    );
    for (name, c) in &t.colors {
        let _ = writeln!(
            out,
            "    (\"{name}\", Rgba::new({}, {}, {}, 255)),",
            c[0], c[1], c[2]
        );
    }
    out.push_str("];\n\n");

    emit_sheet(
        out,
        t,
        ua,
        "UA_SHEET",
        "The user-agent stylesheet (`data/ua.css`) as flat sheet records.",
    );
    out.push('\n');
    emit_sheet(
        out,
        t,
        controls,
        "UA_CONTROLS_SHEET",
        "The user-agent rules for form controls (`data/ua-controls.css`) as flat sheet records.",
    );
}

fn emit_sheet(out: &mut String, t: &Tables, rules: &[RuleT], name: &str, doc: &str) {
    let mut f = Flat::default();
    for r in rules {
        let (sel, _) = f.list(&r.selectors);
        let d0 = f.decls.len();
        for (prop, important, v) in &r.decls {
            let value = match v {
                ValueT::Wide(w) => format!("Value::Wide(Wide::{w})"),
                ValueT::Kw(k) => format!("Value::Kw(Kw::{})", camel(k)),
                ValueT::Len(v, u) => {
                    format!("Value::Len({}, Unit::{})", f32_lit(*v), unit_variant(u))
                }
                ValueT::Num(v) => format!("Value::Num({})", f32_lit(*v)),
                ValueT::Color(c) => format!(
                    "Value::Color(Rgba::new({}, {}, {}, {}))",
                    c[0], c[1], c[2], c[3]
                ),
                ValueT::Deco(d) => format!("Value::Deco({d})"),
                ValueT::Int(v) => format!("Value::Int({v})"),
                ValueT::Pair(v1, u1, v2, u2) => format!(
                    "Value::Pair({}, Unit::{}, {}, Unit::{})",
                    f32_lit(*v1),
                    unit_variant(u1),
                    f32_lit(*v2),
                    unit_variant(u2)
                ),
                ValueT::Families(fams) => {
                    let s0 = f.families.len();
                    for fam in fams {
                        let rec = match fam {
                            FamilyT::Generic(g) => format!("Family::Generic(Kw::{})", camel(g)),
                            FamilyT::Named(n) => format!("Family::Named({})", f.s(n)),
                        };
                        f.families.push(rec);
                    }
                    format!("Value::Families(R32::new({s0}, {}))", f.families.len())
                }
            };
            f.decls.push(format!(
                "Decl {{ target: Target::Prop(PropId::{}), important: {important}, value: {value} }}",
                camel(&t.longhands[*prop].name)
            ));
        }
        let d1 = f.decls.len();
        f.rules.push(format!(
            "Rule {{ selectors: {sel}, decls: R32::new({d0}, {d1}), media: R32::EMPTY }}"
        ));
    }
    let _ = write!(
        out,
        "/// {doc}\n#[rustfmt::skip]\npub(crate) static {name}: CompiledSheet = CompiledSheet {{\n"
    );
    let _ = writeln!(
        out,
        "    strings: \"{}\",",
        f.strings.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let mut table = |name: &str, rows: &[String]| {
        let _ = writeln!(out, "    {name}: &[");
        for r in rows {
            let _ = writeln!(out, "        {r},");
        }
        out.push_str("    ],\n");
    };
    table("rules", &f.rules);
    table("selectors", &f.selectors);
    table("compounds", &f.compounds);
    table("simples", &f.simples);
    table("decls", &f.decls);
    table("families", &f.families);
    out.push_str("};\n");
}
