//! Bytecode compiler (phase-4 design §5.3): scope analysis ([`scope`]), then one emission
//! pass per function. The emitter recurses only on syntactic nesting the parser already
//! bounds; the flat chains the parser builds iteratively (binary operators, unary prefixes,
//! member/call chains, comma lists, `else if`) are emitted iteratively too.

mod expr;
pub(crate) mod lazy;
pub(crate) mod module;
mod pattern;
pub(crate) mod scope;
mod stmt;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::bytecode::{
    Code, CodeKind, ErrKind, Flavor, Handler, NONE, NamedSlot, Op, Reg, ScopeDesc, TemplateSite,
};
use super::runtime::Runtime;
use super::value::{CodeRef, Value};
use crate::ast::{Ast, FnFlags, Function, Name, NodeId, NodeKind};
use crate::{ErrorKind, SyntaxError};
use scope::{Analysis, BKind, BName, FuncId, Res, SKind, ScopeId};

pub(crate) use scope::Mode;

/// Deepest recursion of the emitter (a backstop; the parser bounds nesting first).
const MAX_DEPTH: u32 = 2_000;

/// A jump target.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Label(u32);

/// Completion codes of a `finally` block.
const CK_NORMAL: i32 = 0;
const CK_THROW: i32 = 1;
const CK_RETURN: i32 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Jump {
    Break(usize),
    Continue(usize),
    Return,
}

enum Ctl {
    /// A loop, `switch` or labelled statement.
    Breakable {
        /// 0 = labelled statement, 1 = loop, 2 = switch.
        kind: u8,
        labels: Vec<Name>,
        brk: Label,
        cont: Option<Label>,
        env_depth: u16,
        /// `for-of` iterator to close when leaving the loop early.
        iter: Option<Reg>,
        /// The iterator is an async iterator (`for await`).
        async_iter: bool,
    },
    Finally {
        ck: Reg,
        cv: Reg,
        entry: Label,
        env_depth: u16,
        pending: Vec<(i32, Jump)>,
    },
}

/// Per-function emission state.
pub(crate) struct Fs {
    func: FuncId,
    eval_ctx: u8,
    mapped_args: Vec<u32>,
    ops: Vec<Op>,
    consts: Vec<Value>,
    str_consts: HashMap<u32, u32>,
    num_consts: HashMap<u64, u32>,
    children: Vec<CodeRef>,
    handlers: Vec<Handler>,
    descs: Vec<ScopeDesc>,
    desc_of: HashMap<ScopeId, u32>,
    templates: Vec<TemplateSite>,
    next_reg: u32,
    max_reg: u32,
    env_depth: u16,
    labels: Vec<u32>,
    patches: Vec<(usize, Label)>,
    ctl: Vec<Ctl>,
    pending_labels: Vec<Name>,
    completion: Option<Reg>,
    kind: CodeKind,
    flavor: Flavor,
    strict: bool,
    cur_scope: ScopeId,
    chain_nil: Option<Label>,
    hoisted: HashSet<NodeId>,
}

impl Fs {
    fn new(func: FuncId, kind: CodeKind, strict: bool, scope: ScopeId) -> Fs {
        Fs {
            func,
            eval_ctx: 0,
            mapped_args: Vec::new(),
            ops: Vec::new(),
            consts: Vec::new(),
            str_consts: HashMap::new(),
            num_consts: HashMap::new(),
            children: Vec::new(),
            handlers: Vec::new(),
            descs: Vec::new(),
            desc_of: HashMap::new(),
            templates: Vec::new(),
            next_reg: 0,
            max_reg: 0,
            env_depth: 0,
            labels: Vec::new(),
            patches: Vec::new(),
            ctl: Vec::new(),
            pending_labels: Vec::new(),
            completion: None,
            kind,
            flavor: Flavor::Normal,
            strict,
            cur_scope: scope,
            chain_nil: None,
            hoisted: HashSet::new(),
        }
    }
}

/// Where a binding lives.
#[derive(Clone, Copy, Debug)]
enum Loc {
    Reg(Reg),
    Env(u16, u16),
}

/// One compilation (a script or an eval).
pub(crate) struct Unit<'a> {
    rt: &'a mut Runtime,
    ast: &'a Ast,
    an: Analysis,
    source: Rc<str>,
    fs: Fs,
    err: Option<SyntaxError>,
    depth: u32,
    derived: HashSet<FuncId>,
    /// Name for an anonymous function that is the whole expression body of the next
    /// function compiled (class field initializers).
    body_hint: Option<Vec<u16>>,
    /// The next function compiled is a class field initializer or static block: direct
    /// eval inside it may not use `arguments`.
    synth_init: bool,
    /// The module the code belongs to ([`NONE`] for scripts).
    module: u32,
    /// Nested functions become lazy stubs ([`lazy`]).
    lazy: bool,
    /// The scope table stubs of this script share (made with the first stub).
    script: Option<Rc<lazy::LazyScript>>,
}

/// Parse and compile `src`.
pub(crate) fn compile(rt: &mut Runtime, src: &str, mode: Mode) -> Result<CodeRef, SyntaxError> {
    compile_with_privates(rt, src, mode).map(|(c, _)| c)
}

