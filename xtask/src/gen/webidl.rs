//! Generator `webidl` (phase-4 design §12.1).
//!
//! Input: the WebIDL subset in `crates/resincore-webapi/idl/*.webidl` (cut from the
//! specifications, only the members the browser implements).
//!
//! Output: `crates/resincore-webapi/src/generated/`: `mod.rs` with the interface ids, the
//! interface table and the dictionaries, and one file per interface or namespace with the
//! glue for each member: the `this` check, the WebIDL argument conversions, the call into the
//! hand-written `crate::impls::<module>` function and the conversion of its result.
//!
//! The parser is deliberately small and strict: anything outside the subset below is an
//! error, never silently dropped.
//!
//! - Definitions: `interface` (single inheritance), `interface mixin` + `includes`,
//!   `namespace`, `dictionary`, `callback` (function), `callback interface`, `typedef`.
//! - Members: `const`, `attribute` (`readonly`), `constructor(...)`, regular operations
//!   (no overloads, no `static`, no `stringifier`).
//! - Arguments: `optional` with a default (`{}`, a number, `true`/`false`, `null`, a
//!   string), and a final variadic `any...`.
//! - Types: `undefined`, `boolean`, `unsigned short`, `long`, `unsigned long`, `double`,
//!   `unrestricted double`, `DOMString`, `USVString`, `any`, `object`, interfaces,
//!   callbacks, dictionaries and typedefs of those, each optionally nullable (`?`).
//! - Extended attributes are parsed and ignored except `[Global]` (members go on the global
//!   object) and our `[Impl=module]` (the module in `src/impls/` for a mixin's members).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::{Generated, Output, header};
use crate::Result;

const IDL_DIR: &str = "crates/resincore-webapi/idl";
const OUT_DIR: &str = "crates/resincore-webapi/src/generated";

pub fn generate(root: &Path) -> Result<Generated> {
    let dir = root.join(IDL_DIR);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".webidl"))
        .collect();
    names.sort();
    let mut sources: Vec<(String, Vec<u8>)> = Vec::new();
    let mut defs = Vec::new();
    for n in &names {
        let bytes = std::fs::read(dir.join(n)).map_err(|e| format!("{n}: {e}"))?;
        let text = String::from_utf8(bytes.clone()).map_err(|_| format!("{n}: not UTF-8"))?;
        let mut p = Parser::new(&text, n)?;
        defs.extend(p.definitions()?);
        sources.push((format!("{IDL_DIR}/{n}"), bytes));
    }
    let model = Model::build(defs)?;
    let srcs: Vec<(&str, &[u8])> = sources
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    let head = header("webidl", &srcs);
    let mut files = vec![Output {
        path: PathBuf::from(format!("{OUT_DIR}/mod.rs")),
        contents: format!("{head}{}", model.emit_mod()?),
    }];
    for iface in &model.order {
        files.push(Output {
            path: PathBuf::from(format!("{OUT_DIR}/{}.rs", snake(iface))),
            contents: format!("{head}{}", model.emit_interface(iface)?),
        });
    }
    Ok(Generated::Files(files))
}

// ------------------------------------------------------------------------------- lexer

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Num(String),
    Str(String),
    Punct(char),
    Ellipsis,
}

