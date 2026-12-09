//! Scope analysis (phase-4 design §5.3): one iterative pass over the tree declares bindings
//! and records references; resolution afterwards decides, per binding, whether it lives in a
//! register or an environment slot, and per reference, how it is reached.
//!
//! A function that contains a direct `eval` or a `with` statement anywhere inside it
//! (including nested functions) is *tainted*: every binding of its scopes goes to a named
//! environment slot so dynamic lookups can find it.

use std::collections::HashMap;

use crate::ast::{Ast, DeclKind, FnFlags, Name, NodeId, NodeKind};

pub(crate) type ScopeId = u32;
pub(crate) type FuncId = u32;

/// Name of a binding: an identifier or a pseudo-binding.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum BName {
    Id(Name),
    This,
    NewTarget,
    /// The `*default*` binding of `export default <expression>`.
    Default,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BKind {
    Var,
    Let,
    Const,
    Class,
    Func,
    Param,
    Catch,
    /// Name of a function expression inside the function (immutable, sloppy writes ignored).
    FnName,
    /// Name of a class inside the class (immutable).
    ClassInner,
    This,
    NewTarget,
    Arguments,
    /// An import binding (module scope; reads go through the import cell).
    Import,
}

impl BKind {
    pub(crate) fn lexical(self) -> bool {
        matches!(
            self,
            BKind::Let | BKind::Const | BKind::Class | BKind::ClassInner
        )
    }

