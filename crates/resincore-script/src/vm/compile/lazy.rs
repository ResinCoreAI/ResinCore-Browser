//! Lazy compilation of function bodies (phase-4 design §5.3, WP-VM2).
//!
//! The whole script is parsed once (every early error is reported then) and analysed once;
//! the top-level code is emitted, while each nested function becomes a stub [`Code`] that has
//! everything needed to create a closure (name, length, kind, flavor, strictness, eval
//! context, source span) but no bytecode, and a [`LazyFn`]. The tree and the analysis are
//! dropped right after that pass. What stays is the source text (kept anyway for
//! `Function.prototype.toString`) and a compact [`ScopeTable`]: per scope of the script, its
//! kind, parent, function and environment, and only the bindings that live in environment
//! slots (a nested function can reach no other binding); per function, its span, flags,
//! own scopes and the facts its nested functions decide.
//!
//! The first call re-parses just the function's text, skipping the bodies of the functions
//! nested in it (they stay stubs), so each body is parsed once by the whole-script pass and
//! once more by its own first call. The re-analysis resolves names against the enclosing
//! scopes from the table and takes the storage of its own scopes from the table (nested code
//! decides which bindings are captured), so it emits exactly what eager compilation emits.
//! The stub is replaced in place, so every closure of it sees the bytecode.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::scope::{
    self, Analysis, BKind, BName, Binding, Fixed, FixedScope, FuncId, FuncInfo, SKind, Scope,
    ScopeId,
};
use super::{Fs, Unit};
use crate::ast::{Ast, FnFlags, NodeId, NodeKind};
use crate::parser::{FnSyntax, SkipFn};
use crate::vm::bytecode::{CodeKind, NONE};
use crate::vm::runtime::Runtime;
use crate::vm::value::CodeRef;

/// Table name index of `this`, `new.target` and `*default*` pseudo-bindings.
const N_THIS: u32 = u32::MAX;
const N_NEW_TARGET: u32 = u32::MAX - 1;
const N_DEFAULT: u32 = u32::MAX - 2;

#[derive(Clone, Copy)]
struct TScope {
    kind: SKind,
    parent: u32,
    func: u32,
    has_env: bool,
    /// Range of the scope's slot bindings in [`ScopeTable::bindings`], sorted by name.
    first: u32,
    len: u32,
}

#[derive(Clone, Copy)]
struct TBinding {
    name: u32,
    kind: BKind,
    slot: u16,
    args_init: bool,
}

struct TFunc {
    /// Its function scope.
    scope: u32,
    /// Range of its own scopes (creation order) in [`ScopeTable::own`].
    own_first: u32,
    own_len: u32,
    arrow: bool,
    strict: bool,
    sloppy_eval: bool,
    tainted: bool,
    uses_args: bool,
    mapped_args: bool,
    /// A derived class constructor (`this` starts uninitialised).
    derived: Cell<bool>,
}

/// The scope information lazily compiled functions of one script are analysed with,
/// indexed by the whole-script analysis's scope and function ids.
pub(crate) struct ScopeTable {
    names: Box<[Box<str>]>,
    /// Indices of `names` in text order (lookup by text).
    names_sorted: Box<[u32]>,
    scopes: Box<[TScope]>,
    bindings: Box<[TBinding]>,
    funcs: Box<[TFunc]>,
    own: Box<[u32]>,
    /// Every function node by start offset (re-parses skip their bodies), and its id.
    spans: Box<[SkipFn]>,
    span_funcs: Box<[u32]>,
}