fn lex(src: &str, file: &str) -> Result<Vec<(Tok, usize)>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
        } else if c.is_ascii_whitespace() {
            i += 1;
        } else if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i..].starts_with(b"/*") {
            let end = src[i + 2..]
                .find("*/")
                .ok_or(format!("{file}:{line}: unterminated comment"))?;
            line += src[i..i + 2 + end].matches('\n').count();
            i += end + 4;
        } else if b[i..].starts_with(b"...") {
            out.push((Tok::Ellipsis, line));
            i += 3;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push((Tok::Ident(src[s..i].to_string()), line));
        } else if c.is_ascii_digit() || (c == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let s = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                i += 1;
            }
            out.push((Tok::Num(src[s..i].to_string()), line));
        } else if c == b'"' {
            let s = i + 1;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            if i >= b.len() {
                return Err(format!("{file}:{line}: unterminated string"));
            }
            out.push((Tok::Str(src[s..i].to_string()), line));
            i += 1;
        } else if b"{}()[];:,=?<>*".contains(&c) {
            out.push((Tok::Punct(c as char), line));
            i += 1;
        } else {
            return Err(format!(
                "{file}:{line}: unexpected character `{}`",
                c as char
            ));
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------------------- syntax

#[derive(Clone, Debug, PartialEq)]
enum BaseType {
    Undefined,
    Boolean,
    UShort,
    Long,
    ULong,
    Double,
    UnrestrictedDouble,
    DomString,
    Any,
    Object,
    Named(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Type {
    base: BaseType,
    nullable: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Default {
    EmptyDict,
    Num(String),
    Bool(bool),
    Null,
    Str(String),
}

#[derive(Clone, Debug)]
struct Arg {
    ty: Type,
    optional: bool,
    variadic: bool,
    default: Option<Default>,
}

#[derive(Clone, Debug)]
enum Member {
    Const {
        name: String,
        value: String,
    },
    Attribute {
        name: String,
        ty: Type,
        readonly: bool,
    },
    Constructor {
        args: Vec<Arg>,
    },
    Operation {
        name: String,
        ret: Type,
        args: Vec<Arg>,
    },
}

#[derive(Clone, Debug)]
struct DictMember {
    name: String,
    ty: Type,
    default: Option<Default>,
    required: bool,
}

type ExtAttrs = BTreeMap<String, String>;

#[derive(Clone, Debug)]
enum Def {
    Interface {
        name: String,
        parent: Option<String>,
        mixin: bool,
        attrs: ExtAttrs,
        members: Vec<Member>,
    },
    Namespace {
        name: String,
        members: Vec<Member>,
    },
    Dictionary {
        name: String,
        members: Vec<DictMember>,
    },
    CallbackFn(String),
    CallbackInterface(String),
    Typedef(String, Type),
    Includes(String, String),
}

struct Parser {
    toks: Vec<(Tok, usize)>,
    pos: usize,
    file: String,
}

impl Parser {
    fn new(src: &str, file: &str) -> Result<Parser> {
        Ok(Parser {
            toks: lex(src, file)?,
            pos: 0,
            file: file.to_string(),
        })
    }

    fn err(&self, msg: &str) -> String {
        let line = self.toks.get(self.pos).map_or(0, |t| t.1);
        format!("{}:{line}: {msg}", self.file)
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|t| &t.0)
    }

    fn peek_ident(&self, s: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(i)) if i == s)
    }

    fn peek_punct(&self, c: char) -> bool {
        self.peek() == Some(&Tok::Punct(c))
    }

    fn eat_ident(&mut self, s: &str) -> bool {
        let yes = self.peek_ident(s);
        if yes {
            self.pos += 1;
        }
        yes
    }

    fn eat_punct(&mut self, c: char) -> bool {
        let yes = self.peek_punct(c);
        if yes {
            self.pos += 1;
        }
        yes
    }

    fn punct(&mut self, c: char) -> Result<()> {
        if self.eat_punct(c) {
            Ok(())
        } else {
            Err(self.err(&format!("expected `{c}`")))
        }
    }

    fn ident(&mut self) -> Result<String> {
        match self.peek() {
            Some(Tok::Ident(s)) => {
                let s = s.clone();
                self.pos += 1;
                Ok(s)
            }
            _ => Err(self.err("expected an identifier")),
        }
    }

    fn ext_attrs(&mut self) -> Result<ExtAttrs> {
        let mut out = ExtAttrs::new();
        if !self.eat_punct('[') {
            return Ok(out);
        }
        loop {
            let name = self.ident()?;
            let mut value = String::new();
            if self.eat_punct('=') {
                if self.eat_punct('(') {
                    while !self.eat_punct(')') {
                        match self.peek() {
                            Some(Tok::Ident(s)) => value.push_str(s),
                            Some(Tok::Punct(',')) => value.push(','),
                            _ => return Err(self.err("bad extended attribute list")),
                        }
                        self.pos += 1;
                    }
                } else if self.eat_punct('*') {
                    value.push('*');
                } else {
                    value = self.ident()?;
                }
            }
            out.insert(name, value);
            if self.eat_punct(']') {
                return Ok(out);
            }
            self.punct(',')?;
        }
    }

    fn definitions(&mut self) -> Result<Vec<Def>> {
        let mut out = Vec::new();
        while self.peek().is_some() {
            let attrs = self.ext_attrs()?;
            if self.eat_ident("interface") {
                let mixin = self.eat_ident("mixin");
                let name = self.ident()?;
                let parent = if self.eat_punct(':') {
                    Some(self.ident()?)
                } else {
                    None
                };
                let members = self.members(false)?;
                out.push(Def::Interface {
                    name,
                    parent,
                    mixin,
                    attrs,
                    members,
                });
            } else if self.eat_ident("namespace") {
                let name = self.ident()?;
                let members = self.members(true)?;
                out.push(Def::Namespace { name, members });
            } else if self.eat_ident("dictionary") {
                let name = self.ident()?;
                self.punct('{')?;
                let mut members = Vec::new();
                while !self.eat_punct('}') {
                    let required = self.eat_ident("required");
                    let ty = self.ty()?;
                    let name = self.ident()?;
                    let default = if self.eat_punct('=') {
                        Some(self.default()?)
                    } else {
                        None
                    };
                    self.punct(';')?;
                    members.push(DictMember {
                        name,
                        ty,
                        default,
                        required,
                    });
                }
                self.punct(';')?;
                out.push(Def::Dictionary { name, members });
            } else if self.eat_ident("callback") {
                if self.eat_ident("interface") {
                    let name = self.ident()?;
                    self.members(true)?;
                    out.push(Def::CallbackInterface(name));
                } else {
                    let name = self.ident()?;
                    self.punct('=')?;
                    self.ty()?;
                    self.args()?;
                    self.punct(';')?;
                    out.push(Def::CallbackFn(name));
                }
            } else if self.eat_ident("typedef") {
                let ty = self.ty()?;
                let name = self.ident()?;
                self.punct(';')?;
                out.push(Def::Typedef(name, ty));
            } else if self.eat_ident("partial") {
                return Err(self.err("`partial` is outside the subset"));
            } else {
                let a = self.ident()?;
                if !self.eat_ident("includes") {
                    return Err(self.err("expected a definition"));
                }
                let b = self.ident()?;
                self.punct(';')?;
                out.push(Def::Includes(a, b));
            }
        }
        Ok(out)
    }

    fn members(&mut self, ops_only: bool) -> Result<Vec<Member>> {
        self.punct('{')?;
        let mut out = Vec::new();
        while !self.eat_punct('}') {
            self.ext_attrs()?;
            if self.eat_ident("const") {
                self.ty()?;
                let name = self.ident()?;
                self.punct('=')?;
                let value = match self.peek() {
                    // Hexadecimal constants are written out in decimal.
                    Some(Tok::Num(n)) => {
                        match n.strip_prefix("0x").or_else(|| n.strip_prefix("0X")) {
                            Some(h) => u64::from_str_radix(h, 16)
                                .map_err(|_| self.err("bad hexadecimal constant"))?
                                .to_string(),
                            None => n.clone(),
                        }
                    }
                    _ => return Err(self.err("constant value must be a number")),
                };
                self.pos += 1;
                self.punct(';')?;
                out.push(Member::Const { name, value });
            } else if self.peek_ident("readonly") || self.peek_ident("attribute") {
                if ops_only {
                    return Err(self.err("attributes are not allowed here"));
                }
                let readonly = self.eat_ident("readonly");
                if !self.eat_ident("attribute") {
                    return Err(self.err("expected `attribute`"));
                }
                let ty = self.ty()?;
                let name = self.ident()?;
                self.punct(';')?;
                out.push(Member::Attribute { name, ty, readonly });
            } else if self.eat_ident("constructor") {
                let args = self.args()?;
                self.punct(';')?;
                out.push(Member::Constructor { args });
            } else if self.peek_ident("static") || self.peek_ident("stringifier") {
                return Err(self.err("`static`/`stringifier` are outside the subset"));
            } else {
                let ret = self.ty()?;
                let name = self.ident()?;
                let args = self.args()?;
                self.punct(';')?;
                out.push(Member::Operation { name, ret, args });
            }
        }
        self.punct(';')?;
        Ok(out)
    }

    fn args(&mut self) -> Result<Vec<Arg>> {
        self.punct('(')?;
        let mut out = Vec::new();
        if self.eat_punct(')') {
            return Ok(out);
        }
        loop {
            self.ext_attrs()?;
            let optional = self.eat_ident("optional");
            let ty = self.ty()?;
            let variadic = matches!(self.peek(), Some(Tok::Ellipsis));
            if variadic {
                self.pos += 1;
            }
            self.ident()?;
            let default = if self.eat_punct('=') {
                Some(self.default()?)
            } else {
                None
            };
            out.push(Arg {
                ty,
                optional,
                variadic,
                default,
            });
            if self.eat_punct(')') {
                return Ok(out);
            }
            self.punct(',')?;
        }
    }

    fn default(&mut self) -> Result<Default> {
        if self.eat_punct('{') {
            self.punct('}')?;
            return Ok(Default::EmptyDict);
        }
        let d = match self.peek() {
            Some(Tok::Num(n)) => Default::Num(n.clone()),
            Some(Tok::Str(s)) => Default::Str(s.clone()),
            Some(Tok::Ident(i)) if i == "true" => Default::Bool(true),
            Some(Tok::Ident(i)) if i == "false" => Default::Bool(false),
            Some(Tok::Ident(i)) if i == "null" => Default::Null,
            _ => return Err(self.err("unsupported default value")),
        };
        self.pos += 1;
        Ok(d)
    }

    fn ty(&mut self) -> Result<Type> {
        let base = if self.eat_ident("unsigned") {
            match self.ident()?.as_str() {
                "short" => BaseType::UShort,
                "long" => BaseType::ULong,
                _ => return Err(self.err("unsupported unsigned type")),
            }
        } else if self.eat_ident("unrestricted") {
            if !self.eat_ident("double") {
                return Err(self.err("only `unrestricted double` is supported"));
            }
            BaseType::UnrestrictedDouble
        } else {
            match self.ident()?.as_str() {
                "undefined" => BaseType::Undefined,
                "boolean" => BaseType::Boolean,
                "long" => BaseType::Long,
                "double" => BaseType::Double,
                "DOMString" | "USVString" => BaseType::DomString,
                "any" => BaseType::Any,
                "object" => BaseType::Object,
                "short" | "byte" | "octet" | "float" | "bigint" | "sequence" | "record"
                | "Promise" | "ByteString" => {
                    return Err(self.err("type outside the subset"));
                }
                other => BaseType::Named(other.to_string()),
            }
        };
        if self.peek_punct('<') {
            return Err(self.err("generic types are outside the subset"));
        }
        let nullable = self.eat_punct('?');
        Ok(Type { base, nullable })
    }
}

// ------------------------------------------------------------------------------- model

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum IfaceKind {
    Interface,
    Global,
    Namespace,
}

/// How a member receives `this`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ThisKind {
    /// A node wrapper (`NodeId`).
    Node,
    /// A platform object (`ObjRef`).
    Object,
    /// The global object (not passed to the impl).
    Global,
    /// None (namespace members).
    None,
}