/// [`compile`], also returning the private names eval code uses outside its own classes
/// (the caller checks that its classes declare them).
pub(crate) fn compile_with_privates(
    rt: &mut Runtime,
    src: &str,
    mode: Mode,
) -> Result<(CodeRef, Vec<String>), SyntaxError> {
    let limits = rt.limits.parse;
    let ast = match mode {
        Mode::Script => crate::parse_script(src, &limits)?,
        Mode::Module => crate::parse_module(src, &limits)?,
        Mode::Eval { strict, ctx } => crate::parser::parse_eval(
            src,
            &limits,
            strict,
            ctx & scope::EVAL_NEW_TARGET != 0,
            ctx & scope::EVAL_SUPER_PROP != 0,
            ctx & scope::EVAL_SUPER_CALL != 0,
            ctx & scope::EVAL_NO_ARGUMENTS != 0,
        )?,
    };
    let privates = ast
        .outer_privates
        .iter()
        .map(|&n| ast.name(n).to_string())
        .collect();
    compile_ast(rt, ast, src, mode).map(|c| (c, privates))
}

pub(crate) fn compile_ast(
    rt: &mut Runtime,
    ast: Ast,
    src: &str,
    mode: Mode,
) -> Result<CodeRef, SyntaxError> {
    let an = scope::analyze(&ast, mode);
    let strict = an.funcs.first().is_some_and(|f| f.strict);
    let kind = match mode {
        Mode::Script => CodeKind::Script,
        Mode::Module => CodeKind::Module,
        Mode::Eval { .. } => CodeKind::Eval,
    };
    // Eval and `Function` code belong to the running script or module.
    let module = rt
        .frames
        .last()
        .and_then(|f| rt.heap.code(f.code))
        .map_or(NONE, |c| c.module);
    let lazy = rt.lazy_compile;
    let mut u = Unit {
        rt,
        ast: &ast,
        an,
        source: Rc::from(src),
        fs: Fs::new(0, kind, strict, 0),
        err: None,
        depth: 0,
        derived: HashSet::new(),
        body_hint: None,
        synth_init: false,
        module,
        lazy,
        script: None,
    };
    if let Mode::Eval { ctx, .. } = mode {
        u.fs.eval_ctx = ctx;
    }
    u.top_level(mode);
    if let Some(e) = u.err.take() {
        return Err(e);
    }
    let code = u.finish_code(Value::UNDEFINED, 0, 0, false, None);
    if let Some(e) = u.err.take() {
        return Err(e);
    }
    Ok(code)
}