    pub(crate) fn immutable(self) -> bool {
        matches!(self, BKind::Const | BKind::ClassInner | BKind::Import)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Binding {
    pub(crate) name: BName,
    pub(crate) kind: BKind,
    pub(crate) captured: bool,
    /// Environment slot (when captured).
    pub(crate) slot: u16,
    /// Register (when not captured), assigned during emission.
    pub(crate) reg: Option<u16>,
    /// Parameter position for simple parameters.
    pub(crate) param: Option<u16>,
    /// End of the declaration in the source (TDZ checks after it can be skipped).
    pub(crate) decl_end: u32,
    /// `var arguments` that receives the arguments object.
    pub(crate) args_init: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SKind {
    Script,
    Module,
    Eval { strict: bool },
    Function,
    Block,
    Switch,
    Catch,
    Class,
    With,
    ForHead,
}

pub(crate) struct Scope {
    pub(crate) kind: SKind,
    pub(crate) parent: Option<ScopeId>,
    pub(crate) func: FuncId,
    pub(crate) bindings: Vec<Binding>,
    pub(crate) has_env: bool,
    pub(crate) materialized: bool,
    pub(crate) nslots: u16,
}

impl Scope {
    pub(crate) fn find(&self, n: BName) -> Option<u32> {
        // Later declarations of a duplicate parameter win; search from the end.
        self.bindings
            .iter()
            .rposition(|b| b.name == n)
            .map(|i| i as u32)
    }
}

pub(crate) struct FuncInfo {
    pub(crate) node: Option<NodeId>,
    pub(crate) scope: ScopeId,
    pub(crate) parent: Option<FuncId>,
    pub(crate) arrow: bool,
    pub(crate) strict: bool,
    /// Contains a direct `eval` or `with` (itself or nested).
    pub(crate) tainted: bool,
    /// Contains a direct eval in its own body (not nested functions).
    pub(crate) has_eval: bool,
    /// A sloppy direct eval may add `var`s to this function's variable scope.
    pub(crate) sloppy_eval: bool,
    pub(crate) has_with: bool,
    pub(crate) uses_args: bool,
    /// Sloppy function with simple parameters that uses `arguments`: the parameters live
    /// in environment slots so the arguments object can alias them.
    pub(crate) mapped_args: bool,
}

/// How a reference reaches its binding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Res {
    Local(ScopeId, u32),
    Global,
    Dynamic,
}

/// How `this` / `new.target` is reached.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MetaRes {
    /// The current frame's value.
    Frame,
    /// A pseudo-binding of an enclosing function.
    Binding(ScopeId, u32),
}

/// Declarations of the top level of a script or sloppy eval, created at run time.
#[derive(Default)]
pub(crate) struct TopDecls {
    pub(crate) vars: Vec<Name>,
    pub(crate) funcs: Vec<NodeId>,
    /// `let`/`const`/`class` (script only): name and constness.
    pub(crate) lex: Vec<(Name, bool)>,
}

pub(crate) struct Analysis {
    pub(crate) scopes: Vec<Scope>,
    pub(crate) funcs: Vec<FuncInfo>,
    pub(crate) scope_of: HashMap<NodeId, ScopeId>,
    pub(crate) func_of: HashMap<NodeId, FuncId>,
    pub(crate) res: HashMap<NodeId, Res>,
    pub(crate) meta: HashMap<NodeId, MetaRes>,
    /// Sloppy block function declaration → the `var` binding it also assigns (Annex B.3.3).
    pub(crate) annexb: HashMap<NodeId, Res>,
    pub(crate) top: TopDecls,
    pub(crate) arguments_name: Option<Name>,
}

struct Ref {
    node: NodeId,
    scope: ScopeId,
    name: Name,
}

struct MetaRef {
    node: NodeId,
    scope: ScopeId,
    name: BName,
    write: bool,
}

enum Task {
    Visit(NodeId),
    Leave(ScopeId, FuncId),
    FuncDone(FuncId, NodeId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Script,
    Module,
    /// `ctx`: what the calling code allows inside a direct eval ([`EVAL_NEW_TARGET`] …).
    Eval {
        strict: bool,
        ctx: u8,
    },
}

/// `new.target` is allowed in the eval code.
pub(crate) const EVAL_NEW_TARGET: u8 = 1;
/// `super.x` is allowed.
pub(crate) const EVAL_SUPER_PROP: u8 = 2;
/// `super()` is allowed.
pub(crate) const EVAL_SUPER_CALL: u8 = 4;
/// `arguments` is an early error (class field initializers and static blocks).
pub(crate) const EVAL_NO_ARGUMENTS: u8 = 8;

struct Builder<'a> {
    ast: &'a Ast,
    a: Analysis,
    refs: Vec<Ref>,
    metas: Vec<MetaRef>,
    annexb_pending: Vec<(NodeId, ScopeId, Name)>,
    scope: ScopeId,
    func: FuncId,
    tasks: Vec<Task>,
    kids: Vec<NodeId>,
    /// Scopes and functions below these ids were analysed before (the enclosing scopes of
    /// a lazily compiled function): their storage is fixed.
    frozen_scopes: usize,
    frozen_funcs: usize,
    /// The function analysed alone (lazy compilation): its declaration binds outside.
    root: Option<NodeId>,
}

/// Storage of one scope of a lazily compiled function as the whole-script analysis
/// decided it: its slot bindings (name, kind, slot, `args_init`) and whether it has an
/// environment.
pub(crate) struct FixedScope {
    pub(crate) has_env: bool,
    pub(crate) slots: Vec<(BName, BKind, u16, bool)>,
}

/// What the whole-script analysis decided about a lazily compiled function: facts that
/// depend on its nested functions, whose bodies a re-parse skips.
pub(crate) struct Fixed {
    pub(crate) tainted: bool,
    pub(crate) uses_args: bool,
    pub(crate) mapped_args: bool,
    /// Its own scopes, in creation order.
    pub(crate) scopes: Vec<FixedScope>,
}

/// Analyse function `f` of a re-parsed `ast` alone (lazy compilation, phase-4 design
/// §5.3). `scopes`/`funcs` are its enclosing scopes and their functions as the analysis of
/// the whole script left them (only bindings that are environment slots; parents point to
/// earlier entries); `at` is the scope `f` is in. The function gets function id
/// `funcs.len()` and its scopes ids from `scopes.len()`. Nested functions are opaque (only
/// a declaration's binding is seen): which bindings live in slots, and the other facts
/// nested code decides, come from `fixed`. `None` when `fixed` does not fit the function.
pub(crate) fn analyze_function(
    ast: &Ast,
    f: NodeId,
    scopes: Vec<Scope>,
    funcs: Vec<FuncInfo>,
    at: ScopeId,
    fixed: Fixed,
) -> Option<Analysis> {
    let func = scopes.get(at as usize).map_or(0, |s| s.func);
    let (frozen_scopes, frozen_funcs) = (scopes.len(), funcs.len());
    let mut b = Builder {
        ast,
        a: Analysis {
            scopes,
            funcs,
            scope_of: HashMap::new(),
            func_of: HashMap::new(),
            res: HashMap::new(),
            meta: HashMap::new(),
            annexb: HashMap::new(),
            top: TopDecls::default(),
            arguments_name: ast.names.lookup("arguments"),
        },
        refs: Vec::new(),
        metas: Vec::new(),
        annexb_pending: Vec::new(),
        scope: at,
        func,
        tasks: vec![Task::Visit(f)],
        kids: Vec::new(),
        frozen_scopes,
        frozen_funcs,
        root: Some(f),
    };
    b.run();
    b.finish();
    let mut a = b.a;
    let own = a.scopes.get_mut(frozen_scopes..)?;
    if own.len() != fixed.scopes.len() {
        return None;
    }
    let fi = a.funcs.get_mut(frozen_funcs)?;
    fi.tainted = fixed.tainted;
    fi.uses_args = fixed.uses_args;
    fi.mapped_args = fixed.mapped_args;
    let tainted = fixed.tainted;
    for (sc, fx) in own.iter_mut().zip(fixed.scopes) {
        for b in &mut sc.bindings {
            b.captured = false;
        }
        for &(name, kind, slot, args_init) in &fx.slots {
            let i = match sc.find(name) {
                Some(i) => i as usize,
                None => {
                    // A pseudo-binding nested code made (`this`, `arguments`, …).
                    sc.bindings.push(Binding {
                        name,
                        kind,
                        captured: false,
                        slot: 0,
                        reg: None,
                        param: None,
                        decl_end: 0,
                        args_init: false,
                    });
                    sc.bindings.len() - 1
                }
            };
            let b = sc.bindings.get_mut(i)?;
            b.captured = true;
            b.slot = slot;
            b.args_init |= args_init;
        }
        sc.nslots = fx.slots.len() as u16;
        sc.has_env = fx.has_env;
        sc.materialized = tainted || sc.kind == SKind::Module;
    }
    Some(a)
}

pub(crate) fn analyze(ast: &Ast, mode: Mode) -> Analysis {
    let strict = ast.is_strict() || matches!(mode, Mode::Eval { strict: true, .. } | Mode::Module);
    let kind = match mode {
        Mode::Script => SKind::Script,
        Mode::Module => SKind::Module,
        Mode::Eval { .. } => SKind::Eval { strict },
    };
    let arguments_name = ast.names.lookup("arguments");
    let mut b = Builder {
        ast,
        a: Analysis {
            scopes: Vec::new(),
            funcs: Vec::new(),
            scope_of: HashMap::new(),
            func_of: HashMap::new(),
            res: HashMap::new(),
            meta: HashMap::new(),
            annexb: HashMap::new(),
            top: TopDecls::default(),
            arguments_name,
        },
        refs: Vec::new(),
        metas: Vec::new(),
        annexb_pending: Vec::new(),
        scope: 0,
        func: 0,
        tasks: Vec::new(),
        kids: Vec::new(),
        frozen_scopes: 0,
        frozen_funcs: 0,
        root: None,
    };
    b.a.funcs.push(FuncInfo {
        node: None,
        scope: 0,
        parent: None,
        arrow: false,
        strict,
        tainted: false,
        has_eval: false,
        sloppy_eval: false,
        has_with: false,
        uses_args: false,
        mapped_args: false,
    });
    b.new_scope(kind, None);
    let root = ast.root();
    b.a.scope_of.insert(root, 0);
    if let NodeKind::Program { body } = ast.node(root).kind {
        for &s in ast.list(body).iter().rev() {
            b.tasks.push(Task::Visit(s));
        }
    }
    b.run();
    b.finish();
    b.a
}

impl Builder<'_> {
    fn new_scope(&mut self, kind: SKind, parent: Option<ScopeId>) -> ScopeId {
        let id = self.a.scopes.len() as ScopeId;
        self.a.scopes.push(Scope {
            kind,
            parent,
            func: self.func,
            bindings: Vec::new(),
            has_env: false,
            materialized: false,
            nslots: 0,
        });
        id
    }