struct Iface {
    name: String,
    parent: Option<String>,
    kind: IfaceKind,
    /// Members with the `impls` module that implements them.
    members: Vec<(Member, String)>,
}

struct Model {
    ifaces: BTreeMap<String, Iface>,
    /// Interfaces and namespaces, parents first.
    order: Vec<String>,
    dicts: BTreeMap<String, Vec<DictMember>>,
    callback_fns: BTreeSet<String>,
    callback_ifaces: BTreeSet<String>,
    typedefs: BTreeMap<String, Type>,
}

impl Model {
    fn build(defs: Vec<Def>) -> Result<Model> {
        let mut m = Model {
            ifaces: BTreeMap::new(),
            order: Vec::new(),
            dicts: BTreeMap::new(),
            callback_fns: BTreeSet::new(),
            callback_ifaces: BTreeSet::new(),
            typedefs: BTreeMap::new(),
        };
        let mut mixins: BTreeMap<String, (Vec<Member>, String)> = BTreeMap::new();
        let mut includes = Vec::new();
        for d in defs {
            match d {
                Def::Interface {
                    name,
                    parent,
                    mixin,
                    attrs,
                    members,
                } => {
                    let module = attrs.get("Impl").cloned().unwrap_or_else(|| snake(&name));
                    if mixin {
                        mixins.insert(name, (members, module));
                        continue;
                    }
                    let kind = if attrs.contains_key("Global") {
                        IfaceKind::Global
                    } else {
                        IfaceKind::Interface
                    };
                    let members = members.into_iter().map(|x| (x, module.clone())).collect();
                    let iface = Iface {
                        name: name.clone(),
                        parent,
                        kind,
                        members,
                    };
                    if m.ifaces.insert(name.clone(), iface).is_some() {
                        return Err(format!("interface {name} defined twice"));
                    }
                }
                Def::Namespace { name, members } => {
                    let module = snake(&name);
                    let members = members.into_iter().map(|x| (x, module.clone())).collect();
                    m.ifaces.insert(
                        name.clone(),
                        Iface {
                            name,
                            parent: None,
                            kind: IfaceKind::Namespace,
                            members,
                        },
                    );
                }
                Def::Dictionary { name, mut members } => {
                    members.sort_by(|a, b| a.name.cmp(&b.name));
                    m.dicts.insert(name, members);
                }
                Def::CallbackFn(n) => {
                    m.callback_fns.insert(n);
                }
                Def::CallbackInterface(n) => {
                    m.callback_ifaces.insert(n);
                }
                Def::Typedef(n, t) => {
                    m.typedefs.insert(n, t);
                }
                Def::Includes(a, b) => includes.push((a, b)),
            }
        }
        for (target, mixin) in includes {
            let (members, module) = mixins
                .get(&mixin)
                .ok_or(format!("unknown mixin {mixin}"))?
                .clone();
            let t = m
                .ifaces
                .get_mut(&target)
                .ok_or(format!("unknown interface {target}"))?;
            t.members
                .extend(members.into_iter().map(|x| (x, module.clone())));
        }
        // Parents first, then by name.
        let mut done = BTreeSet::new();
        while done.len() < m.ifaces.len() {
            let before = done.len();
            for (n, i) in &m.ifaces {
                if done.contains(n) {
                    continue;
                }
                match &i.parent {
                    Some(p) if !m.ifaces.contains_key(p) => {
                        return Err(format!("{n}: unknown parent {p}"));
                    }
                    Some(p) if !done.contains(p) => {}
                    _ => {
                        m.order.push(n.clone());
                        done.insert(n.clone());
                    }
                }
            }
            if done.len() == before {
                return Err("inheritance cycle".into());
            }
        }
        // Check names: no overloads, every type known.
        for i in m.ifaces.values() {
            let mut seen = BTreeSet::new();
            for (mem, _) in &i.members {
                let (name, types): (&str, Vec<&Type>) = match mem {
                    Member::Const { name, .. } => (name, vec![]),
                    Member::Attribute { name, ty, .. } => (name, vec![ty]),
                    Member::Constructor { args } => {
                        ("constructor", args.iter().map(|a| &a.ty).collect())
                    }
                    Member::Operation { name, ret, args } => {
                        let mut t: Vec<&Type> = args.iter().map(|a| &a.ty).collect();
                        t.push(ret);
                        (name, t)
                    }
                };
                if !seen.insert(name.to_string()) {
                    return Err(format!(
                        "{}.{name}: overloads are outside the subset",
                        i.name
                    ));
                }
                for t in types {
                    m.resolve(t)?;
                }
            }
        }
        Ok(m)
    }