impl ScopeTable {
    fn build(ast: &Ast, an: &Analysis) -> ScopeTable {
        let mut names: Vec<Box<str>> = Vec::new();
        let mut name_ids: HashMap<crate::ast::Name, u32> = HashMap::new();
        let mut bindings = Vec::new();
        let mut scopes = Vec::with_capacity(an.scopes.len());
        let mut own: Vec<Vec<u32>> = (0..an.funcs.len()).map(|_| Vec::new()).collect();
        for (id, s) in an.scopes.iter().enumerate() {
            let first = bindings.len() as u32;
            for b in s.bindings.iter().filter(|b| b.captured) {
                let name = match b.name {
                    BName::Id(n) => *name_ids.entry(n).or_insert_with(|| {
                        names.push(ast.name(n).into());
                        names.len() as u32 - 1
                    }),
                    BName::This => N_THIS,
                    BName::NewTarget => N_NEW_TARGET,
                    BName::Default => N_DEFAULT,
                };
                bindings.push(TBinding {
                    name,
                    kind: b.kind,
                    slot: b.slot,
                    args_init: b.args_init,
                });
            }
            if let Some(list) = bindings.get_mut(first as usize..) {
                list.sort_unstable_by_key(|b: &TBinding| b.name);
            }
            scopes.push(TScope {
                kind: s.kind,
                parent: s.parent.unwrap_or(NONE),
                func: s.func,
                has_env: s.has_env,
                first,
                len: bindings.len() as u32 - first,
            });
            if let Some(o) = own.get_mut(s.func as usize) {
                o.push(id as u32);
            }
        }
        let mut own_flat = Vec::with_capacity(an.scopes.len());
        let mut funcs = Vec::with_capacity(an.funcs.len());
        let mut spans = Vec::with_capacity(an.funcs.len());
        for (i, f) in an.funcs.iter().enumerate() {
            let list = own.get(i).map_or(&[][..], Vec::as_slice);
            funcs.push(TFunc {
                scope: f.scope,
                own_first: own_flat.len() as u32,
                own_len: list.len() as u32,
                arrow: f.arrow,
                strict: f.strict,
                sloppy_eval: f.sloppy_eval,
                tainted: f.tainted,
                uses_args: f.uses_args,
                mapped_args: f.mapped_args,
                derived: Cell::new(false),
            });
            own_flat.extend_from_slice(list);
            if let Some(n) = f.node {
                let node = ast.node(n);
                if let NodeKind::Function(func) = node.kind {
                    spans.push((
                        SkipFn {
                            start: node.span.start,
                            end: node.span.end,
                            flags: func.flags.0,
                        },
                        i as u32,
                    ));
                }
            }
        }
        spans.sort_by_key(|(s, _)| s.start);
        let (spans, span_funcs): (Vec<SkipFn>, Vec<u32>) = spans.into_iter().unzip();
        let mut names_sorted: Vec<u32> = (0..names.len() as u32).collect();
        names_sorted.sort_by(|&a, &b| names.get(a as usize).cmp(&names.get(b as usize)));
        ScopeTable {
            names_sorted: names_sorted.into_boxed_slice(),
            names: names.into_boxed_slice(),
            scopes: scopes.into_boxed_slice(),
            bindings: bindings.into_boxed_slice(),
            funcs: funcs.into_boxed_slice(),
            own: own_flat.into_boxed_slice(),
            spans: spans.into_boxed_slice(),
            span_funcs: span_funcs.into_boxed_slice(),
        }
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        self.names.iter().map(|n| n.len() + 16).sum::<usize>()
            + self.scopes.len() * std::mem::size_of::<TScope>()
            + self.bindings.len() * std::mem::size_of::<TBinding>()
            + self.funcs.len() * std::mem::size_of::<TFunc>()
            + self.own.len() * 4
            + self.names_sorted.len() * 4
            + self.spans.len() * (std::mem::size_of::<SkipFn>() + 4)
    }

    /// The function whose node starts at byte `start`.
    pub(crate) fn func_at(&self, start: u32) -> Option<u32> {
        let i = self.spans.binary_search_by_key(&start, |s| s.start).ok()?;
        self.span_funcs.get(i).copied()
    }

    pub(crate) fn func_strict(&self, func: u32) -> bool {
        self.funcs.get(func as usize).is_some_and(|f| f.strict)
    }

    pub(crate) fn func_scope(&self, func: u32) -> u32 {
        self.funcs.get(func as usize).map_or(NONE, |f| f.scope)
    }