    fn enter(&mut self, node: NodeId, kind: SKind) {
        let s = self.new_scope(kind, Some(self.scope));
        self.a.scope_of.insert(node, s);
        self.tasks.push(Task::Leave(self.scope, self.func));
        self.scope = s;
    }

    fn scope_mut(&mut self, s: ScopeId) -> &mut Scope {
        // Scope ids always come from `new_scope`.
        &mut self.a.scopes[s as usize]
    }

    fn func_mut(&mut self, f: FuncId) -> &mut FuncInfo {
        &mut self.a.funcs[f as usize]
    }

    fn strict(&self) -> bool {
        self.a.funcs[self.func as usize].strict
    }

    fn declare(&mut self, s: ScopeId, name: BName, kind: BKind, decl_end: u32) -> u32 {
        let sc = self.scope_mut(s);
        if let Some(i) = sc.find(name) {
            let b = &mut sc.bindings[i as usize];
            // A function declaration replaces a var/param of the same name; a later
            // function declaration replaces an earlier one.
            if kind == BKind::Func && matches!(b.kind, BKind::Var | BKind::Func) {
                b.kind = BKind::Func;
            }
            return i;
        }
        sc.bindings.push(Binding {
            name,
            kind,
            captured: false,
            slot: 0,
            reg: None,
            param: None,
            decl_end,
            args_init: false,
        });
        (sc.bindings.len() - 1) as u32
    }

    /// The scope `var` declarations of the current position go to.
    fn var_scope(&self) -> ScopeId {
        let mut s = self.scope;
        loop {
            let sc = &self.a.scopes[s as usize];
            match sc.kind {
                SKind::Function | SKind::Script | SKind::Module | SKind::Eval { .. } => return s,
                _ => match sc.parent {
                    Some(p) => s = p,
                    None => return s,
                },
            }
        }
    }

    fn declare_var(&mut self, name: Name, kind: BKind) {
        let vs = self.var_scope();
        match self.a.scopes[vs as usize].kind {
            SKind::Script | SKind::Eval { strict: false } => {
                if !self.a.top.vars.contains(&name) {
                    self.a.top.vars.push(name);
                }
            }
            _ => {
                self.declare(vs, BName::Id(name), kind, 0);
            }
        }
    }

    fn declare_lexical(&mut self, name: Name, kind: BKind, decl_end: u32) {
        let s = self.scope;
        if self.a.scopes[s as usize].kind == SKind::Script {
            let c = matches!(kind, BKind::Const);
            self.a.top.lex.push((name, c));
            return;
        }
        self.declare(s, BName::Id(name), kind, decl_end);
    }