    fn resolve(&self, t: &Type) -> Result<Type> {
        let mut t = t.clone();
        for _ in 0..8 {
            let BaseType::Named(n) = &t.base else {
                return Ok(t);
            };
            if let Some(td) = self.typedefs.get(n) {
                t = Type {
                    base: td.base.clone(),
                    nullable: t.nullable || td.nullable,
                };
                continue;
            }
            if self.ifaces.contains_key(n)
                || self.dicts.contains_key(n)
                || self.callback_fns.contains(n)
                || self.callback_ifaces.contains(n)
            {
                return Ok(t);
            }
            return Err(format!("unknown type {n}"));
        }
        Err("typedef chain too long".into())
    }

    fn inherits(&self, name: &str, ancestor: &str) -> bool {
        let mut cur = Some(name.to_string());
        while let Some(c) = cur {
            if c == ancestor {
                return true;
            }
            cur = self.ifaces.get(&c).and_then(|i| i.parent.clone());
        }
        false
    }

    fn this_kind(&self, iface: &Iface) -> ThisKind {
        match iface.kind {
            IfaceKind::Namespace => ThisKind::None,
            IfaceKind::Global => ThisKind::Global,
            IfaceKind::Interface if self.inherits(&iface.name, "Node") => ThisKind::Node,
            IfaceKind::Interface => ThisKind::Object,
        }
    }