    pub(crate) fn set_derived(&self, func: u32) {
        if let Some(f) = self.funcs.get(func as usize) {
            f.derived.set(true);
        }
    }

    /// The analysis name of table name `n` in `ast` (interned if the text lacks it).
    fn bname(&self, ast: &mut Ast, n: u32) -> BName {
        match n {
            N_THIS => BName::This,
            N_NEW_TARGET => BName::NewTarget,
            N_DEFAULT => BName::Default,
            n => {
                let s = self.names.get(n as usize).map_or("", |s| &**s);
                BName::Id(ast.names.intern(s))
            }
        }
    }

    /// Table name index and name in `ast` of the names the text of `ast` uses, sorted by
    /// index, then the pseudo-binding names.
    fn names_in(&self, ast: &Ast) -> Vec<(u32, BName)> {
        let mut out = Vec::new();
        // Words from `yield` on can be binding names; the ones before are reserved.
        let contextual = crate::ast::KEYWORDS
            .iter()
            .enumerate()
            .skip(36)
            .map(|(i, &k)| (crate::ast::Name(i as u32), k));
        for (n, s) in contextual.chain(ast.names.iter()) {
            let found = self
                .names_sorted
                .binary_search_by(|&i| self.names.get(i as usize).map_or("", |x| &**x).cmp(s));
            if let Ok(k) = found {
                if let Some(&i) = self.names_sorted.get(k) {
                    out.push((i, BName::Id(n)));
                }
            }
        }
        out.sort_unstable_by_key(|x| x.0);
        out.push((N_DEFAULT, BName::Default));
        out.push((N_NEW_TARGET, BName::NewTarget));
        out.push((N_THIS, BName::This));
        out
    }

    fn slot_bindings(&self, sc: &TScope) -> &[TBinding] {
        let first = sc.first as usize;
        self.bindings
            .get(first..first + sc.len as usize)
            .unwrap_or(&[])
    }
}

/// One script, module, eval or `Function` body whose functions compile lazily.
pub(crate) struct LazyScript {
    pub(crate) source: Rc<str>,
    /// Module id the code belongs to ([`NONE`] for scripts).
    pub(crate) module: u32,
    /// Parse as module code.
    pub(crate) is_module: bool,
    pub(crate) table: ScopeTable,
    /// Estimated bytes of the table.
    pub(crate) bytes: usize,
}

impl LazyScript {
    pub(crate) fn new(
        rt: &mut Runtime,
        ast: &Ast,
        an: &Analysis,
        source: Rc<str>,
        module: u32,
    ) -> LazyScript {
        let table = ScopeTable::build(ast, an);
        let bytes = table.approx_bytes() + std::mem::size_of::<LazyScript>();
        rt.heap.charge(bytes);
        LazyScript {
            source,
            module,
            is_module: ast.module,
            table,
            bytes,
        }
    }
}

/// What a stub needs to compile its body later.
pub(crate) struct LazyFn {
    pub(crate) script: Rc<LazyScript>,
    /// Source span of the function node.
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) syntax: FnSyntax,
    /// The node's [`FnFlags`].
    pub(crate) flags: u16,
    /// Table ids of the function's own scope and of the function.
    pub(crate) scope: u32,
    pub(crate) func: u32,
    /// Emitter recursion depth where the function's body starts.
    pub(crate) depth: u32,
    /// Name for an anonymous function that is the whole expression body (class fields).
    pub(crate) body_hint: Option<Box<[u16]>>,
}

/// How to find function node `n` of `ast` in the source again.
pub(crate) fn syntax_of(ast: &Ast, n: NodeId, flags: FnFlags) -> FnSyntax {
    if flags.contains(FnFlags::ARROW) {
        FnSyntax::Arrow
    } else if flags.contains(FnFlags::METHOD) {
        match ast.method_paren(n) {
            Some(paren) => FnSyntax::Method { paren },
            None if flags.contains(FnFlags::EXPRESSION_BODY) => FnSyntax::Field,
            None => FnSyntax::StaticBlock,
        }
    } else {
        FnSyntax::Plain
    }
}