    fn run(&mut self) {
        while let Some(t) = self.tasks.pop() {
            match t {
                Task::Leave(s, f) => {
                    self.scope = s;
                    self.func = f;
                }
                Task::FuncDone(f, node) => self.func_done(f, node),
                Task::Visit(n) => self.visit(n),
            }
        }
    }

    fn push_kids(&mut self, n: NodeId) {
        self.kids.clear();
        self.ast.children(n, &mut self.kids);
        for i in (0..self.kids.len()).rev() {
            let k = self.kids[i];
            self.tasks.push(Task::Visit(k));
        }
    }

    fn visit(&mut self, n: NodeId) {
        let ast = self.ast;
        let node = ast.node(n);
        match node.kind {
            NodeKind::Identifier { name } | NodeKind::PrivateName { name } => self.refs.push(Ref {
                node: n,
                scope: self.scope,
                name,
            }),
            NodeKind::This => self.metas.push(MetaRef {
                node: n,
                scope: self.scope,
                name: BName::This,
                write: false,
            }),
            NodeKind::Super => self.metas.push(MetaRef {
                node: n,
                scope: self.scope,
                name: BName::This,
                write: false,
            }),
            NodeKind::MetaProperty { meta } => {
                if meta == crate::ast::MetaKind::NewTarget {
                    self.metas.push(MetaRef {
                        node: n,
                        scope: self.scope,
                        name: BName::NewTarget,
                        write: false,
                    });
                }
            }
            NodeKind::Import { specifiers, .. } => {
                for &sp in ast.list(specifiers) {
                    let local = match ast.node(sp).kind {
                        NodeKind::ImportSpecifier { local, .. }
                        | NodeKind::ImportDefault { local }
                        | NodeKind::ImportNamespace { local } => local,
                        _ => continue,
                    };
                    if let NodeKind::Identifier { name } = ast.node(local).kind {
                        let s = self.scope;
                        self.declare(s, BName::Id(name), BKind::Import, 0);
                    }
                }
            }
            NodeKind::ExportNamed { declaration, .. } => {
                if let Some(d) = declaration {
                    self.tasks.push(Task::Visit(d));
                }
            }
            NodeKind::ExportAll { .. } => {}
            NodeKind::ExportDefault { value } => {
                self.tasks.push(Task::Visit(value));
                if let Some(kind) = default_binding_kind(ast, value) {
                    let s = self.scope;
                    self.declare(s, BName::Default, kind, node.span.end);
                }
            }
            NodeKind::Function(f) => self.visit_function(n, f),
            NodeKind::Class(c) => {
                if c.declaration {
                    if let Some(id) = c.id {
                        if let NodeKind::Identifier { name } = ast.node(id).kind {
                            self.declare_lexical(name, BKind::Class, node.span.end);
                            // The class node's own entry resolves the outer binding.
                            self.refs.push(Ref {
                                node: n,
                                scope: self.scope,
                                name,
                            });
                        }
                    }
                }
                self.enter(n, SKind::Class);
                if let Some(id) = c.id {
                    if let NodeKind::Identifier { name } = ast.node(id).kind {
                        let s = self.scope;
                        self.declare(s, BName::Id(name), BKind::ClassInner, node.span.end);
                    }
                }
                // Private names: immutable bindings initialised before anything runs.
                for &m in ast.list(c.body) {
                    let key = match ast.node(m).kind {
                        NodeKind::Method { key, .. } | NodeKind::Field { key, .. } => key,
                        _ => continue,
                    };
                    if let NodeKind::PrivateName { name } = ast.node(key).kind {
                        let s = self.scope;
                        self.declare(s, BName::Id(name), BKind::Const, 0);
                    }
                }
                for &m in ast.list(c.body).iter().rev() {
                    self.tasks.push(Task::Visit(m));
                }
                if let Some(sc) = c.super_class {
                    self.tasks.push(Task::Visit(sc));
                }
            }
            NodeKind::Method {
                key,
                value,
                computed,
                ..
            } => {
                self.tasks.push(Task::Visit(value));
                if computed || matches!(ast.node(key).kind, NodeKind::PrivateName { .. }) {
                    self.tasks.push(Task::Visit(key));
                }
            }
            NodeKind::Field {
                key,
                value,
                computed,
                ..
            } => {
                if let Some(v) = value {
                    self.tasks.push(Task::Visit(v));
                }
                if computed || matches!(ast.node(key).kind, NodeKind::PrivateName { .. }) {
                    self.tasks.push(Task::Visit(key));
                }
            }
            NodeKind::Property {
                key,
                value,
                computed,
                ..
            } => {
                self.tasks.push(Task::Visit(value));
                if computed {
                    self.tasks.push(Task::Visit(key));
                }
            }
            NodeKind::Member {
                object,
                property,
                computed,
                ..
            } => {
                if computed || matches!(ast.node(property).kind, NodeKind::PrivateName { .. }) {
                    self.tasks.push(Task::Visit(property));
                }
                self.tasks.push(Task::Visit(object));
            }
            NodeKind::Call { callee, .. } => {
                if let NodeKind::Identifier { name } = ast.node(callee).kind {
                    if ast.name(name) == "eval" {
                        self.mark_eval();
                    }
                }
                if matches!(ast.node(callee).kind, NodeKind::Super) {
                    self.metas.push(MetaRef {
                        node: n,
                        scope: self.scope,
                        name: BName::This,
                        write: true,
                    });
                }
                self.push_kids(n);
            }
            NodeKind::VarDecl { kind, declarators } => {
                for &d in ast.list(declarators).iter().rev() {
                    if let NodeKind::Declarator { target, init } = ast.node(d).kind {
                        let end = ast.node(d).span.end;
                        let bk = match kind {
                            DeclKind::Var => BKind::Var,
                            DeclKind::Let => BKind::Let,
                            DeclKind::Const => BKind::Const,
                        };
                        if let Some(i) = init {
                            self.tasks.push(Task::Visit(i));
                        }
                        self.bind_pattern(target, bk, end);
                    }
                }
            }
            NodeKind::Block { body } => {
                self.enter(n, SKind::Block);
                for &s in ast.list(body).iter().rev() {
                    self.tasks.push(Task::Visit(s));
                }
            }
            NodeKind::Switch {
                discriminant,
                cases,
            } => {
                // The discriminant is evaluated outside the case block.
                self.enter(n, SKind::Switch);
                for &c in ast.list(cases).iter().rev() {
                    self.tasks.push(Task::Visit(c));
                }
                let s = self.scope;
                let parent = self.a.scopes[s as usize].parent;
                // Visit the discriminant in the parent scope.
                if let Some(p) = parent {
                    let f = self.func;
                    self.tasks.push(Task::Leave(s, f));
                    self.tasks.push(Task::Visit(discriminant));
                    self.tasks.push(Task::Leave(p, f));
                }
            }
            NodeKind::Catch { param, body } => {
                self.enter(n, SKind::Catch);
                self.tasks.push(Task::Visit(body));
                if let Some(p) = param {
                    self.bind_pattern(p, BKind::Catch, 0);
                }
            }
            NodeKind::For {
                init,
                test,
                update,
                body,
            } => {
                let lexical = init.is_some_and(|i| {
                    matches!(
                        ast.node(i).kind,
                        NodeKind::VarDecl {
                            kind: DeclKind::Let | DeclKind::Const,
                            ..
                        }
                    )
                });
                if lexical {
                    self.enter(n, SKind::ForHead);
                }
                self.tasks.push(Task::Visit(body));
                if let Some(u) = update {
                    self.tasks.push(Task::Visit(u));
                }
                if let Some(t) = test {
                    self.tasks.push(Task::Visit(t));
                }
                if let Some(i) = init {
                    self.tasks.push(Task::Visit(i));
                }
            }
            NodeKind::ForIn { left, right, body }
            | NodeKind::ForOf {
                left, right, body, ..
            } => {
                let lexical = matches!(
                    ast.node(left).kind,
                    NodeKind::VarDecl {
                        kind: DeclKind::Let | DeclKind::Const,
                        ..
                    }
                );
                // The right side is evaluated outside the per-iteration scope.
                if lexical {
                    let outer = self.scope;
                    let f = self.func;
                    self.enter(n, SKind::ForHead);
                    self.tasks.push(Task::Visit(body));
                    self.tasks.push(Task::Visit(left));
                    self.tasks.push(Task::Leave(self.scope, f));
                    self.tasks.push(Task::Visit(right));
                    self.tasks.push(Task::Leave(outer, f));
                } else {
                    self.tasks.push(Task::Visit(body));
                    self.tasks.push(Task::Visit(right));
                    self.tasks.push(Task::Visit(left));
                }
            }
            NodeKind::With { object, body } => {
                self.mark_with();
                // Object in the outer scope, body in a `with` scope.
                let outer = self.scope;
                let f = self.func;
                let w = self.new_scope(SKind::With, Some(outer));
                self.a.scope_of.insert(n, w);
                self.tasks.push(Task::Leave(outer, f));
                self.tasks.push(Task::Visit(body));
                self.tasks.push(Task::Leave(w, f));
                self.tasks.push(Task::Visit(object));
            }
            _ => self.push_kids(n),
        }
    }