    /// Rust type and conversion expression (from `v`) of an argument type, not nullable.
    fn arg_conv(&self, t: &Type) -> Result<(String, String)> {
        let t = self.resolve(t)?;
        let base = match &t.base {
            BaseType::Boolean => ("bool".into(), "rt.convert_to_boolean(v)".into()),
            BaseType::UShort => ("u16".into(), "binding::to_u16(rt, v)?".into()),
            BaseType::Long => ("i32".into(), "binding::to_i32(rt, v)?".into()),
            BaseType::ULong => ("u32".into(), "binding::to_u32(rt, v)?".into()),
            BaseType::Double => ("f64".into(), "binding::to_f64(rt, v)?".into()),
            BaseType::UnrestrictedDouble => ("f64".into(), "rt.convert_to_number(v)?".into()),
            BaseType::DomString => ("String".into(), "rt.convert_to_string(v)?".into()),
            BaseType::Any => ("Value".into(), "v".into()),
            BaseType::Object => ("ObjRef".into(), "binding::to_object(rt, v)?".into()),
            BaseType::Undefined => return Err("`undefined` argument".into()),
            BaseType::Named(n) if self.callback_fns.contains(n) => (
                "Value".into(),
                "binding::to_callback_function(rt, v)?".into(),
            ),
            BaseType::Named(n) if self.callback_ifaces.contains(n) => (
                "Value".into(),
                "binding::to_callback_interface(rt, v)?".into(),
            ),
            BaseType::Named(n) if self.dicts.contains_key(n) => (
                format!("super::{n}"),
                format!("super::{n}::from_value(rt, v)?"),
            ),
            BaseType::Named(n) if self.inherits(n, "Node") => (
                "NodeId".into(),
                format!("binding::to_node(rt, v, InterfaceId::{n})?"),
            ),
            BaseType::Named(n) => (
                "ObjRef".into(),
                format!("binding::to_platform_object(rt, v, InterfaceId::{n})?"),
            ),
        };
        Ok(if t.nullable {
            (
                format!("Option<{}>", base.0),
                format!("if v.is_nullish() {{ None }} else {{ Some({}) }}", base.1),
            )
        } else {
            base
        })
    }

    /// Rust type of a return value and the expression turning `r` into a `Value`.
    fn ret_conv(&self, t: &Type) -> Result<(String, String)> {
        let t = self.resolve(t)?;
        let base: (String, String) = match &t.base {
            BaseType::Undefined => return Ok(("()".into(), "Value::UNDEFINED".into())),
            BaseType::Boolean => ("bool".into(), "Value::bool(r)".into()),
            BaseType::UShort => ("u16".into(), "Value::number(f64::from(r))".into()),
            BaseType::Long => ("i32".into(), "Value::number(f64::from(r))".into()),
            BaseType::ULong => ("u32".into(), "Value::number(f64::from(r))".into()),
            BaseType::Double | BaseType::UnrestrictedDouble => {
                ("f64".into(), "Value::number(r)".into())
            }
            BaseType::DomString => ("String".into(), "rt.create_string(&r)".into()),
            BaseType::Any => ("Value".into(), "r".into()),
            BaseType::Named(n) if self.inherits(n, "Node") => {
                ("NodeId".into(), "binding::wrap_node(rt, r)?".into())
            }
            BaseType::Object | BaseType::Named(_) => ("ObjRef".into(), "Value::object(r)".into()),
        };
        Ok(if t.nullable {
            (
                format!("Option<{}>", base.0),
                format!("match r {{ Some(r) => {}, None => Value::NULL }}", base.1),
            )
        } else {
            base
        })
    }

