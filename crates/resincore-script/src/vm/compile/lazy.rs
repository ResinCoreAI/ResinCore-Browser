//! Lazy compilation of function bodies (phase-4 design §5.3, WP-VM2).
//!
//! The whole script is parsed once (every early error is reported then) and analysed once;
//! the top-level code is emitted, while each nested function becomes a stub [`Code`] that has
//! everything needed to create a closure (name, length, kind, flavor, strictness, eval
//! context, source span) but no bytecode, and a [`LazyFn`]. The tree and the analysis are
//! dropped right after that pass. What stays is the source text (kept anyway for
//! `Function.prototype.toString`) and a compact [`ScopeTable`]: per scope of the script, its
//! kind, parent, function and environment, and only the bindings that live in environment
//! slots (a nested function can reach no other binding).
//!
//! The first call re-parses just the function's text, analyses it against its enclosing
//! scopes from the table (so names resolve exactly as in the whole-script analysis), emits
//! it and replaces the stub in place, so every closure of it sees the bytecode. Scopes and
//! functions inside one function are numbered consecutively by the whole-script analysis
//! and in the same order by the re-analysis, so ids map between the two by an offset.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::scope::{
    self, Analysis, BKind, BName, Binding, FuncId, FuncInfo, SKind, Scope, ScopeId,
};
use super::{Fs, Unit};
use crate::ast::{Ast, FnFlags, Name, NodeId, NodeKind};
use crate::parser::FnSyntax;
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
    /// Range of the scope's slot bindings in [`ScopeTable::bindings`].
    first: u32,
    len: u32,
}

#[derive(Clone, Copy)]
struct TBinding {
    name: u32,
    kind: BKind,
    slot: u16,
}

struct TFunc {
    arrow: bool,
    strict: bool,
    sloppy_eval: bool,
    /// A derived class constructor (`this` starts uninitialised).
    derived: Cell<bool>,
}

/// The enclosing-scope information lazily compiled functions of one script resolve names
/// against, indexed by the whole-script analysis's scope and function ids.
pub(crate) struct ScopeTable {
    names: Box<[Box<str>]>,
    scopes: Box<[TScope]>,
    bindings: Box<[TBinding]>,
    funcs: Box<[TFunc]>,
}

impl ScopeTable {
    fn build(ast: &Ast, an: &Analysis) -> ScopeTable {
        let mut names: Vec<Box<str>> = Vec::new();
        let mut name_ids: HashMap<Name, u32> = HashMap::new();
        let mut bindings = Vec::new();
        let mut scopes = Vec::with_capacity(an.scopes.len());
        for s in &an.scopes {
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
                });
            }
            scopes.push(TScope {
                kind: s.kind,
                parent: s.parent.unwrap_or(NONE),
                func: s.func,
                has_env: s.has_env,
                first,
                len: bindings.len() as u32 - first,
            });
        }
        let funcs = an
            .funcs
            .iter()
            .map(|f| TFunc {
                arrow: f.arrow,
                strict: f.strict,
                sloppy_eval: f.sloppy_eval,
                derived: Cell::new(false),
            })
            .collect();
        ScopeTable {
            names: names.into_boxed_slice(),
            scopes: scopes.into_boxed_slice(),
            bindings: bindings.into_boxed_slice(),
            funcs,
        }
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        self.names.iter().map(|n| n.len() + 16).sum::<usize>()
            + self.scopes.len() * std::mem::size_of::<TScope>()
            + self.bindings.len() * std::mem::size_of::<TBinding>()
            + self.funcs.len() * std::mem::size_of::<TFunc>()
    }

    pub(crate) fn set_derived(&self, func: u32) {
        if let Some(f) = self.funcs.get(func as usize) {
            f.derived.set(true);
        }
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
    /// Whole-script ids of the function's own scope and of the function.
    pub(crate) scope: u32,
    pub(crate) func: u32,
    /// Emitter recursion depth where the function's body starts.
    pub(crate) depth: u32,
    /// Name for an anonymous function that is the whole expression body (class fields).
    pub(crate) body_hint: Option<Box<[u16]>>,
}

/// How the scope and function ids of one compilation map to the script's table.
#[derive(Default)]
pub(crate) struct IdMap {
    /// Table ids of the enclosing scopes / functions (local ids below their lengths).
    scopes: Vec<u32>,
    funcs: Vec<u32>,
    /// Table ids of the first own scope / function.
    scope_base: u32,
    func_base: u32,
}

impl IdMap {
    pub(crate) fn scope(&self, local: ScopeId) -> u32 {
        let l = local as usize;
        match self.scopes.get(l) {
            Some(&t) => t,
            None => self
                .scope_base
                .saturating_add((l - self.scopes.len()) as u32),
        }
    }

    pub(crate) fn func(&self, local: FuncId) -> u32 {
        let l = local as usize;
        match self.funcs.get(l) {
            Some(&t) => t,
            None => self.func_base.saturating_add((l - self.funcs.len()) as u32),
        }
    }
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

/// Frozen analysis scopes (root first), their functions, and their table ids.
type Enclosing = (Vec<Scope>, Vec<FuncInfo>, Vec<u32>, Vec<u32>);

/// The enclosing scopes of the function whose own scope is table scope `own`, as frozen
/// analysis scopes (root first), their functions, and the id maps.
fn enclosing(t: &ScopeTable, ast: &Ast, own: u32) -> Option<Enclosing> {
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
        let sc = t.scopes.get(ts as usize)?;
        let func = match func_ids.iter().position(|&f| f == sc.func) {
            Some(p) => p,
            None => {
                func_ids.push(sc.func);
                func_ids.len() - 1
            }
        };
        let first = sc.first as usize;
        let tb = t.bindings.get(first..first + sc.len as usize)?;
        let bindings = tb
            .iter()
            .map(|b| {
                let name = match b.name {
                    N_THIS => BName::This,
                    N_NEW_TARGET => BName::NewTarget,
                    N_DEFAULT => BName::Default,
                    n => BName::Id(
                        t.names
                            .get(n as usize)
                            .and_then(|s| ast.names.lookup(s))
                            // Not in the function's text: nothing there refers to it.
                            .unwrap_or(Name(u32::MAX)),
                    ),
                };
                Binding {
                    name,
                    kind: b.kind,
                    captured: true,
                    slot: b.slot,
                    reg: None,
                    param: None,
                    decl_end: 0,
                    args_init: false,
                }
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
    Some((scopes, funcs, chain, func_ids))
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
    );
    let (ast, node) = match parsed {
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
    let Some((scopes, funcs, chain, func_ids)) = enclosing(&script.table, &ast, own_scope) else {
        return fail(rt, "function could not be compiled");
    };
    let at = scopes.len().saturating_sub(1) as ScopeId;
    let fid = funcs.len() as FuncId;
    let mut derived = HashSet::new();
    for (i, &tf) in func_ids.iter().enumerate() {
        if script
            .table
            .funcs
            .get(tf as usize)
            .is_some_and(|f| f.derived.get())
        {
            derived.insert(i as FuncId);
        }
    }
    if kind == CodeKind::ClassDerived {
        derived.insert(fid);
    }
    let an = scope::analyze_function(&ast, node, scopes, funcs, at);
    if an.func_of.get(&node) != Some(&fid) {
        return fail(rt, "function could not be compiled");
    }
    let ids = IdMap {
        scopes: chain,
        funcs: func_ids,
        scope_base: own_scope,
        func_base: own_func,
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
        ids,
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