    fn mark_eval(&mut self) {
        let f = self.func;
        let strict = self.strict();
        let fi = self.func_mut(f);
        fi.has_eval = true;
        if !strict && !fi.arrow {
            fi.sloppy_eval = true;
        }
        if !strict && fi.arrow {
            // A sloppy eval in an arrow declares vars in the arrow's own scope.
            fi.sloppy_eval = true;
        }
    }

    fn mark_with(&mut self) {
        let f = self.func;
        self.func_mut(f).has_with = true;
    }

    fn visit_function(&mut self, n: NodeId, f: crate::ast::Function) {
        let ast = self.ast;
        let node = ast.node(n);
        let fname = f.id.and_then(|id| match ast.node(id).kind {
            NodeKind::Identifier { name } => Some(name),
            _ => None,
        });
        if f.flags.contains(FnFlags::DECLARATION) && self.root != Some(n) {
            if let Some(name) = fname {
                self.declare_function(n, name, node.span.end);
                // The function node's own entry resolves the declared binding.
                self.refs.push(Ref {
                    node: n,
                    scope: self.scope,
                    name,
                });
            }
        }
        if self.root.is_some_and(|r| r != n) {
            // Lazy compilation: a nested function stays a stub.
            return;
        }
        let arrow = f.flags.contains(FnFlags::ARROW);
        let parent = self.func;
        let strict = f.flags.contains(FnFlags::STRICT) || self.strict();
        let fid = self.a.funcs.len() as FuncId;
        self.a.funcs.push(FuncInfo {
            node: Some(n),
            scope: 0,
            parent: Some(parent),
            arrow,
            strict,
            tainted: false,
            has_eval: false,
            sloppy_eval: false,
            has_with: false,
            uses_args: false,
            mapped_args: false,
        });
        self.a.func_of.insert(n, fid);
        self.tasks.push(Task::FuncDone(fid, n));
        self.tasks.push(Task::Leave(self.scope, self.func));
        self.func = fid;
        let s = self.new_scope(SKind::Function, Some(self.scope));
        self.a.scope_of.insert(n, s);
        self.a.funcs[fid as usize].scope = s;
        self.scope = s;
        for &st in ast.list(f.body).iter().rev() {
            self.tasks.push(Task::Visit(st));
        }
        let params = ast.list(f.params);
        for (i, &p) in params.iter().enumerate().rev() {
            if let NodeKind::Identifier { name } = ast.node(p).kind {
                let b = self.declare(s, BName::Id(name), BKind::Param, 0);
                let sc = self.scope_mut(s);
                sc.bindings[b as usize].param = Some(i as u16);
                sc.bindings[b as usize].kind = BKind::Param;
            } else {
                self.bind_pattern(p, BKind::Param, 0);
            }
        }
        // Duplicate simple parameters: the last one wins (search from the end finds it,
        // but `declare` returned the first; fix the position).
        let mut last: HashMap<Name, u16> = HashMap::new();
        for (i, &p) in params.iter().enumerate() {
            if let NodeKind::Identifier { name } = ast.node(p).kind {
                last.insert(name, i as u16);
            }
        }
        for (name, i) in last {
            let sc = self.scope_mut(s);
            if let Some(b) = sc.find(BName::Id(name)) {
                sc.bindings[b as usize].param = Some(i);
            }
        }
        let _ = fname;
    }