    fn default_expr(&self, t: &Type, d: &Default) -> Result<String> {
        let t = self.resolve(t)?;
        Ok(match (d, &t.base) {
            (Default::EmptyDict, BaseType::Named(n)) if self.dicts.contains_key(n) => {
                format!("super::{n}::default()")
            }
            (Default::Null, _) if t.nullable => "None".into(),
            (Default::Bool(b), BaseType::Boolean) => b.to_string(),
            (Default::Num(n), BaseType::UShort | BaseType::Long | BaseType::ULong) => n.clone(),
            (Default::Num(n), BaseType::Double | BaseType::UnrestrictedDouble) => {
                let x: f64 = n.parse().map_err(|_| format!("bad number {n}"))?;
                format!("{x:?}")
            }
            (Default::Str(s), BaseType::DomString) => format!("String::from({s:?})"),
            _ => return Err(format!("default {d:?} does not fit {t:?}")),
        })
    }

    /// Statements converting `args` into `a0`, `a1`, …; returns the code and the impl's
    /// argument list.
    fn emit_args(&self, args: &[Arg]) -> Result<(String, Vec<String>)> {
        let mut code = String::new();
        let mut names = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let n = format!("a{i}");
            if a.variadic {
                if i + 1 != args.len() || self.resolve(&a.ty)?.base != BaseType::Any {
                    return Err("only a final `any...` is supported".into());
                }
                writeln!(
                    code,
                    "    let {n}: Vec<Value> = call.args.get({i}..).map(<[Value]>::to_vec).unwrap_or_default();"
                )
                .unwrap();
                names.push(n);
                continue;
            }
            let (ty, conv) = self.arg_conv(&a.ty)?;
            writeln!(code, "    let v = call.arg({i});").unwrap();
            if a.optional && self.resolve(&a.ty)?.base == BaseType::Any {
                writeln!(code, "    let {n}: Value = v;").unwrap();
            } else if let (true, Some(d)) = (a.optional, &a.default) {
                let d = self.default_expr(&a.ty, d)?;
                writeln!(
                    code,
                    "    let {n}: {ty} = if v.is_undefined() {{ {d} }} else {{ {conv} }};"
                )
                .unwrap();
            } else if a.optional {
                writeln!(code, "    let {n}: Option<{ty}> = if v.is_undefined() {{ None }} else {{ Some({conv}) }};").unwrap();
            } else {
                writeln!(code, "    let {n}: {ty} = {conv};").unwrap();
            }
            names.push(n);
        }
        Ok((code, names))
    }

    fn emit_mod(&self) -> Result<String> {
        let mut s = String::new();
        s.push_str(
            "//! Generated WebIDL bindings (phase-4 design §12.1): interface ids, the interface\n\
             //! table and the dictionaries. The hand-written code they call is in `crate::impls`.\n\n\
             #![allow(clippy::all, unused_variables, unused_imports, missing_docs)]\n\n\
             use resincore_script::vm::{Exception, ObjRef, Runtime, Value};\n\n\
             use crate::binding::{self, Interface};\n\n",
        );
        for n in &self.order {
            writeln!(s, "pub(crate) mod {};", snake(n)).unwrap();
        }
        s.push_str("\n/// The interfaces and namespaces of the subset (the value is the host-object tag).\n");
        s.push_str("#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]\n#[repr(u32)]\n#[allow(non_camel_case_types)]\npub enum InterfaceId {\n");
        for n in &self.order {
            writeln!(s, "    /// `{n}`\n    {n},").unwrap();
        }
        s.push_str("}\n\nimpl InterfaceId {\n");
        writeln!(
            s,
            "    /// Number of interfaces.\n    pub const COUNT: usize = {};",
            self.order.len()
        )
        .unwrap();
        s.push_str("    /// Every interface, parents first.\n    pub const ALL: [InterfaceId; Self::COUNT] = [\n");
        for n in &self.order {
            writeln!(s, "        InterfaceId::{n},").unwrap();
        }
        s.push_str("    ];\n\n    /// The interface it inherits from.\n    pub fn parent(self) -> Option<InterfaceId> {\n        match self {\n");
        for n in &self.order {
            let p = self.ifaces[n]
                .parent
                .as_ref()
                .map_or("None".to_string(), |p| format!("Some(InterfaceId::{p})"));
            writeln!(s, "            InterfaceId::{n} => {p},").unwrap();
        }
        s.push_str("        }\n    }\n\n    /// The interface with host-object tag `tag`.\n    pub fn from_tag(tag: u32) -> Option<InterfaceId> {\n        Self::ALL.get(tag as usize).copied()\n    }\n\n");
        s.push_str("    /// The binding table of the interface.\n    pub(crate) fn table(self) -> &'static Interface {\n        match self {\n");
        for n in &self.order {
            writeln!(
                s,
                "            InterfaceId::{n} => &{}::INTERFACE,",
                snake(n)
            )
            .unwrap();
        }
        s.push_str("        }\n    }\n}\n");
        for (name, members) in &self.dicts {
            writeln!(
                s,
                "\n/// Dictionary `{name}`.\n#[derive(Clone, Debug)]\npub(crate) struct {name} {{"
            )
            .unwrap();
            let mut fields = Vec::new();
            for m in members {
                let (ty, conv) = self.arg_conv(&m.ty)?;
                let field = snake(&m.name);
                let (fty, default, set) = match (&m.default, m.required) {
                    (Some(d), _) => (ty.clone(), self.default_expr(&m.ty, d)?, conv.clone()),
                    (None, true) => (ty.clone(), String::new(), conv.clone()),
                    (None, false) => (
                        format!("Option<{ty}>"),
                        "None".into(),
                        format!("Some({conv})"),
                    ),
                };
                writeln!(s, "    pub(crate) {field}: {fty},").unwrap();
                fields.push((m.name.clone(), field, default, set, m.required));
            }
            s.push_str("}\n");
            if fields.iter().any(|f| f.4) {
                return Err(format!(
                    "{name}: required dictionary members are outside the subset"
                ));
            }
            writeln!(
                s,
                "\nimpl Default for {name} {{\n    fn default() -> Self {{\n        {name} {{"
            )
            .unwrap();
            for (_, field, default, _, _) in &fields {
                writeln!(s, "            {field}: {default},").unwrap();
            }
            s.push_str("        }\n    }\n}\n");
            writeln!(
                s,
                "\nimpl {name} {{\n    /// Convert a JavaScript value (WebIDL dictionary conversion).\n    pub(crate) fn from_value(rt: &mut Runtime, v: Value) -> Result<Self, Exception> {{\n        let mut d = Self::default();\n        if v.is_nullish() {{\n            return Ok(d);\n        }}\n        let Some(o) = v.as_object() else {{\n            return Err(rt.throw_type_error(\"{name}: not an object\"));\n        }};"
            )
            .unwrap();
            for (js, field, _, set, _) in &fields {
                writeln!(
                    s,
                    "        let v = rt.get_property(o, \"{js}\")?;\n        if !v.is_undefined() {{\n            d.{field} = {set};\n        }}"
                )
                .unwrap();
            }
            s.push_str("        Ok(d)\n    }\n}\n");
        }
        Ok(s)
    }

    fn emit_interface(&self, name: &str) -> Result<String> {
        let iface = &self.ifaces[name];
        let this = self.this_kind(iface);
        let mut s = String::new();
        writeln!(s, "//! Bindings of `{name}`.\n").unwrap();
        s.push_str(
            "#![allow(clippy::all, unused_variables, unused_imports, missing_docs)]\n\n\
             use resincore_dom::NodeId;\n\
             use resincore_script::vm::{Exception, HostCall, ObjRef, Runtime, Value};\n\n\
             use super::InterfaceId;\n\
             use crate::binding::{self, Attribute, Interface, InterfaceKind, Operation};\n\n",
        );
        let (this_stmt, this_arg) = match this {
            ThisKind::Node => (
                format!("    let this = binding::this_node(rt, call, InterfaceId::{name})?;\n"),
                Some("this"),
            ),
            ThisKind::Object => (
                format!(
                    "    let this = binding::this_platform_object(rt, call, InterfaceId::{name})?;\n"
                ),
                Some("this"),
            ),
            ThisKind::Global => ("    binding::this_global(rt, call)?;\n".to_string(), None),
            ThisKind::None => (String::new(), None),
        };
        let call_args = |rest: &[String]| -> String {
            let mut v = vec!["rt".to_string()];
            v.extend(this_arg.map(str::to_string));
            v.extend(rest.iter().cloned());
            v.join(", ")
        };
        let sig = "(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception>";
        let mut consts = Vec::new();
        let mut attrs = Vec::new();
        let mut ops = Vec::new();
        let mut ctor = None;
        for (m, module) in &iface.members {
            let imp = format!("crate::impls::{module}");
            match m {
                Member::Const { name: c, value } => consts.push((c.clone(), value.clone())),
                Member::Attribute {
                    name: a,
                    ty,
                    readonly,
                } => {
                    let f = rust_ident(&snake(a));
                    let (rty, conv) = self.ret_conv(ty)?;
                    writeln!(
                        s,
                        "/// Getter of `{name}.{a}`.\nfn get_{f}{sig} {{\n{this_stmt}    let r: {rty} = {imp}::{f}({})?;\n    Ok({conv})\n}}\n",
                        call_args(&[])
                    )
                    .unwrap();
                    let setter = if *readonly {
                        "None".to_string()
                    } else {
                        let (aty, aconv) = self.arg_conv(ty)?;
                        writeln!(
                            s,
                            "/// Setter of `{name}.{a}`.\nfn set_{f}{sig} {{\n{this_stmt}    let v = call.arg(0);\n    let a0: {aty} = {aconv};\n    {imp}::set_{}({})?;\n    Ok(Value::UNDEFINED)\n}}\n",
                            snake(a),
                            call_args(&["a0".to_string()])
                        )
                        .unwrap();
                        format!("Some(set_{f})")
                    };
                    attrs.push(format!(
                        "    Attribute {{ name: \"{a}\", getter: get_{f}, setter: {setter} }},"
                    ));
                }
                Member::Operation { name: o, ret, args } => {
                    let f = rust_ident(&snake(o));
                    let (code, names) = self.emit_args(args)?;
                    let (rty, conv) = self.ret_conv(ret)?;
                    let list = call_args(&names);
                    writeln!(
                        s,
                        "/// `{name}.{o}()`.\nfn op_{f}{sig} {{\n{this_stmt}{code}    let r: {rty} = {imp}::{f}({list})?;\n    Ok({conv})\n}}\n"
                    )
                    .unwrap();
                    let len = required_len(args);
                    ops.push(format!(
                        "    Operation {{ name: \"{o}\", length: {len}, f: op_{f} }},"
                    ));
                }
                Member::Constructor { args } => {
                    let (code, names) = self.emit_args(args)?;
                    let list = names.join(", ");
                    writeln!(
                        s,
                        "/// `new {name}()`.\nfn construct{sig} {{\n    if call.new_target.is_undefined() {{\n        return Err(rt.throw_type_error(\"Constructor {name} requires 'new'\"));\n    }}\n{code}    let r: ObjRef = {imp}::constructor(rt, call.new_target, {list})?;\n    Ok(Value::object(r))\n}}\n"
                    )
                    .unwrap();
                    ctor = Some(required_len(args));
                }
            }
        }
        let kind = match iface.kind {
            IfaceKind::Interface => "Interface",
            IfaceKind::Global => "Global",
            IfaceKind::Namespace => "Namespace",
        };
        let ctor = ctor.map_or("None".to_string(), |len| {
            format!("Some((construct, {len}))")
        });
        writeln!(
            s,
            "/// The binding table of `{name}`.\npub(crate) static INTERFACE: Interface = Interface {{\n    name: \"{name}\",\n    kind: InterfaceKind::{kind},\n    constructor: {ctor},\n    constants: &["
        )
        .unwrap();
        for (c, v) in consts {
            writeln!(s, "        (\"{c}\", {v}.0),").unwrap();
        }
        s.push_str("    ],\n    attributes: &[\n");
        for a in attrs {
            writeln!(s, "    {a}").unwrap();
        }
        s.push_str("    ],\n    operations: &[\n");
        for o in ops {
            writeln!(s, "    {o}").unwrap();
        }
        s.push_str("    ],\n};\n");
        Ok(s)
    }
}