/// Frozen analysis scopes (root first), their functions, and their table function ids.
type Enclosing = (Vec<Scope>, Vec<FuncInfo>, Vec<u32>);

/// The enclosing scopes of the function whose own scope is table scope `own`, as frozen
/// analysis scopes (root first; each one's parent is the one before), and their functions.
/// Of their slot bindings only those the function's text can name are kept (plus `this`
/// and `new.target`), so the cost follows the function, not the enclosing scopes.
fn enclosing(t: &ScopeTable, ast: &Ast, own: u32) -> Option<Enclosing> {
    let present = t.names_in(ast);
    let mut chain = Vec::new();
    let mut s = t.scopes.get(own as usize)?.parent;
    while s != NONE {
        if chain.len() > t.scopes.len() {
            return None;
        }
        chain.push(s);
        s = t.scopes.get(s as usize)?.parent;
    }
    chain.reverse();
    let mut func_ids: Vec<u32> = Vec::new();
    let mut scopes = Vec::with_capacity(chain.len());
    for (i, &ts) in chain.iter().enumerate() {
        let sc = *t.scopes.get(ts as usize)?;
        let func = match func_ids.iter().position(|&f| f == sc.func) {
            Some(p) => p,
            None => {
                func_ids.push(sc.func);
                func_ids.len() - 1
            }
        };
        // Both lists are sorted by table name: search the longer one.
        let slots = t.slot_bindings(&sc);
        let found: Vec<(BName, &TBinding)> = if slots.len() <= present.len() {
            slots
                .iter()
                .filter_map(|b| {
                    let k = present.binary_search_by_key(&b.name, |p| p.0).ok()?;
                    Some((present.get(k)?.1, b))
                })
                .collect()
        } else {
            present
                .iter()
                .filter_map(|&(i, name)| {
                    let k = slots.binary_search_by_key(&i, |b| b.name).ok()?;
                    Some((name, slots.get(k)?))
                })
                .collect()
        };
        let bindings = found
            .into_iter()
            .map(|(name, b)| Binding {
                name,
                kind: b.kind,
                captured: true,
                slot: b.slot,
                reg: None,
                param: None,
                decl_end: 0,
                args_init: b.args_init,
            })
            .collect::<Vec<_>>();
        scopes.push(Scope {
            kind: sc.kind,
            parent: i.checked_sub(1).map(|p| p as ScopeId),
            func: func as FuncId,
            nslots: bindings.len() as u16,
            bindings,
            has_env: sc.has_env,
            materialized: false,
        });
    }
    let mut funcs = Vec::with_capacity(func_ids.len());
    for (i, &tf) in func_ids.iter().enumerate() {
        let f = t.funcs.get(tf as usize)?;
        // The function's own scope: its outermost scope in the chain.
        let scope = scopes
            .iter()
            .position(|s| s.func == i as FuncId)
            .unwrap_or(0) as ScopeId;
        funcs.push(FuncInfo {
            node: None,
            scope,
            parent: i.checked_sub(1).map(|p| p as FuncId),
            arrow: f.arrow,
            strict: f.strict,
            tainted: false,
            has_eval: false,
            sloppy_eval: f.sloppy_eval,
            has_with: false,
            uses_args: false,
            mapped_args: false,
        });
    }
    Some((scopes, funcs, func_ids))
}

/// The storage of table function `func`'s own scopes and what its nested code decided.
fn fixed(t: &ScopeTable, ast: &mut Ast, func: u32) -> Option<Fixed> {
    let f = t.funcs.get(func as usize)?;
    let first = f.own_first as usize;
    let own = t.own.get(first..first + f.own_len as usize)?;
    let mut scopes = Vec::with_capacity(own.len());
    for &s in own {
        let sc = *t.scopes.get(s as usize)?;
        let slots = t
            .slot_bindings(&sc)
            .iter()
            .map(|b| (t.bname(ast, b.name), b.kind, b.slot, b.args_init))
            .collect();
        scopes.push(FixedScope {
            has_env: sc.has_env,
            slots,
        });
    }
    Some(Fixed {
        tainted: f.tainted,
        uses_args: f.uses_args,
        mapped_args: f.mapped_args,
        scopes,
    })
}