    fn func_done(&mut self, fid: FuncId, n: NodeId) {
        let ast = self.ast;
        if let NodeKind::Function(f) = ast.node(n).kind {
            if !f.flags.contains(FnFlags::DECLARATION) && !f.flags.contains(FnFlags::METHOD) {
                if let Some(id) = f.id {
                    if let NodeKind::Identifier { name } = ast.node(id).kind {
                        let s = self.a.funcs[fid as usize].scope;
                        if self.a.scopes[s as usize].find(BName::Id(name)).is_none() {
                            self.declare(s, BName::Id(name), BKind::FnName, 0);
                        }
                    }
                }
            }
        }
    }

    fn declare_function(&mut self, n: NodeId, name: Name, end: u32) {
        let s = self.scope;
        let kind = self.a.scopes[s as usize].kind;
        match kind {
            SKind::Script | SKind::Eval { strict: false } => {
                if !self.a.top.funcs.contains(&n) {
                    self.a.top.funcs.push(n);
                }
                if !self.a.top.vars.contains(&name) {
                    self.a.top.vars.push(name);
                }
            }
            SKind::Function | SKind::Module | SKind::Eval { strict: true } => {
                self.declare(s, BName::Id(name), BKind::Func, end);
            }
            _ => {
                // Block-level function: lexical in the block.
                let b = self.declare(s, BName::Id(name), BKind::Let, 0);
                self.scope_mut(s).bindings[b as usize].kind = BKind::Func;
                if !self.strict() {
                    self.annexb_pending.push((n, s, name));
                }
            }
        }
    }

    /// Declare the names of a binding pattern and queue its expressions.
    fn bind_pattern(&mut self, target: NodeId, kind: BKind, end: u32) {
        let ast = self.ast;
        let mut stack = vec![target];
        let mut exprs = Vec::new();
        while let Some(t) = stack.pop() {
            match ast.node(t).kind {
                NodeKind::Identifier { name } => match kind {
                    _ if {
                        self.refs.push(Ref {
                            node: t,
                            scope: self.scope,
                            name,
                        });
                        false
                    } => {}
                    BKind::Var => self.declare_var(name, BKind::Var),
                    BKind::Let | BKind::Const => self.declare_lexical(name, kind, end),
                    _ => {
                        let s = self.scope;
                        self.declare(s, BName::Id(name), kind, end);
                    }
                },
                NodeKind::ArrayPattern { elements } => {
                    for &e in ast.list(elements).iter().rev() {
                        stack.push(e);
                    }
                }
                NodeKind::ObjectPattern { properties } => {
                    for &p in ast.list(properties).iter().rev() {
                        stack.push(p);
                    }
                }
                NodeKind::Property {
                    key,
                    value,
                    computed,
                    ..
                } => {
                    if computed {
                        exprs.push(key);
                    }
                    stack.push(value);
                }
                NodeKind::AssignPattern { target, default } => {
                    exprs.push(default);
                    stack.push(target);
                }
                NodeKind::Rest { argument } => stack.push(argument),
                _ => {}
            }
        }
        for &e in exprs.iter().rev() {
            self.tasks.push(Task::Visit(e));
        }
    }