impl Unit<'_> {
    // ---- errors ----

    fn fail(&mut self, kind: ErrorKind, msg: &'static str) {
        if self.err.is_none() {
            self.err = Some(SyntaxError {
                kind,
                message: msg.into(),
                offset: 0,
                line: 1,
                column: 1,
            });
        }
    }

    /// Enter one level of emitter recursion; `false` when too deep.
    fn descend(&mut self) -> bool {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.fail(ErrorKind::NestingTooDeep, "nesting too deep to compile");
            return false;
        }
        true
    }

    fn ascend(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // ---- emission primitives ----

    fn emit(&mut self, op: Op) {
        if self.fs.ops.len() >= (u32::MAX / 2) as usize {
            self.fail(ErrorKind::Syntax, "function too large to compile");
            return;
        }
        self.fs.ops.push(op);
    }

    fn pc(&self) -> u32 {
        self.fs.ops.len() as u32
    }

    fn label(&mut self) -> Label {
        self.fs.labels.push(u32::MAX);
        Label(self.fs.labels.len() as u32 - 1)
    }

    fn place(&mut self, l: Label) {
        let pc = self.pc();
        if let Some(slot) = self.fs.labels.get_mut(l.0 as usize) {
            *slot = pc;
        }
    }

    fn emit_jump_op(&mut self, op: Op, l: Label) {
        let at = self.fs.ops.len();
        self.emit(op);
        self.fs.patches.push((at, l));
    }

    fn jmp(&mut self, l: Label) {
        self.emit_jump_op(Op::Jmp { to: NONE }, l);
    }

    fn jmp_true(&mut self, cond: Reg, l: Label) {
        self.emit_jump_op(Op::JmpTrue { cond, to: NONE }, l);
    }

    fn jmp_false(&mut self, cond: Reg, l: Label) {
        self.emit_jump_op(Op::JmpFalse { cond, to: NONE }, l);
    }

    fn jmp_nullish(&mut self, src: Reg, l: Label) {
        self.emit_jump_op(Op::JmpNullish { src, to: NONE }, l);
    }

    fn jmp_not_nullish(&mut self, src: Reg, l: Label) {
        self.emit_jump_op(Op::JmpNotNullish { src, to: NONE }, l);
    }

    fn jmp_not_undef(&mut self, src: Reg, l: Label) {
        self.emit_jump_op(Op::JmpNotUndef { src, to: NONE }, l);
    }

    fn patch_all(&mut self) {
        let patches = std::mem::take(&mut self.fs.patches);
        for (at, l) in patches {
            let to = self.fs.labels.get(l.0 as usize).copied().unwrap_or(0);
            let to = if to == u32::MAX { 0 } else { to };
            if let Some(
                Op::Jmp { to: t }
                | Op::JmpTrue { to: t, .. }
                | Op::JmpFalse { to: t, .. }
                | Op::JmpNullish { to: t, .. }
                | Op::JmpNotNullish { to: t, .. }
                | Op::JmpNotUndef { to: t, .. }
                | Op::IterNext { to: t, .. }
                | Op::ForInNext { to: t, .. }
                | Op::ResumeJump { to: t, .. }
                | Op::DelegateCall { to: t, .. }
                | Op::AsyncIterClose { to: t, .. },
            ) = self.fs.ops.get_mut(at)
            {
                *t = to;
            }
        }
    }

    // ---- registers ----

    fn reg(&mut self) -> Reg {
        let r = self.fs.next_reg;
        if r >= u16::MAX as u32 - 2 {
            self.fail(ErrorKind::Syntax, "too many registers to compile");
            return 0;
        }
        self.fs.next_reg += 1;
        if self.fs.next_reg > self.fs.max_reg {
            self.fs.max_reg = self.fs.next_reg;
        }
        r as Reg
    }

    /// `n` consecutive registers; returns the first.
    fn regs(&mut self, n: u32) -> Reg {
        let first = self.fs.next_reg;
        if first + n >= u16::MAX as u32 - 2 {
            self.fail(ErrorKind::Syntax, "too many registers to compile");
            return 0;
        }
        self.fs.next_reg += n;
        if self.fs.next_reg > self.fs.max_reg {
            self.fs.max_reg = self.fs.next_reg;
        }
        first as Reg
    }

    fn mark(&self) -> u32 {
        self.fs.next_reg
    }

    fn release(&mut self, m: u32) {
        self.fs.next_reg = m;
    }

    // ---- constants ----

    fn str_const_units(&mut self, units: &[u16]) -> u32 {
        let s = self.rt.heap.intern(units);
        if let Some(&i) = self.fs.str_consts.get(&s.0) {
            return i;
        }
        let i = self.fs.consts.len() as u32;
        self.fs.consts.push(Value::string(s));
        self.fs.str_consts.insert(s.0, i);
        i
    }

    fn str_const(&mut self, s: &str) -> u32 {
        let units: Vec<u16> = s.encode_utf16().collect();
        self.str_const_units(&units)
    }

    fn name_const(&mut self, n: Name) -> u32 {
        let s = self.ast.name(n);
        self.str_const(s)
    }

    fn num(&mut self, dst: Reg, n: f64) {
        if n.fract() == 0.0 && n.abs() <= i32::MAX as f64 && !(n == 0.0 && n.is_sign_negative()) {
            self.emit(Op::Int { dst, v: n as i32 });
            return;
        }
        let bits = n.to_bits();
        let idx = match self.fs.num_consts.get(&bits) {
            Some(&i) => i,
            None => {
                let i = self.fs.consts.len() as u32;
                self.fs.consts.push(Value::number(n));
                self.fs.num_consts.insert(bits, i);
                i
            }
        };
        self.emit(Op::Const { dst, idx });
    }

    fn int(&mut self, dst: Reg, v: i32) {
        self.emit(Op::Int { dst, v });
    }

    fn throw_error(&mut self, kind: ErrKind, msg: &str) {
        let m = self.str_const(msg);
        self.emit(Op::ThrowError { kind, msg: m });
    }

    // ---- scopes ----

    fn scope(&self, s: ScopeId) -> &scope::Scope {
        &self.an.scopes[s as usize]
    }

    fn desc_index(&mut self, s: ScopeId) -> u32 {
        if !self.scope(s).materialized {
            return NONE;
        }
        if let Some(&i) = self.fs.desc_of.get(&s) {
            return i;
        }
        let mut slots = Vec::new();
        let mut bindings: Vec<(BName, BKind, u16)> = self
            .scope(s)
            .bindings
            .iter()
            .filter(|b| b.captured)
            .map(|b| (b.name, b.kind, b.slot))
            .collect();
        bindings.sort_by_key(|b| b.2);
        for (name, kind, _) in bindings {
            let text = match name {
                BName::Id(n) => self.ast.name(n).to_string(),
                BName::This => "this".to_string(),
                BName::NewTarget => "new.target".to_string(),
                BName::Default => "*default*".to_string(),
            };
            let r = self.rt.heap.intern_str(&text);
            // Keep the name alive with the code.
            let _ = self.str_const(&text);
            let mode = match kind {
                BKind::Const | BKind::ClassInner => 1,
                BKind::FnName => 2,
                _ => 0,
            };
            slots.push(NamedSlot { name: r, mode });
        }
        let var_scope = matches!(
            self.scope(s).kind,
            SKind::Function | SKind::Eval { strict: true }
        );
        let i = self.fs.descs.len() as u32;
        self.fs.descs.push(ScopeDesc { slots, var_scope });
        self.fs.desc_of.insert(s, i);
        i
    }

    /// Enter scope `s`: push its environment and give its register bindings registers.
    fn enter_scope(&mut self, s: ScopeId) -> ScopeId {
        let prev = self.fs.cur_scope;
        self.fs.cur_scope = s;
        let (has_env, nslots, kind) = {
            let sc = self.scope(s);
            (sc.has_env, sc.nslots, sc.kind)
        };
        if kind == SKind::With {
            return prev;
        }
        if has_env {
            let desc = self.desc_index(s);
            self.emit(Op::PushEnv {
                slots: nslots,
                desc,
            });
            self.fs.env_depth = self.fs.env_depth.saturating_add(1);
        }
        let n = self.scope(s).bindings.len();
        for i in 0..n {
            let (captured, param, kind) = {
                let b = &self.scope(s).bindings[i];
                (b.captured, b.param, b.kind)
            };
            if captured {
                continue;
            }
            let r = match param {
                Some(p) => p,
                None => self.reg(),
            };
            self.an.scopes[s as usize].bindings[i].reg = Some(r);
            if kind.lexical() {
                self.emit(Op::Empty { dst: r });
            }
        }
        prev
    }

    fn exit_scope(&mut self, s: ScopeId, prev: ScopeId) {
        if self.scope(s).has_env && self.scope(s).kind != SKind::With {
            self.emit(Op::PopEnv);
            self.fs.env_depth = self.fs.env_depth.saturating_sub(1);
        }
        self.fs.cur_scope = prev;
    }

    /// Environment hops from the current scope to scope `target`.
    fn hops_to(&self, target: ScopeId) -> u16 {
        let mut hops = 0u16;
        let mut s = self.fs.cur_scope;
        let mut guard = 0;
        while s != target {
            let sc = self.scope(s);
            if sc.has_env {
                hops = hops.saturating_add(1);
            }
            match sc.parent {
                Some(p) => s = p,
                None => break,
            }
            guard += 1;
            if guard > 1_000_000 {
                break;
            }
        }
        hops
    }

    fn loc(&self, s: ScopeId, i: u32) -> Loc {
        let b = &self.scope(s).bindings[i as usize];
        if b.captured {
            Loc::Env(self.hops_to(s), b.slot)
        } else {
            Loc::Reg(b.reg.unwrap_or(0))
        }
    }

    fn binding_kind(&self, s: ScopeId, i: u32) -> BKind {
        self.scope(s).bindings[i as usize].kind
    }

    /// Does reading binding `(s, i)` at `node` need a TDZ check?
    fn needs_tdz(&self, s: ScopeId, i: u32, at: Option<NodeId>) -> bool {
        let b = &self.scope(s).bindings[i as usize];
        if b.kind == BKind::This {
            let owner = self.scope(s).func;
            return self.derived.contains(&owner);
        }
        if !b.kind.lexical() {
            return false;
        }
        let sc = self.scope(s);
        if sc.kind == SKind::Switch || sc.func != self.fs.func {
            return true;
        }
        match at {
            Some(n) => self.ast.node(n).span.start < b.decl_end || b.decl_end == 0,
            None => true,
        }
    }

    fn binding_name_const(&mut self, s: ScopeId, i: u32) -> u32 {
        match self.scope(s).bindings[i as usize].name {
            BName::Id(n) => self.name_const(n),
            BName::This => self.str_const("this"),
            BName::NewTarget => self.str_const("new.target"),
            BName::Default => self.str_const("*default*"),
        }
    }

    fn read_binding(&mut self, s: ScopeId, i: u32, at: Option<NodeId>, dst: Reg) {
        let check = self.needs_tdz(s, i, at);
        match self.loc(s, i) {
            Loc::Env(hops, slot) => {
                if self.binding_kind(s, i) == BKind::Import {
                    let name = self.binding_name_const(s, i);
                    self.emit(Op::GetImport {
                        dst,
                        hops,
                        slot,
                        name,
                    });
                } else if check {
                    let name = self.binding_name_const(s, i);
                    self.emit(Op::GetEnvChecked {
                        dst,
                        hops,
                        slot,
                        name,
                    });
                } else {
                    self.emit(Op::GetEnv { dst, hops, slot });
                }
            }
            Loc::Reg(r) => {
                if r != dst {
                    self.emit(Op::Mov { dst, src: r });
                }
                if check {
                    let name = self.binding_name_const(s, i);
                    self.emit(Op::CheckTdz { reg: dst, name });
                }
            }
        }
    }

    /// Store `src` into binding `(s, i)`: `init` for declarations, otherwise an assignment
    /// (TDZ and constness apply).
    fn write_binding(&mut self, s: ScopeId, i: u32, at: Option<NodeId>, src: Reg, init: bool) {
        let kind = self.binding_kind(s, i);
        if !init {
            if kind.immutable() {
                let m = self.mark();
                let t = self.reg();
                self.read_binding(s, i, at, t);
                self.release(m);
                let name = self.binding_name_const(s, i);
                self.emit(Op::ThrowConst { name });
                return;
            }
            if kind == BKind::FnName {
                if self.fs.strict {
                    let name = self.binding_name_const(s, i);
                    self.emit(Op::ThrowConst { name });
                }
                return;
            }
        }
        let check = !init && self.needs_tdz(s, i, at);
        match self.loc(s, i) {
            Loc::Env(hops, slot) => {
                if check {
                    let name = self.binding_name_const(s, i);
                    self.emit(Op::SetEnvChecked {
                        src,
                        hops,
                        slot,
                        name,
                    });
                } else {
                    self.emit(Op::SetEnv { src, hops, slot });
                }
            }
            Loc::Reg(r) => {
                if check {
                    let name = self.binding_name_const(s, i);
                    self.emit(Op::CheckTdz { reg: r, name });
                }
                if r != src {
                    self.emit(Op::Mov { dst: r, src });
                }
            }
        }
    }

    fn res_of(&self, node: NodeId) -> Res {
        self.an.res.get(&node).copied().unwrap_or(Res::Dynamic)
    }

    fn ident_name(&self, node: NodeId) -> Option<Name> {
        match self.ast.node(node).kind {
            NodeKind::Identifier { name } => Some(name),
            _ => None,
        }
    }

    /// Read identifier `node` into `dst`.
    fn ident_read(&mut self, node: NodeId, name: Name, dst: Reg) {
        match self.res_of(node) {
            Res::Local(s, i) => self.read_binding(s, i, Some(node), dst),
            Res::Global => {
                let n = self.name_const(name);
                self.emit(Op::GetGlobal {
                    dst,
                    name: n,
                    ic: 0,
                });
            }
            Res::Dynamic => {
                let n = self.name_const(name);
                self.emit(Op::GetName { dst, name: n });
            }
        }
    }

    /// Assign `src` to identifier `node`.
    fn ident_write(&mut self, node: NodeId, name: Name, src: Reg) {
        let strict = self.fs.strict;
        match self.res_of(node) {
            Res::Local(s, i) => self.write_binding(s, i, Some(node), src, false),
            Res::Global => {
                let n = self.name_const(name);
                self.emit(Op::SetGlobal {
                    src,
                    name: n,
                    strict,
                    ic: 0,
                });
            }
            Res::Dynamic => {
                let n = self.name_const(name);
                self.emit(Op::SetName {
                    src,
                    name: n,
                    strict,
                });
            }
        }
    }

    /// Initialise the binding declared by identifier `node` (`lexical`: let/const/class).
    fn ident_init(&mut self, node: NodeId, name: Name, src: Reg, lexical: bool) {
        match self.res_of(node) {
            Res::Local(s, i) => self.write_binding(s, i, Some(node), src, true),
            Res::Global => {
                let n = self.name_const(name);
                if lexical {
                    self.emit(Op::InitGlobalLex { src, name: n });
                } else {
                    let strict = self.fs.strict;
                    self.emit(Op::SetGlobal {
                        src,
                        name: n,
                        strict,
                        ic: 0,
                    });
                }
            }
            Res::Dynamic => {
                let n = self.name_const(name);
                let strict = self.fs.strict;
                self.emit(Op::SetName {
                    src,
                    name: n,
                    strict,
                });
            }
        }
    }

    /// `this` at `node` into `dst`.
    fn emit_this(&mut self, node: NodeId, dst: Reg) {
        match self.an.meta.get(&node).copied() {
            Some(scope::MetaRes::Binding(s, i)) => self.read_binding(s, i, None, dst),
            _ => self.emit(Op::This { dst }),
        }
    }

    // ---- functions ----

    /// Compile the code of a function node; returns its child index in the current code.
    fn function_child(
        &mut self,
        node: NodeId,
        kind_override: Option<CodeKind>,
        name: Option<Vec<u16>>,
    ) -> u32 {
        let code = self.compile_function(node, kind_override, name);
        let i = self.fs.children.len() as u32;
        self.fs.children.push(code);
        i
    }

    fn push_child(&mut self, code: CodeRef) -> u32 {
        let i = self.fs.children.len() as u32;
        self.fs.children.push(code);
        i
    }

    fn compile_function(
        &mut self,
        node: NodeId,
        kind_override: Option<CodeKind>,
        name: Option<Vec<u16>>,
    ) -> CodeRef {
        let NodeKind::Function(f) = self.ast.node(node).kind else {
            return self.stub_code(CodeKind::Unsupported, Value::UNDEFINED, 0);
        };
        let name_v = match name {
            Some(units) => Value::string(self.rt.heap.intern(&units)),
            None => match f.id.and_then(|id| self.ident_name(id)) {
                Some(n) => {
                    let s = self.ast.name(n).to_string();
                    Value::string(self.rt.heap.intern_str(&s))
                }
                None => Value::UNDEFINED,
            },
        };
        let length = param_length(self.ast, &f);
        let span = self.ast.node(node).span;
        // The function: in this analysis (eager), or in the script's scope table (lazy; a
        // re-parsed function's nested functions are not in its analysis).
        let target = if self.lazy {
            let script = self.lazy_script();
            script
                .table
                .func_at(span.start)
                .map(|g| (NONE, Some((script, g))))
        } else {
            self.an.func_of.get(&node).map(|&fid| (fid, None))
        };
        let Some((fid, table)) = target else {
            let c = self.stub_code(CodeKind::Unsupported, name_v, length);
            self.set_source(c, span.start, span.end);
            return c;
        };
        if !self.descend() {
            return self.stub_code(CodeKind::Unsupported, name_v, length);
        }
        let fi_strict = match &table {
            Some((script, g)) => script.table.func_strict(*g),
            None => self.an.funcs.get(fid as usize).is_some_and(|fi| fi.strict),
        };
        let strict = fi_strict || matches!(kind_override, Some(k) if k.is_class());
        let kind = kind_override.unwrap_or(if f.flags.contains(FnFlags::ARROW) {
            CodeKind::Arrow
        } else if f.flags.contains(FnFlags::METHOD) {
            CodeKind::Method
        } else {
            CodeKind::Normal
        });
        if kind == CodeKind::ClassDerived {
            match &table {
                Some((script, g)) => script.table.set_derived(*g),
                None => {
                    self.derived.insert(fid);
                }
            }
        }
        let flavor = match (
            f.flags.contains(FnFlags::ASYNC),
            f.flags.contains(FnFlags::GENERATOR),
        ) {
            (false, false) => Flavor::Normal,
            (false, true) => Flavor::Generator,
            (true, false) => Flavor::Async,
            (true, true) => Flavor::AsyncGenerator,
        };
        let mut eval_ctx = match kind {
            CodeKind::Arrow => self.fs.eval_ctx,
            CodeKind::Normal => scope::EVAL_NEW_TARGET,
            CodeKind::ClassDerived => {
                scope::EVAL_NEW_TARGET | scope::EVAL_SUPER_PROP | scope::EVAL_SUPER_CALL
            }
            _ => scope::EVAL_NEW_TARGET | scope::EVAL_SUPER_PROP,
        };
        if std::mem::take(&mut self.synth_init) {
            eval_ctx |= scope::EVAL_NO_ARGUMENTS;
        }
        let source = Some((self.source.clone(), span.start, span.end));
        let code = if let Some((script, func)) = table {
            // A stub that compiles its body on first use (`lazy::ensure_compiled`).
            let lazy = lazy::LazyFn {
                start: span.start,
                end: span.end,
                syntax: lazy::syntax_of(self.ast, node, f.flags),
                flags: f.flags.0,
                scope: script.table.func_scope(func),
                func,
                depth: self.depth,
                body_hint: self.body_hint.take().map(Vec::into_boxed_slice),
                script,
            };
            {
                let mut code = empty_code(kind, name_v, length, self.module);
                code.flavor = flavor;
                code.strict = strict;
                code.eval_ctx = eval_ctx;
                code.source = source;
                code.lazy = Some(Box::new(lazy));
                self.rt.heap.alloc_code(code)
            }
        } else {
            let mut code = self.function_code(
                node, &f, fid, kind, flavor, strict, eval_ctx, name_v, length,
            );
            code.source = source;
            self.rt.heap.alloc_code(code)
        };
        self.ascend();
        code
    }

    /// The scope table of this script (built from the analysis on first use).
    fn lazy_script(&mut self) -> Rc<lazy::LazyScript> {
        if let Some(s) = &self.script {
            return Rc::clone(s);
        }
        let s = Rc::new(lazy::LazyScript::new(
            self.rt,
            self.ast,
            &self.an,
            self.source.clone(),
            self.module,
        ));
        self.script = Some(Rc::clone(&s));
        s
    }

    /// Emit the body of function `node` (analysis function `fid`) into a new [`Code`]
    /// (without source text; the caller sets it).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn function_code(
        &mut self,
        node: NodeId,
        f: &Function,
        fid: FuncId,
        kind: CodeKind,
        flavor: Flavor,
        strict: bool,
        eval_ctx: u8,
        name_v: Value,
        length: u16,
    ) -> Code {
        let (fscope, uses_args, tainted) = match self.an.funcs.get(fid as usize) {
            Some(fi) => (fi.scope, fi.uses_args, fi.tainted),
            None => (0, false, false),
        };
        let params = self.ast.list(f.params);
        let nparams = params
            .iter()
            .filter(|&&p| !matches!(self.ast.node(p).kind, NodeKind::Rest { .. }))
            .count();
        let has_rest = params.len() != nparams;
        let mut fs = Fs::new(fid, kind, strict, fscope);
        fs.flavor = flavor;
        fs.eval_ctx = eval_ctx;
        fs.next_reg = nparams as u32;
        fs.max_reg = nparams as u32;
        let outer = std::mem::replace(&mut self.fs, fs);
        // The function scope's parent chain starts where the closure is created.
        self.function_body(node, f, fscope, kind);
        let keeps = uses_args || has_rest || tainted;
        let code = self.build_code(name_v, nparams as u16, length, keeps, None);
        self.fs = outer;
        code
    }

    fn stub_code(&mut self, kind: CodeKind, name: Value, length: u16) -> CodeRef {
        let code = empty_code(kind, name, length, self.module);
        self.rt.heap.alloc_code(code)
    }

    fn set_source(&mut self, c: CodeRef, start: u32, end: u32) {
        let src = self.source.clone();
        if let Some(code) = self.rt.heap.codes.get_mut(c.0) {
            code.source = Some((src, start, end));
        }
    }

    /// Build the [`Code`] of the current function state.
    fn finish_code(
        &mut self,
        name: Value,
        nparams: u16,
        length: u16,
        keeps_args: bool,
        span: Option<(u32, u32)>,
    ) -> CodeRef {
        let code = self.build_code(name, nparams, length, keeps_args, span);
        self.rt.heap.alloc_code(code)
    }

    /// [`Self::finish_code`] without allocating.
    fn build_code(
        &mut self,
        name: Value,
        nparams: u16,
        length: u16,
        keeps_args: bool,
        span: Option<(u32, u32)>,
    ) -> Code {
        self.patch_all();
        let fs = &mut self.fs;
        let template_cache = vec![Value::UNDEFINED; fs.templates.len()];
        let mut ops = std::mem::take(&mut fs.ops);
        let nics = crate::vm::bytecode::assign_inline_caches(&mut ops);
        Code {
            ops: Rc::from(ops),
            ics: vec![crate::vm::bytecode::Ic::Empty; nics],
            consts: std::mem::take(&mut fs.consts),
            children: std::mem::take(&mut fs.children),
            handlers: std::mem::take(&mut fs.handlers),
            scopes: std::mem::take(&mut fs.descs),
            templates: std::mem::take(&mut fs.templates),
            template_cache,
            nregs: fs.max_reg.max(1).min(u16::MAX as u32) as u16,
            nparams,
            length,
            name,
            kind: fs.kind,
            flavor: fs.flavor,
            strict: fs.strict,
            keeps_args,
            mapped_args: std::mem::take(&mut fs.mapped_args).into_boxed_slice(),
            eval_ctx: fs.eval_ctx,
            source: span.map(|(s, e)| (self.source.clone(), s, e)),
            module: self.module,
            lazy: None,
        }
    }

    /// Prologue, parameters, hoisting and body of a function.
    fn function_body(&mut self, node: NodeId, f: &Function, fscope: ScopeId, kind: CodeKind) {
        let _ = node;
        self.enter_scope(fscope);
        let params: Vec<NodeId> = self.ast.list(f.params).to_vec();
        if self.an.funcs[self.fs.func as usize].mapped_args {
            let sc = self.scope(fscope);
            self.fs.mapped_args = (0..params.len())
                .map(|i| {
                    sc.bindings
                        .iter()
                        .find(|b| b.param == Some(i as u16))
                        .map_or(u32::MAX, |b| u32::from(b.slot))
                })
                .collect();
        }
        let body_hint = self.body_hint.take();
        self.init_pseudo(fscope, kind == CodeKind::ClassDerived);
        if kind == CodeKind::ClassBase {
            let m = self.mark();
            let t = self.reg();
            self.emit(Op::This { dst: t });
            self.emit(Op::InitFields { this: t });
            self.release(m);
        }
        // Parameters.
        for (i, &p) in params.iter().enumerate() {
            let i = i as Reg;
            match self.ast.node(p).kind {
                NodeKind::Identifier { name } => {
                    // Only the effective (last) duplicate is the binding; it lives in its
                    // register unless captured, then it is copied to its slot.
                    if let Some(b) = self.scope(fscope).find(BName::Id(name)) {
                        let binding = &self.scope(fscope).bindings[b as usize];
                        if binding.param == Some(i) && binding.captured {
                            self.write_binding(fscope, b, Some(p), i, true);
                        }
                    } else {
                        self.ident_init(p, name, i, false);
                    }
                }
                NodeKind::Rest { argument } => {
                    let m = self.mark();
                    let t = self.reg();
                    self.emit(Op::Rest { dst: t, from: i });
                    self.pattern_init(argument, t, false);
                    self.release(m);
                }
                _ => self.pattern_init(p, i, false),
            }
        }
        self.init_vars(fscope);
        let body: Vec<NodeId> = self.ast.list(f.body).to_vec();
        if f.flags.contains(FnFlags::EXPRESSION_BODY) {
            let m = self.mark();
            let r = self.reg();
            if let Some(&e) = body.first() {
                self.expr_named(e, r, body_hint.as_deref());
            }
            self.emit(Op::Ret { src: r });
            self.release(m);
        } else {
            self.hoist_functions(&body);
            if self.fs.flavor.is_generator() {
                self.emit(Op::InitialYield);
            }
            for &s in &body {
                self.stmt(s);
            }
            let r = self.reg();
            self.emit(Op::Undef { dst: r });
            self.emit(Op::Ret { src: r });
        }
    }

    /// Binding indices of scope `s` in emission order: slot bindings by slot, then
    /// register bindings. (A lazily compiled function's analysis may hold its bindings in
    /// another order than the whole-script one; this order is the same for both.)
    fn binding_order(&self, s: ScopeId) -> Vec<usize> {
        let b = &self.scope(s).bindings;
        let mut slots: Vec<(u16, usize)> = b
            .iter()
            .enumerate()
            .filter(|(_, b)| b.captured)
            .map(|(i, b)| (b.slot, i))
            .collect();
        slots.sort_unstable();
        let regs = b
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.captured)
            .map(|(i, _)| i);
        slots.into_iter().map(|(_, i)| i).chain(regs).collect()
    }

    /// Initialise `this`, `new.target`, `arguments` and function-name pseudo-bindings.
    fn init_pseudo(&mut self, s: ScopeId, derived: bool) {
        for i in self.binding_order(s) {
            let (kind, args_init) = {
                let b = &self.scope(s).bindings[i];
                (b.kind, b.args_init)
            };
            let m = self.mark();
            let t = self.reg();
            let store = match kind {
                BKind::This => {
                    if derived {
                        false
                    } else {
                        self.emit(Op::This { dst: t });
                        true
                    }
                }
                BKind::NewTarget => {
                    self.emit(Op::NewTarget { dst: t });
                    true
                }
                BKind::Arguments => {
                    self.emit(Op::Args { dst: t });
                    true
                }
                BKind::Var if args_init => {
                    self.emit(Op::Args { dst: t });
                    true
                }
                BKind::FnName => {
                    self.emit(Op::Callee { dst: t });
                    true
                }
                _ => false,
            };
            if store {
                self.write_binding(s, i as u32, None, t, true);
            }
            self.release(m);
        }
    }

    /// `var` bindings in environment slots start as `undefined` (slots start empty).
    fn init_vars(&mut self, s: ScopeId) {
        let m = self.mark();
        let mut t = None;
        for i in self.binding_order(s) {
            let (kind, captured, args_init) = {
                let b = &self.scope(s).bindings[i];
                (b.kind, b.captured, b.args_init)
            };
            if captured && matches!(kind, BKind::Var | BKind::Func) && !args_init {
                let r = match t {
                    Some(r) => r,
                    None => {
                        let r = self.reg();
                        self.emit(Op::Undef { dst: r });
                        t = Some(r);
                        r
                    }
                };
                self.write_binding(s, i as u32, None, r, true);
            }
        }
        self.release(m);
    }

    /// Create the closures of the function declarations directly in `stmts`.
    fn hoist_functions(&mut self, stmts: &[NodeId]) {
        for &st in stmts {
            let mut s = st;
            // Annex B: labelled function declarations.
            let mut guard = 0;
            while let NodeKind::Labeled { body, .. } = self.ast.node(s).kind {
                s = body;
                guard += 1;
                if guard > 10_000 {
                    break;
                }
            }
            match self.ast.node(s).kind {
                NodeKind::ExportNamed {
                    declaration: Some(d),
                    ..
                } => s = d,
                NodeKind::ExportDefault { value }
                    if scope::default_binding_kind(self.ast, value).is_none() =>
                {
                    s = value
                }
                _ => {}
            }
            if let NodeKind::Function(f) = self.ast.node(s).kind {
                if f.flags.contains(FnFlags::DECLARATION) {
                    self.hoist_one(s);
                }
            }
        }
    }

    fn hoist_one(&mut self, s: NodeId) {
        if !self.fs.hoisted.insert(s) {
            return;
        }
        let m = self.mark();
        let t = self.reg();
        let idx = self.function_child(s, None, None);
        self.emit(Op::Closure { dst: t, idx });
        match self.res_of(s) {
            Res::Local(sc, i) => self.write_binding(sc, i, None, t, true),
            Res::Global | Res::Dynamic => {
                // Top-level functions are declared by the prologue.
            }
        }
        self.release(m);
    }

    // ---- top level ----

    fn top_level(&mut self, mode: Mode) {
        let root = self.ast.root();
        let NodeKind::Program { body } = self.ast.node(root).kind else {
            return;
        };
        let body: Vec<NodeId> = self.ast.list(body).to_vec();
        let completion = self.reg();
        self.emit(Op::Undef { dst: completion });
        self.fs.completion = Some(completion);
        let top_scope = 0;
        self.enter_scope(top_scope);
        self.init_pseudo(top_scope, false);
        let script = matches!(mode, Mode::Script);
        let sloppy_eval = matches!(self.scope(0).kind, SKind::Eval { strict: false });
        let vars = self.an.top.vars.clone();
        let funcs = self.an.top.funcs.clone();
        let lex = self.an.top.lex.clone();
        let m = self.mark();
        let t = self.reg();
        if script {
            // GlobalDeclarationInstantiation: checks first, then creation.
            for &(n, _) in &lex {
                let name = self.name_const(n);
                self.emit(Op::DeclareGlobal {
                    src: t,
                    name,
                    kind: 5,
                });
            }
            for &f in &funcs {
                if let Some(n) = self.func_decl_name(f) {
                    let name = self.name_const(n);
                    self.emit(Op::DeclareGlobal {
                        src: t,
                        name,
                        kind: 6,
                    });
                }
            }
            for &n in &vars {
                let name = self.name_const(n);
                self.emit(Op::DeclareGlobal {
                    src: t,
                    name,
                    kind: 4,
                });
            }
        }
        if script || sloppy_eval {
            let mut fnames = Vec::new();
            for &f in &funcs {
                if let Some(n) = self.func_decl_name(f) {
                    fnames.push(n);
                }
            }
            for &n in &vars {
                if fnames.contains(&n) {
                    continue;
                }
                let name = self.name_const(n);
                self.emit(Op::Undef { dst: t });
                if script {
                    self.emit(Op::DeclareGlobal {
                        src: t,
                        name,
                        kind: 0,
                    });
                } else {
                    self.emit(Op::DeclareName {
                        src: t,
                        name,
                        kind: 0,
                    });
                }
            }
            // Later declarations of the same function name win.
            for (k, &f) in funcs.iter().enumerate() {
                let Some(n) = self.func_decl_name(f) else {
                    continue;
                };
                if funcs[k + 1..]
                    .iter()
                    .any(|&g| self.func_decl_name(g) == Some(n))
                {
                    continue;
                }
                self.fs.hoisted.insert(f);
                let idx = self.function_child(f, None, None);
                self.emit(Op::Closure { dst: t, idx });
                let name = self.name_const(n);
                if script {
                    self.emit(Op::DeclareGlobal {
                        src: t,
                        name,
                        kind: 1,
                    });
                } else {
                    self.emit(Op::DeclareName {
                        src: t,
                        name,
                        kind: 1,
                    });
                }
            }
            if script {
                for &(n, c) in &lex {
                    let name = self.name_const(n);
                    self.emit(Op::DeclareGlobal {
                        src: t,
                        name,
                        kind: if c { 3 } else { 2 },
                    });
                }
            }
        }
        self.release(m);
        self.init_vars(top_scope);
        self.hoist_functions(&body);
        for &s in &body {
            self.stmt(s);
        }
        self.emit(Op::Ret { src: completion });
    }

    fn func_decl_name(&self, f: NodeId) -> Option<Name> {
        match self.ast.node(f).kind {
            NodeKind::Function(func) => func.id.and_then(|id| self.ident_name(id)),
            _ => None,
        }
    }
}

/// A code object without bytecode (an uncallable stub, or a lazy one before its first use).
fn empty_code(kind: CodeKind, name: Value, length: u16, module: u32) -> Code {
    Code {
        ops: Rc::from(Vec::<Op>::new()),
        consts: Vec::new(),
        children: Vec::new(),
        handlers: Vec::new(),
        scopes: Vec::new(),
        templates: Vec::new(),
        template_cache: Vec::new(),
        ics: Vec::new(),
        nregs: 1,
        nparams: 0,
        length,
        name,
        kind,
        flavor: Flavor::Normal,
        strict: true,
        keeps_args: false,
        mapped_args: Box::new([]),
        eval_ctx: 0,
        source: None,
        module,
        lazy: None,
    }
}

/// `length` of a function: parameters before the first default or rest.
fn param_length(ast: &Ast, f: &Function) -> u16 {
    let mut n = 0u16;
    for &p in ast.list(f.params) {
        match ast.node(p).kind {
            NodeKind::AssignPattern { .. } | NodeKind::Rest { .. } => break,
            _ => n = n.saturating_add(1),
        }
    }
    n
}