/// Compile the body of stub `c` if it is one. `Err` carries a `SyntaxError` message (the
/// text did not parse again, or the body exceeds an implementation limit); the code then
/// stays uncallable.
pub(crate) fn ensure_compiled(rt: &mut Runtime, c: CodeRef) -> Result<(), String> {
    let Some(code) = rt.heap.codes.get_mut(c.0) else {
        return Ok(());
    };
    let Some(lazy) = code.lazy.take() else {
        return Ok(());
    };
    let (kind, flavor, strict, eval_ctx, name, length) = (
        code.kind,
        code.flavor,
        code.strict,
        code.eval_ctx,
        code.name,
        code.length,
    );
    let LazyFn {
        script,
        start,
        end,
        syntax,
        flags,
        scope: own_scope,
        func: own_func,
        depth,
        body_hint,
    } = *lazy;
    let fail = |rt: &mut Runtime, msg: &str| {
        if let Some(code) = rt.heap.codes.get_mut(c.0) {
            code.kind = CodeKind::Unsupported;
        }
        Err(msg.to_string())
    };
    let limits = rt.limits.parse;
    let parsed = crate::parser::parse_function_at(
        &script.source,
        &limits,
        script.is_module,
        start,
        flags,
        syntax,
        &script.table.spans,
    );
    let (mut ast, node) = match parsed {
        Ok(x) => x,
        Err(e) => return fail(rt, &e.message),
    };
    let f = match ast.node(node) {
        n if n.span.start == start && n.span.end == end => match n.kind {
            NodeKind::Function(f) => f,
            _ => return fail(rt, "function could not be compiled"),
        },
        _ => return fail(rt, "function could not be compiled"),
    };
    let t = &script.table;
    let (Some((scopes, funcs, func_ids)), Some(fx)) =
        (enclosing(t, &ast, own_scope), fixed(t, &mut ast, own_func))
    else {
        return fail(rt, "function could not be compiled");
    };
    let at = scopes.len().saturating_sub(1) as ScopeId;
    let fid = funcs.len() as FuncId;
    let mut derived = HashSet::new();
    for (i, &tf) in func_ids.iter().enumerate() {
        if t.funcs.get(tf as usize).is_some_and(|f| f.derived.get()) {
            derived.insert(i as FuncId);
        }
    }
    if kind == CodeKind::ClassDerived {
        derived.insert(fid);
    }
    let an = match scope::analyze_function(&ast, node, scopes, funcs, at, fx) {
        Some(an) if an.func_of.get(&node) == Some(&fid) => an,
        _ => return fail(rt, "function could not be compiled"),
    };
    let mut u = Unit {
        rt,
        ast: &ast,
        an,
        source: Rc::clone(&script.source),
        fs: Fs::new(0, kind, strict, 0),
        err: None,
        depth,
        derived,
        body_hint: body_hint.map(Vec::from),
        synth_init: false,
        module: script.module,
        lazy: true,
        script: Some(Rc::clone(&script)),
    };
    let built = u.function_code(node, &f, fid, kind, flavor, strict, eval_ctx, name, length);
    let err = u.err.take();
    let rt = u.rt;
    if let Some(e) = err {
        return fail(rt, &e.message);
    }
    rt.heap.charge(built.approx_bytes());
    if let Some(slot) = rt.heap.codes.get_mut(c.0) {
        let source = slot.source.take();
        *slot = built;
        slot.source = source;
    }
    Ok(())
}