    fn finish(&mut self) {
        // Taint: eval/with anywhere makes the function and all enclosing ones dynamic.
        for f in 0..self.a.funcs.len() {
            let fi = &self.a.funcs[f];
            if fi.has_eval || fi.has_with {
                let mut cur = Some(f as FuncId);
                while let Some(c) = cur {
                    let x = &mut self.a.funcs[c as usize];
                    if x.tainted {
                        break;
                    }
                    x.tainted = true;
                    cur = x.parent;
                }
            }
        }
        // Tainted functions get pseudo-bindings for `this`, `new.target` and `arguments`
        // so eval code can find them by name.
        for f in self.frozen_funcs..self.a.funcs.len() {
            if !self.a.funcs[f].tainted || self.a.funcs[f].arrow {
                continue;
            }
            let s = self.a.funcs[f].scope;
            self.declare(s, BName::This, BKind::This, 0);
            if self.a.funcs[f].node.is_some() {
                self.declare(s, BName::NewTarget, BKind::NewTarget, 0);
                if let Some(an) = self.a.arguments_name {
                    self.implicit_arguments(f as FuncId, an);
                }
            }
        }
        // Annex B.3.3 var bindings for sloppy block functions.
        let pending = std::mem::take(&mut self.annexb_pending);
        for (n, block, name) in pending {
            if let Some(r) = self.annexb_var(block, name) {
                self.a.annexb.insert(n, r);
            }
        }
        // References.
        let refs = std::mem::take(&mut self.refs);
        for r in &refs {
            let res = self.resolve(r.scope, r.name);
            self.a.res.insert(r.node, res);
        }
        let metas = std::mem::take(&mut self.metas);
        for m in &metas {
            let res = self.resolve_meta(m.scope, m.name, m.write);
            self.a.meta.insert(m.node, res);
        }
        // Mapped arguments objects alias the parameters: keep those in slots.
        for f in 0..self.a.funcs.len() {
            let fi = &self.a.funcs[f];
            if !fi.uses_args || fi.strict || fi.arrow {
                continue;
            }
            let Some(node) = fi.node else {
                continue;
            };
            let NodeKind::Function(func) = self.ast.node(node).kind else {
                continue;
            };
            let simple = self
                .ast
                .list(func.params)
                .iter()
                .all(|&p| matches!(self.ast.node(p).kind, NodeKind::Identifier { .. }));
            if !simple {
                continue;
            }
            self.a.funcs[f].mapped_args = true;
            let s = self.a.funcs[f].scope as usize;
            for b in &mut self.a.scopes[s].bindings {
                if b.param.is_some() {
                    b.captured = true;
                }
            }
        }
        // Storage.
        for s in self.frozen_scopes..self.a.scopes.len() {
            let f = self.a.scopes[s].func as usize;
            let tainted = self.a.funcs[f].tainted;
            let sloppy_eval = self.a.funcs[f].sloppy_eval;
            let sc = &mut self.a.scopes[s];
            if tainted || sc.kind == SKind::Module {
                sc.materialized = true;
            }
            let mut n = 0u16;
            for b in &mut sc.bindings {
                if tainted || sc.kind == SKind::Module {
                    b.captured = true;
                }
                if b.captured {
                    b.slot = n;
                    n = n.saturating_add(1);
                }
            }
            sc.nslots = n;
            sc.has_env = n > 0
                || sc.kind == SKind::With
                || sc.kind == SKind::Module
                || (sc.kind == SKind::Function && sloppy_eval)
                || (sc.materialized && matches!(sc.kind, SKind::Eval { strict: true }));
        }
    }

    fn implicit_arguments(&mut self, f: FuncId, an: Name) -> Option<(ScopeId, u32)> {
        let s = self.a.funcs[f as usize].scope;
        self.a.funcs[f as usize].uses_args = true;
        let sc = &mut self.a.scopes[s as usize];
        match sc.find(BName::Id(an)) {
            Some(i) => {
                let b = &mut sc.bindings[i as usize];
                if b.kind == BKind::Var {
                    b.args_init = true;
                }
                Some((s, i))
            }
            None => {
                let i = self.declare(s, BName::Id(an), BKind::Arguments, 0);
                Some((s, i))
            }
        }
    }