fn required_len(args: &[Arg]) -> usize {
    args.iter().filter(|a| !a.optional && !a.variadic).count()
}

/// `getElementById` → `get_element_by_id`, `namespaceURI` → `namespace_uri`,
/// `EventTarget` → `event_target`.
fn snake(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, &ch) in c.iter().enumerate() {
        if ch.is_ascii_uppercase() {
            let prev_lower = i > 0 && (c[i - 1].is_ascii_lowercase() || c[i - 1].is_ascii_digit());
            let next_lower = c.get(i + 1).is_some_and(char::is_ascii_lowercase);
            let prev_upper = i > 0 && c[i - 1].is_ascii_uppercase();
            if i > 0 && (prev_lower || (prev_upper && next_lower)) {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// A Rust function name for a snake-cased member (`type` → `type_`).
fn rust_ident(s: &str) -> String {
    const KEYWORDS: &[&str] = &[
        "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn",
        "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
        "return", "self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
        "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final",
        "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "gen",
    ];
    if KEYWORDS.contains(&s) {
        format!("{s}_")
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(src: &str) -> Result<Model> {
        Model::build(Parser::new(src, "t.webidl")?.definitions()?)
    }

    #[test]
    fn snake_case() {
        assert_eq!(snake("getElementById"), "get_element_by_id");
        assert_eq!(snake("namespaceURI"), "namespace_uri");
        assert_eq!(snake("EventTarget"), "event_target");
        assert_eq!(snake("tagName"), "tag_name");
        assert_eq!(rust_ident("type"), "type_");
    }

    #[test]
    fn parses_and_orders_parents_first() {
        let m = model(
            "interface B : A { readonly attribute DOMString x; };\n\
             [Exposed=Window] interface A { undefined f(optional long n = 0, any... rest); };",
        )
        .unwrap();
        assert_eq!(m.order, ["A", "B"]);
        assert!(
            m.emit_interface("A")
                .unwrap()
                .contains("Operation { name: \"f\", length: 0")
        );
    }

    #[test]
    fn rejects_outside_subset() {
        assert!(model("partial interface A {};").is_err());
        assert!(model("interface A { sequence<long> f(); };").is_err());
        assert!(model("interface A { undefined f(); undefined f(long x); };").is_err());
        assert!(model("interface A { Missing f(); };").is_err());
        assert!(model("interface A : A {};").is_err());
    }

    #[test]
    fn mixins_and_typedefs() {
        let m = model(
            "typedef double Stamp;\n[Global=W] interface W {};\n\
             [Impl=timers] interface mixin T { Stamp now(); };\nW includes T;",
        )
        .unwrap();
        let out = m.emit_interface("W").unwrap();
        assert!(out.contains("crate::impls::timers::now(rt)"));
        assert!(out.contains("Value::number(r)"));
        assert!(out.contains("binding::this_global"));
    }
}