/// Compile every stub on the heap, including the ones compiling others creates; returns
/// how many were compiled.
pub(crate) fn compile_all(rt: &mut Runtime) -> usize {
    let mut n = 0;
    let mut from = 0;
    // Stubs made while compiling are allocated after the ones seen, or reuse freed slots,
    // so rescan until a pass finds none.
    for _ in 0..1_000 {
        let pending: Vec<CodeRef> = rt
            .heap
            .codes
            .slots
            .iter()
            .enumerate()
            .skip(from)
            .filter(|(_, c)| c.as_ref().is_some_and(|c| c.lazy.is_some()))
            .map(|(i, _)| CodeRef(i as u32))
            .collect();
        if pending.is_empty() {
            if from == 0 {
                break;
            }
            from = 0;
            continue;
        }
        from = 0;
        for c in pending {
            if ensure_compiled(rt, c).is_ok() {
                n += 1;
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use crate::vm::RuntimeLimits;
    use crate::vm::compile::{self, Mode};
    use crate::vm::runtime::Runtime;
    use crate::vm::value::CodeRef;

    /// Everything about each code of the tree under `c` except heap ids.
    fn shape(rt: &mut Runtime, c: CodeRef, out: &mut Vec<String>) {
        let mut stack = vec![c];
        while let Some(c) = stack.pop() {
            let _ = super::ensure_compiled(rt, c);
            let Some(code) = rt.heap.code(c) else {
                out.push("missing".into());
                continue;
            };
            let scopes: Vec<Vec<u8>> = code
                .scopes
                .iter()
                .map(|d| {
                    d.slots
                        .iter()
                        .map(|s| s.mode)
                        .chain([d.var_scope as u8])
                        .collect()
                })
                .collect();
            out.push(format!(
                "{:?} {:?} strict={} regs={} params={} len={} keeps={} mapped={:?} eval={} \
                 consts={} templates={} src={:?} scopes={:?} handlers={:?} ops={:?}",
                code.kind,
                code.flavor,
                code.strict,
                code.nregs,
                code.nparams,
                code.length,
                code.keeps_args,
                code.mapped_args,
                code.eval_ctx,
                code.consts.len(),
                code.templates.len(),
                code.source.as_ref().map(|s| (s.1, s.2)),
                scopes,
                code.handlers,
                code.ops,
            ));
            stack.extend(code.children.iter().rev());
        }
    }

    fn compare(src: &str, mode: Mode) {
        let mut eager = Runtime::new(RuntimeLimits::default());
        eager.lazy_compile = false;
        let mut lazy = Runtime::new(RuntimeLimits::default());
        let (Ok(a), Ok(b)) = (
            compile::compile(&mut eager, src, mode),
            compile::compile(&mut lazy, src, mode),
        ) else {
            panic!("does not compile: {src}");
        };
        let (mut x, mut y) = (Vec::new(), Vec::new());
        shape(&mut eager, a, &mut x);
        shape(&mut lazy, b, &mut y);
        assert_eq!(x.len(), y.len(), "{src}");
        for (i, (p, q)) in x.iter().zip(&y).enumerate() {
            assert_eq!(p, q, "code {i} of {src}");
        }
    }

    const CASES: &[&str] = &[
        "function f(a, b = () => a) { var c = a; return function g() { return c + b() + arguments.length; }; }",
        "var o = { m(x) { return x; }, get p() { return this.q; }, set p(v) { this.q = v; }, *g() { yield 1; }, async a() { await 1; }, [1 + 2](z) { return z; }, ['k' + (() => 1)()]() {} };",
        "class A { #x = 1; static #s() { return 2; } y = () => this.#x; static z = 3; static { this.w = A.#s(); } constructor(a) { this.a = a; } get g() { return this.#x; } #m() {} static async *ag() {} }",
        "class B extends Object { f = () => this; constructor() { const g = () => { super(); return new.target; }; g(); } m() { return super.toString(); } }",
        "function e(a) { eval('a'); return () => a; } function w(o) { with (o) { return function () { return x; }; } }",
        "function s(a) { arguments[0] = 2; return a; } function t(a, ...r) { return () => arguments; } function u(a) { 'use strict'; return () => arguments; }",
        "let q = 1; const r = () => q; { function blk() { return q; } } label: function lab() {} if (1) function annex() {}",
        "function* yield_() {} async function await_() {} var f2 = async (x, {y, z: [w] = []}, ...rest) => x + y + w; var f3 = async x => x; var f4 = x => y => z => x + y + z;",
        "function outer() { let t = 1; switch (t) { case 1: let u = 2; return () => u + t; } for (let i = 0; i < 2; i++) { setTimeout(() => i); } for (const k of []) (() => k)(); try {} catch ({ m }) { (() => m)(); } }",
        "var x = function named() { return named; }; var y = function () { return this; }; (function () { 'use strict'; return function () { return this; }; })();",
        "function tdz() { f(); let a = 1; function f() { return a; } } function dflt(a = 1, b = a) { var a; return () => a + b; }",
        "class C { static #p = 1; static m() { return class { n() { return C.#p; } }; } }",
        "function d() { return `t${() => 1}` + /re(g)/g.source + 0x10 + 1n; }",
        // Facts only skipped nested bodies decide: captures, pseudo-bindings, taint,
        // `arguments`, strictness by directive.
        "function p1() { let a = 1, b = 2; var c; return [function () { return a; }, () => b]; }",
        "function p2() { return () => this; } function p3() { return () => new.target; } function p4(x, y) { return () => arguments; }",
        "function p5(x) { var arguments; return () => arguments; } function p6(a, b) { return () => { arguments[0] = 1; return a; }; }",
        "function p7(a) { let b; return () => eval('a + b'); } function p8(o) { let k = 1; return function () { with (o) { return k; } }; }",
        "function p9() { return function () { 'use strict'; return this; }; } function q1() { return (a, b) => { 'use strict'; return a; }; }",
        "function q2() { var x = function* () { yield () => 1; }, y = async () => { await (async () => 2)(); }; return [x, y]; }",
        "function q3() { return { m() { return () => super.toString(); }, get g() { return 1; }, set s(v) {}, async *ag() {}, [(() => 'k')()]() {} }; }",
        "function q4() { class K extends Object { a = function () {}; b = () => this; static c = class {}; static { var z = () => K; } constructor() { super(); (() => this)(); } #m() { return () => this.#m; } } return K; }",
        "function q5(a = () => a, { b } = (() => ({}))(), ...[c = function () { return c; }]) { return b; }",
        "function q6() { { function inner() { return 1; } } if (1) function inner2() {} return inner() + inner2(); }",
        "function q7() { const f = x => y => z => x + y + z; const g = async x => x; const h = async (x) => x; return [f, g, h]; }",
        "function q8() { try { throw 1; } catch (e) { return () => e; } finally { (() => 0)(); } }",
        "function q9(n) { switch (n) { case 1: let v = 1; return () => v; default: function w() { return n; } return w; } }",
        "function r1() { for (let i = 0; i < 3; i++) { (() => i)(); } for (const k in {}) { (() => k)(); } label: for (;;) { (() => 0)(); break label; } }",
    ];

    #[test]
    fn lazy_compilation_emits_what_eager_compilation_does() {
        for src in CASES {
            compare(src, Mode::Script);
        }
        compare(
            "export function f(a) { return () => a; } export default class { m() {} }",
            Mode::Module,
        );
        compare(
            "var g = function* () { yield* [1]; }; export const h = async () => { await g; };",
            Mode::Module,
        );
        compare("function f() { return () => this; }", Mode::Script);
        // Sloppy code: `yield` and `await` as names.
        compare(
            "function yield() {} function await() {} var o = { yield() {}, await() {} };",
            Mode::Script,
        );
    }

    #[test]
    fn lazy_compilation_of_a_real_bundle_matches_eager() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../resincore-browser/tests/data/vite-react/assets/index.js"
        );
        let Ok(src) = std::fs::read_to_string(path) else {
            return;
        };
        compare(&src, Mode::Script);
    }
}