    fn annexb_var(&mut self, block: ScopeId, name: Name) -> Option<Res> {
        // Skip when a lexical declaration between the block and the var scope would clash.
        let mut s = self.a.scopes[block as usize].parent?;
        loop {
            let sc = &self.a.scopes[s as usize];
            match sc.kind {
                SKind::Function => {
                    if let Some(i) = sc.find(BName::Id(name)) {
                        let k = sc.bindings[i as usize].kind;
                        if k.lexical() {
                            return None;
                        }
                        return Some(Res::Local(s, i));
                    }
                    let i = self.declare(s, BName::Id(name), BKind::Var, 0);
                    return Some(Res::Local(s, i));
                }
                SKind::Script | SKind::Eval { strict: false } => {
                    if self.a.top.lex.iter().any(|(n, _)| *n == name) {
                        return None;
                    }
                    if !self.a.top.vars.contains(&name) {
                        self.a.top.vars.push(name);
                    }
                    return Some(if matches!(sc.kind, SKind::Script) {
                        Res::Global
                    } else {
                        Res::Dynamic
                    });
                }
                SKind::Eval { strict: true } | SKind::Module => return None,
                _ => {
                    if let Some(i) = sc.find(BName::Id(name)) {
                        if (sc.bindings[i as usize].kind.lexical()
                            || sc.bindings[i as usize].kind == BKind::Catch)
                            && sc.kind != SKind::Catch
                        {
                            return None;
                        }
                    }
                    s = sc.parent?;
                }
            }
        }
    }

    fn resolve(&mut self, from: ScopeId, name: Name) -> Res {
        let from_func = self.a.scopes[from as usize].func;
        let mut s = from;
        let mut dynamic = false;
        loop {
            let (kind, parent, func) = {
                let sc = &self.a.scopes[s as usize];
                (sc.kind, sc.parent, sc.func)
            };
            let mut found = self.a.scopes[s as usize].find(BName::Id(name));
            if found.is_none()
                && kind == SKind::Function
                && Some(name) == self.a.arguments_name
                && !self.a.funcs[func as usize].arrow
            {
                found = self.implicit_arguments(func, name).map(|x| x.1);
            } else if let Some(i) = found {
                if kind == SKind::Function
                    && Some(name) == self.a.arguments_name
                    && !self.a.funcs[func as usize].arrow
                    && self.a.scopes[s as usize].bindings[i as usize].kind == BKind::Var
                {
                    self.implicit_arguments(func, name);
                }
            }
            if let Some(i) = found {
                if dynamic {
                    return Res::Dynamic;
                }
                if func != from_func {
                    self.a.scopes[s as usize].bindings[i as usize].captured = true;
                }
                return Res::Local(s, i);
            }
            match kind {
                SKind::With => dynamic = true,
                SKind::Function => {
                    if self.a.funcs[func as usize].sloppy_eval {
                        dynamic = true;
                    }
                }
                SKind::Script => return if dynamic { Res::Dynamic } else { Res::Global },
                SKind::Module => return if dynamic { Res::Dynamic } else { Res::Global },
                SKind::Eval { .. } => return Res::Dynamic,
                _ => {}
            }
            match parent {
                Some(p) => s = p,
                None => return if dynamic { Res::Dynamic } else { Res::Global },
            }
        }
    }

    fn resolve_meta(&mut self, from: ScopeId, name: BName, write: bool) -> MetaRes {
        let from_func = self.a.scopes[from as usize].func;
        let mut s = from;
        loop {
            let (kind, parent, func) = {
                let sc = &self.a.scopes[s as usize];
                (sc.kind, sc.parent, sc.func)
            };
            let _ = write;
            let boundary = match kind {
                SKind::Function => !self.a.funcs[func as usize].arrow,
                SKind::Script | SKind::Module | SKind::Eval { .. } => true,
                _ => false,
            };
            if boundary {
                if func == from_func {
                    // `super()` in the constructor itself: the emitter also updates the
                    // pseudo-binding if one exists.
                    return MetaRes::Frame;
                }
                let k = match name {
                    BName::NewTarget => BKind::NewTarget,
                    _ => BKind::This,
                };
                let i = self.declare(s, name, k, 0);
                self.a.scopes[s as usize].bindings[i as usize].captured = true;
                return MetaRes::Binding(s, i);
            }
            match parent {
                Some(p) => s = p,
                None => return MetaRes::Frame,
            }
        }
    }
}

/// The kind of the `*default*` binding `export default <value>` needs: none when `value`
/// is a named function or class declaration (its own name is the binding), `Func` for an
/// anonymous function declaration (hoisted), `Let` otherwise.
pub(crate) fn default_binding_kind(ast: &Ast, value: NodeId) -> Option<BKind> {
    match ast.node(value).kind {
        NodeKind::Function(f) if f.flags.contains(FnFlags::DECLARATION) => {
            if f.id.is_some() {
                None
            } else {
                Some(BKind::Func)
            }
        }
        NodeKind::Class(c) if c.declaration && c.id.is_some() => None,
        _ => Some(BKind::Let),
    }
}
