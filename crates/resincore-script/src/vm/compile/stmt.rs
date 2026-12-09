//! Statements: control flow, declarations, `try`/`finally` completion routing.

use super::scope::{Res, SKind};
use super::{CK_NORMAL, CK_RETURN, CK_THROW, Ctl, Jump, Label, Unit};
use crate::ast::{DeclKind, FnFlags, Name, NodeId, NodeKind};
use crate::vm::bytecode::{BinOp, Flavor, Handler, Op, Reg};

/// Breakable kinds.
const BRK_LABEL: u8 = 0;
const BRK_LOOP: u8 = 1;
const BRK_SWITCH: u8 = 2;

impl Unit<'_> {
    pub(super) fn stmt(&mut self, n: NodeId) {
        if !self.descend() {
            return;
        }
        let m = self.mark();
        match self.ast.node(n).kind {
            NodeKind::ExpressionStatement { expr, .. } => self.expr_stmt(expr),
            NodeKind::VarDecl { kind, declarators } => self.var_decl(kind, declarators),
            NodeKind::Function(f) => self.function_decl(n, f.flags),
            NodeKind::Class(_) => self.class_decl(n),
            NodeKind::Return { argument } => self.return_stmt(argument),
            NodeKind::If { .. } => self.if_stmt(n),
            NodeKind::Block { body } => self.block(n, body),
            NodeKind::While { test, body } => self.while_stmt(test, body),
            NodeKind::DoWhile { body, test } => self.do_while(body, test),
            NodeKind::For {
                init,
                test,
                update,
                body,
            } => self.for_stmt(n, init, test, update, body),
            NodeKind::ForIn { left, right, body } => {
                self.for_in_of(n, left, right, body, false, false)
            }
            NodeKind::ForOf {
                left,
                right,
                body,
                is_await,
            } => self.for_in_of(n, left, right, body, true, is_await),
            NodeKind::Break { label } => self.break_stmt(label, false),
            NodeKind::Continue { label } => self.break_stmt(label, true),
            NodeKind::Throw { argument } => {
                let t = self.reg();
                self.expr(argument, t);
                self.emit(Op::Throw { src: t });
            }
            NodeKind::Try {
                block,
                handler,
                finalizer,
            } => self.try_stmt(block, handler, finalizer),
            NodeKind::Switch {
                discriminant,
                cases,
            } => self.switch_stmt(n, discriminant, cases),
            NodeKind::Labeled { .. } => self.labeled(n),
            NodeKind::With { object, body } => self.with_stmt(n, object, body),
            NodeKind::Debugger => self.emit(Op::Debugger),
            NodeKind::Empty => {}
            NodeKind::Import { .. } | NodeKind::ExportAll { .. } => {}
            NodeKind::ExportNamed { declaration, .. } => {
                if let Some(d) = declaration {
                    self.stmt(d);
                }
            }
            NodeKind::ExportDefault { value } => self.export_default(value),
            _ => self.throw_error(
                crate::vm::bytecode::ErrKind::Syntax,
                "modules are not supported yet",
            ),
        }
        self.release(m);
        self.ascend();
    }

    fn reset_completion(&mut self) {
        if let Some(c) = self.fs.completion {
            self.emit(Op::Undef { dst: c });
        }
    }

    fn expr_stmt(&mut self, e: NodeId) {
        match self.fs.completion {
            Some(c) => self.expr(e, c),
            None => {
                let t = self.reg();
                self.expr(e, t);
            }
        }
    }

    pub(super) fn var_decl(&mut self, kind: DeclKind, declarators: crate::ast::ListId) {
        let ds: Vec<NodeId> = self.ast.list(declarators).to_vec();
        let lexical = kind != DeclKind::Var;
        for d in ds {
            let NodeKind::Declarator { target, init } = self.ast.node(d).kind else {
                continue;
            };
            let m = self.mark();
            let t = self.reg();
            match init {
                Some(i) => {
                    let hint = self.ident_hint(target);
                    self.expr_named(i, t, hint.as_deref());
                    self.pattern_init(target, t, lexical);
                }
                None => {
                    if lexical {
                        self.emit(Op::Undef { dst: t });
                        self.pattern_init(target, t, true);
                    }
                }
            }
            self.release(m);
        }
    }

    /// The name an anonymous function assigned to identifier `target` gets.
    pub(super) fn ident_hint(&self, target: NodeId) -> Option<Vec<u16>> {
        self.ident_name(target)
            .map(|n| self.ast.name(n).encode_utf16().collect())
    }

    fn function_decl(&mut self, n: NodeId, flags: FnFlags) {
        if !flags.contains(FnFlags::DECLARATION) {
            let t = self.reg();
            self.expr(n, t);
            return;
        }
        // Declarations not hoisted (Annex B: in `if` bodies) are created here.
        if !self.fs.hoisted.contains(&n) {
            self.hoist_one(n);
        }
        if let Some(&target) = self.an.annexb.get(&n) {
            if let Res::Local(s, i) = self.res_of(n) {
                let t = self.reg();
                self.read_binding(s, i, None, t);
                let name = self.func_decl_name(n);
                match (target, name) {
                    (Res::Local(ts, ti), _) => self.write_binding(ts, ti, None, t, true),
                    (Res::Global, Some(name)) => {
                        let c = self.name_const(name);
                        self.emit(Op::SetGlobal {
                            src: t,
                            name: c,
                            strict: false,
                            ic: 0,
                        });
                    }
                    (Res::Dynamic, Some(name)) => {
                        let c = self.name_const(name);
                        self.emit(Op::SetName {
                            src: t,
                            name: c,
                            strict: false,
                        });
                    }
                    _ => {}
                }
            }
        }
    }

    fn class_decl(&mut self, n: NodeId) {
        let t = self.reg();
        self.class_expr(n, t, None);
        let name = match self.ast.node(n).kind {
            NodeKind::Class(c) => c.id.and_then(|id| self.ident_name(id)),
            _ => None,
        };
        if let Some(name) = name {
            self.ident_init(n, name, t, true);
        }
    }

    fn return_stmt(&mut self, argument: Option<NodeId>) {
        let t = self.regs(2);
        match argument {
            Some(a) => {
                self.expr(a, t);
                // `return x` in an async generator awaits `x`.
                if self.fs.flavor == Flavor::AsyncGenerator {
                    self.emit(Op::Await { dst: t, src: t });
                }
            }
            None => self.emit(Op::Undef { dst: t }),
        }
        let from = self.fs.ctl.len();
        self.emit_jump(Jump::Return, from, Some(t));
    }

    /// `yield argument` (not `yield*`): the sent value lands in `dst`.
    pub(super) fn yield_expr(&mut self, argument: Option<NodeId>, dst: Reg) {
        let is_async = self.fs.flavor == Flavor::AsyncGenerator;
        let m = self.mark();
        let v = self.reg();
        match argument {
            Some(a) => self.expr(a, v),
            None => self.emit(Op::Undef { dst: v }),
        }
        if is_async {
            self.emit(Op::Await { dst: v, src: v });
        }
        let r = self.regs(2);
        self.emit(Op::Yield {
            dst: r,
            src: v,
            raw: false,
        });
        let cont = self.label();
        self.emit_jump_op(
            Op::ResumeJump {
                val: r,
                to: crate::vm::bytecode::NONE,
                throws: true,
            },
            cont,
        );
        // A `return` resumption: (awaited in async generators) return through `finally`.
        if is_async {
            self.emit(Op::Await { dst: r, src: r });
        }
        let from = self.fs.ctl.len();
        self.emit_jump(Jump::Return, from, Some(r));
        self.place(cont);
        self.emit(Op::Mov { dst, src: r });
        self.release(m);
    }

    /// `yield* iterable`: the inner iterator's final value lands in `dst`.
    pub(super) fn yield_star(&mut self, argument: NodeId, dst: Reg) {
        let is_async = self.fs.flavor == Flavor::AsyncGenerator;
        let m = self.mark();
        let it = self.regs(2);
        let src = self.reg();
        self.expr(argument, src);
        if is_async {
            self.emit(Op::GetAsyncIter { dst: it, src });
        } else {
            self.emit(Op::GetIter { dst: it, src });
        }
        // `received` (value, kind) starts as a normal completion with undefined.
        let recv = self.regs(2);
        self.emit(Op::Undef { dst: recv });
        self.int(recv + 1, crate::vm::bytecode::RESUME_NEXT);
        let res = self.reg();
        let t = self.reg();
        let cmp = self.reg();
        let top = self.label();
        let no_return = self.label();
        let out = self.label();
        self.place(top);
        self.emit_jump_op(
            Op::DelegateCall {
                dst: res,
                iter: it,
                val: recv,
                to: crate::vm::bytecode::NONE,
            },
            no_return,
        );
        if is_async {
            self.emit(Op::Await { dst: res, src: res });
        }
        self.emit(Op::CheckObject { src: res });
        let done_k = self.str_const("done");
        let value_k = self.str_const("value");
        self.emit(Op::GetProp {
            dst: t,
            obj: res,
            name: done_k,
            ic: 0,
        });
        let not_done = self.label();
        self.jmp_false(t, not_done);
        // Done: the value is the result of `yield*`, or returned for a `return` resumption.
        self.emit(Op::GetProp {
            dst: t,
            obj: res,
            name: value_k,
            ic: 0,
        });
        self.int(cmp, crate::vm::bytecode::RESUME_RETURN);
        self.emit(Op::Bin {
            op: BinOp::StrictEq,
            dst: cmp,
            a: recv + 1,
            b: cmp,
        });
        self.jmp_false(cmp, out);
        if is_async {
            self.emit(Op::Await { dst: t, src: t });
        }
        let from = self.fs.ctl.len();
        self.emit_jump(Jump::Return, from, Some(t));
        self.place(not_done);
        if is_async {
            self.emit(Op::GetProp {
                dst: t,
                obj: res,
                name: value_k,
                ic: 0,
            });
            self.emit(Op::Yield {
                dst: recv,
                src: t,
                raw: false,
            });
            // A `return` resumption is awaited before it reaches the inner iterator.
            let fwd = self.label();
            self.emit_jump_op(
                Op::ResumeJump {
                    val: recv,
                    to: crate::vm::bytecode::NONE,
                    throws: false,
                },
                fwd,
            );
            self.emit(Op::Await {
                dst: recv,
                src: recv,
            });
            self.int(recv + 1, crate::vm::bytecode::RESUME_RETURN);
            self.place(fwd);
        } else {
            self.emit(Op::Yield {
                dst: recv,
                src: res,
                raw: true,
            });
        }
        self.jmp(top);
        // A `return` resumption and no `return` method: return the received value.
        self.place(no_return);
        if is_async {
            self.emit(Op::Await {
                dst: recv,
                src: recv,
            });
        }
        let from = self.fs.ctl.len();
        self.emit_jump(Jump::Return, from, Some(recv));
        self.place(out);
        self.emit(Op::Mov { dst, src: t });
        self.release(m);
    }

    fn if_stmt(&mut self, n: NodeId) {
        self.reset_completion();
        let end = self.label();
        let mut cur = n;
        while let NodeKind::If {
            test,
            consequent,
            alternate,
        } = self.ast.node(cur).kind
        {
            let m = self.mark();
            let t = self.reg();
            let else_l = self.label();
            self.expr(test, t);
            self.jmp_false(t, else_l);
            self.release(m);
            self.stmt(consequent);
            self.jmp(end);
            self.place(else_l);
            match alternate {
                Some(a) if matches!(self.ast.node(a).kind, NodeKind::If { .. }) => cur = a,
                Some(a) => {
                    self.stmt(a);
                    break;
                }
                None => break,
            }
        }
        self.place(end);
    }

    fn block(&mut self, n: NodeId, body: crate::ast::ListId) {
        let stmts: Vec<NodeId> = self.ast.list(body).to_vec();
        let scope = self.an.scope_of.get(&n).copied();
        let prev = scope.map(|s| self.enter_scope(s));
        self.hoist_functions(&stmts);
        for s in stmts {
            self.stmt(s);
        }
        if let (Some(s), Some(p)) = (scope, prev) {
            self.exit_scope(s, p);
        }
    }

    fn push_breakable(&mut self, kind: u8, brk: Label, cont: Option<Label>, iter: Option<Reg>) {
        let labels = std::mem::take(&mut self.fs.pending_labels);
        let env_depth = self.fs.env_depth;
        self.fs.ctl.push(Ctl::Breakable {
            kind,
            labels,
            brk,
            cont,
            env_depth,
            iter,
            async_iter: false,
        });
    }

    /// `IteratorClose` / `AsyncIteratorClose` for a normal completion.
    pub(super) fn emit_iter_close(&mut self, it: Reg, is_async: bool) {
        if !is_async {
            self.emit(Op::IterClose { iter: it });
            return;
        }
        let m = self.mark();
        let t = self.reg();
        let done = self.label();
        self.emit_jump_op(
            Op::AsyncIterClose {
                dst: t,
                iter: it,
                to: crate::vm::bytecode::NONE,
            },
            done,
        );
        self.emit(Op::Await { dst: t, src: t });
        self.emit(Op::CheckObject { src: t });
        self.place(done);
        self.release(m);
    }

    fn pop_ctl(&mut self) -> Option<Ctl> {
        self.fs.ctl.pop()
    }

    fn while_stmt(&mut self, test: NodeId, body: NodeId) {
        self.reset_completion();
        let brk = self.label();
        let cont = self.label();
        self.push_breakable(BRK_LOOP, brk, Some(cont), None);
        self.place(cont);
        let m = self.mark();
        let t = self.reg();
        self.expr(test, t);
        self.jmp_false(t, brk);
        self.release(m);
        self.stmt(body);
        self.jmp(cont);
        self.place(brk);
        self.pop_ctl();
    }

    fn do_while(&mut self, body: NodeId, test: NodeId) {
        self.reset_completion();
        let brk = self.label();
        let cont = self.label();
        let top = self.label();
        self.push_breakable(BRK_LOOP, brk, Some(cont), None);
        self.place(top);
        self.stmt(body);
        self.place(cont);
        let m = self.mark();
        let t = self.reg();
        self.expr(test, t);
        self.jmp_true(t, top);
        self.release(m);
        self.place(brk);
        self.pop_ctl();
    }

    fn for_stmt(
        &mut self,
        n: NodeId,
        init: Option<NodeId>,
        test: Option<NodeId>,
        update: Option<NodeId>,
        body: NodeId,
    ) {
        self.reset_completion();
        let scope = self.an.scope_of.get(&n).copied();
        let prev = scope.map(|s| self.enter_scope(s));
        let per_iter = scope.is_some_and(|s| self.scope(s).has_env);
        if let Some(i) = init {
            let m = self.mark();
            match self.ast.node(i).kind {
                NodeKind::VarDecl { kind, declarators } => self.var_decl(kind, declarators),
                _ => {
                    let t = self.reg();
                    self.expr(i, t);
                }
            }
            self.release(m);
        }
        if per_iter {
            self.emit(Op::CopyEnv);
        }
        let brk = self.label();
        let cont = self.label();
        let top = self.label();
        self.push_breakable(BRK_LOOP, brk, Some(cont), None);
        self.place(top);
        if let Some(t) = test {
            let m = self.mark();
            let r = self.reg();
            self.expr(t, r);
            self.jmp_false(r, brk);
            self.release(m);
        }
        self.stmt(body);
        self.place(cont);
        if per_iter {
            self.emit(Op::CopyEnv);
        }
        if let Some(u) = update {
            let m = self.mark();
            let r = self.reg();
            self.expr(u, r);
            self.release(m);
        }
        self.jmp(top);
        self.place(brk);
        self.pop_ctl();
        if let (Some(s), Some(p)) = (scope, prev) {
            self.exit_scope(s, p);
        }
    }

    fn for_in_of(
        &mut self,
        n: NodeId,
        left: NodeId,
        right: NodeId,
        body: NodeId,
        of: bool,
        is_await: bool,
    ) {
        self.reset_completion();
        // Annex B: `for (var x = init in o)`.
        if let NodeKind::VarDecl {
            kind: DeclKind::Var,
            declarators,
        } = self.ast.node(left).kind
        {
            if let Some(&d) = self.ast.list(declarators).first() {
                if let NodeKind::Declarator {
                    target,
                    init: Some(i),
                } = self.ast.node(d).kind
                {
                    let m = self.mark();
                    let t = self.reg();
                    let hint = self.ident_hint(target);
                    self.expr_named(i, t, hint.as_deref());
                    self.pattern_init(target, t, false);
                    self.release(m);
                }
            }
        }
        let it = self.regs(2);
        let r = self.reg();
        self.expr(right, r);
        if is_await {
            self.emit(Op::GetAsyncIter { dst: it, src: r });
        } else if of {
            self.emit(Op::GetIter { dst: it, src: r });
        } else {
            self.emit(Op::ForInStart { dst: it, src: r });
        }
        let brk = self.label();
        let cont = self.label();
        self.push_breakable(BRK_LOOP, brk, Some(cont), if of { Some(it) } else { None });
        if let Some(Ctl::Breakable { async_iter, .. }) = self.fs.ctl.last_mut() {
            *async_iter = is_await;
        }
        self.place(cont);
        let v = self.reg();
        if is_await {
            // `next()`, awaited; done → leave; otherwise its value.
            self.emit(Op::Call {
                dst: v,
                callee: it + 1,
                this: it,
                args: v,
                argc: 0,
            });
            self.emit(Op::Await { dst: v, src: v });
            self.emit(Op::CheckObject { src: v });
            let m = self.mark();
            let d = self.reg();
            let done_k = self.str_const("done");
            self.emit(Op::GetProp {
                dst: d,
                obj: v,
                name: done_k,
                ic: 0,
            });
            self.jmp_true(d, brk);
            self.release(m);
            let value_k = self.str_const("value");
            self.emit(Op::GetProp {
                dst: v,
                obj: v,
                name: value_k,
                ic: 0,
            });
        } else if of {
            self.emit_jump_op(
                Op::IterNext {
                    dst: v,
                    iter: it,
                    to: crate::vm::bytecode::NONE,
                },
                brk,
            );
        } else {
            self.emit_jump_op(
                Op::ForInNext {
                    dst: v,
                    iter: it,
                    to: crate::vm::bytecode::NONE,
                },
                brk,
            );
        }
        let depth = self.fs.env_depth;
        let body_start = self.pc();
        let scope = self.an.scope_of.get(&n).copied();
        let prev = scope.map(|s| self.enter_scope(s));
        let m = self.mark();
        match self.ast.node(left).kind {
            NodeKind::VarDecl { kind, declarators } => {
                if let Some(&d) = self.ast.list(declarators).first() {
                    if let NodeKind::Declarator { target, .. } = self.ast.node(d).kind {
                        self.pattern_init(target, v, kind != DeclKind::Var);
                    }
                }
            }
            _ => self.pattern_assign(left, v),
        }
        self.release(m);
        self.stmt(body);
        if let (Some(s), Some(p)) = (scope, prev) {
            self.exit_scope(s, p);
        }
        self.jmp(cont);
        let body_end = self.pc();
        if of {
            let exc = self.reg();
            let pad = self.pc();
            self.fs.handlers.push(Handler {
                start: body_start,
                end: body_end,
                target: pad,
                reg: exc,
                env_depth: depth,
            });
            if is_await {
                // AsyncIteratorClose for a throw completion: errors of `return` and of its
                // awaited result are ignored.
                let t = self.reg();
                let ignored = self.reg();
                let after = self.label();
                let start = self.pc();
                self.emit_jump_op(
                    Op::AsyncIterClose {
                        dst: t,
                        iter: it,
                        to: crate::vm::bytecode::NONE,
                    },
                    after,
                );
                self.emit(Op::Await { dst: t, src: t });
                let end = self.pc();
                self.jmp(after);
                let pad2 = self.pc();
                self.fs.handlers.push(Handler {
                    start,
                    end,
                    target: pad2,
                    reg: ignored,
                    env_depth: depth,
                });
                self.place(after);
            } else {
                self.emit(Op::IterCloseQuiet { iter: it });
            }
            self.emit(Op::Throw { src: exc });
        }
        self.place(brk);
        self.pop_ctl();
    }

    fn find_target(&self, label: Option<Name>, cont: bool) -> Option<usize> {
        for i in (0..self.fs.ctl.len()).rev() {
            let Some(Ctl::Breakable {
                labels,
                cont: c,
                kind,
                ..
            }) = self.fs.ctl.get(i)
            else {
                continue;
            };
            let kind = *kind;
            match label {
                Some(l) => {
                    if labels.contains(&l) {
                        if cont && c.is_none() {
                            return None;
                        }
                        return Some(i);
                    }
                }
                None => {
                    if cont {
                        if c.is_some() {
                            return Some(i);
                        }
                    } else if kind != BRK_LABEL {
                        return Some(i);
                    }
                }
            }
        }
        None
    }

    fn break_stmt(&mut self, label: Option<Name>, cont: bool) {
        let Some(t) = self.find_target(label, cont) else {
            self.throw_error(
                crate::vm::bytecode::ErrKind::Syntax,
                "Illegal break or continue statement",
            );
            return;
        };
        let from = self.fs.ctl.len();
        let j = if cont {
            Jump::Continue(t)
        } else {
            Jump::Break(t)
        };
        self.emit_jump(j, from, None);
    }

    /// Emit a jump out through the control stack entries `ctl[..from]`, running `finally`
    /// blocks and closing iterators on the way.
    pub(super) fn emit_jump(&mut self, jump: Jump, from: usize, val: Option<Reg>) {
        let mut i = from;
        while i > 0 {
            i -= 1;
            let entry = match self.fs.ctl.get(i) {
                Some(Ctl::Breakable {
                    brk,
                    cont,
                    env_depth,
                    iter,
                    async_iter,
                    ..
                }) => (
                    true,
                    *brk,
                    *cont,
                    *env_depth,
                    iter.map(|r| (r, *async_iter)),
                    0,
                    0,
                ),
                Some(Ctl::Finally {
                    ck,
                    cv,
                    entry,
                    env_depth,
                    ..
                }) => (false, *entry, None, *env_depth, None, *ck, *cv),
                None => break,
            };
            let (breakable, l, cont, env_depth, iter, ck, cv) = entry;
            if breakable {
                let target = match jump {
                    Jump::Break(t) | Jump::Continue(t) => t == i,
                    Jump::Return => false,
                };
                if target {
                    if let Jump::Break(_) = jump {
                        if let Some((it, a)) = iter {
                            self.emit_iter_close(it, a);
                        }
                    }
                    self.pop_envs_to(env_depth);
                    match jump {
                        Jump::Continue(_) => {
                            if let Some(c) = cont {
                                self.jmp(c);
                            }
                        }
                        _ => self.jmp(l),
                    }
                    return;
                }
                if let Some((it, a)) = iter {
                    self.emit_iter_close(it, a);
                }
            } else {
                let code = self.pending_code(i, jump);
                if let (Jump::Return, Some(v)) = (jump, val) {
                    if v != cv {
                        self.emit(Op::Mov { dst: cv, src: v });
                    }
                }
                self.int(ck, code);
                self.pop_envs_to(env_depth);
                self.jmp(l);
                return;
            }
        }
        if let Jump::Return = jump {
            let src = match val {
                Some(v) => v,
                None => {
                    let r = self.reg();
                    self.emit(Op::Undef { dst: r });
                    r
                }
            };
            self.emit(Op::Ret { src });
        }
    }

    fn pop_envs_to(&mut self, depth: u16) {
        let mut d = self.fs.env_depth;
        while d > depth {
            self.emit(Op::PopEnv);
            d -= 1;
        }
    }

    fn pending_code(&mut self, i: usize, jump: Jump) -> i32 {
        let Some(Ctl::Finally { pending, .. }) = self.fs.ctl.get_mut(i) else {
            return CK_NORMAL;
        };
        if let Some(&(c, _)) = pending.iter().find(|(_, j)| *j == jump) {
            return c;
        }
        let code = match jump {
            Jump::Return => CK_RETURN,
            _ => 3 + pending.len() as i32,
        };
        pending.push((code, jump));
        code
    }

    fn try_stmt(&mut self, block: NodeId, handler: Option<NodeId>, finalizer: Option<NodeId>) {
        self.reset_completion();
        let depth = self.fs.env_depth;
        match finalizer {
            Some(fin) => {
                let ck = self.reg();
                let cv = self.reg();
                let entry = self.label();
                self.fs.ctl.push(Ctl::Finally {
                    ck,
                    cv,
                    entry,
                    env_depth: depth,
                    pending: Vec::new(),
                });
                let start = self.pc();
                self.stmt(block);
                self.int(ck, CK_NORMAL);
                self.jmp(entry);
                let try_end = self.pc();
                let mut covered_end = try_end;
                if let Some(h) = handler {
                    let exc = self.reg();
                    let pad = self.pc();
                    self.fs.handlers.push(Handler {
                        start,
                        end: try_end,
                        target: pad,
                        reg: exc,
                        env_depth: depth,
                    });
                    self.catch_clause(h, exc);
                    self.int(ck, CK_NORMAL);
                    self.jmp(entry);
                    covered_end = self.pc();
                }
                let pad = self.pc();
                self.fs.handlers.push(Handler {
                    start,
                    end: covered_end,
                    target: pad,
                    reg: cv,
                    env_depth: depth,
                });
                self.int(ck, CK_THROW);
                self.place(entry);
                let pending = match self.pop_ctl() {
                    Some(Ctl::Finally { pending, .. }) => pending,
                    _ => Vec::new(),
                };
                // The finally block does not change the completion value.
                let saved = self.fs.completion.map(|c| {
                    let s = self.reg();
                    self.emit(Op::Mov { dst: s, src: c });
                    (c, s)
                });
                self.stmt(fin);
                if let Some((c, s)) = saved {
                    self.emit(Op::Mov { dst: c, src: s });
                }
                // Dispatch.
                let t = self.reg();
                let cmp = self.reg();
                let next = self.label();
                self.int(t, CK_THROW);
                self.emit(Op::Bin {
                    op: BinOp::StrictEq,
                    dst: cmp,
                    a: ck,
                    b: t,
                });
                self.jmp_false(cmp, next);
                self.emit(Op::Throw { src: cv });
                self.place(next);
                let at = self.fs.ctl.len();
                for (code, jump) in pending {
                    let next = self.label();
                    self.int(t, code);
                    self.emit(Op::Bin {
                        op: BinOp::StrictEq,
                        dst: cmp,
                        a: ck,
                        b: t,
                    });
                    self.jmp_false(cmp, next);
                    self.emit_jump(jump, at, Some(cv));
                    self.place(next);
                }
            }
            None => {
                let Some(h) = handler else {
                    self.stmt(block);
                    return;
                };
                let end = self.label();
                let start = self.pc();
                self.stmt(block);
                self.jmp(end);
                let try_end = self.pc();
                let exc = self.reg();
                let pad = self.pc();
                self.fs.handlers.push(Handler {
                    start,
                    end: try_end,
                    target: pad,
                    reg: exc,
                    env_depth: depth,
                });
                self.catch_clause(h, exc);
                self.place(end);
            }
        }
    }

    fn catch_clause(&mut self, h: NodeId, exc: Reg) {
        let NodeKind::Catch { param, body } = self.ast.node(h).kind else {
            return;
        };
        let scope = self.an.scope_of.get(&h).copied();
        let prev = scope.map(|s| self.enter_scope(s));
        if let Some(p) = param {
            self.pattern_init(p, exc, false);
        }
        self.stmt(body);
        if let (Some(s), Some(p)) = (scope, prev) {
            self.exit_scope(s, p);
        }
    }

    fn switch_stmt(&mut self, n: NodeId, discriminant: NodeId, cases: crate::ast::ListId) {
        let d = self.reg();
        self.expr(discriminant, d);
        self.reset_completion();
        let scope = self.an.scope_of.get(&n).copied();
        let prev = scope.map(|s| self.enter_scope(s));
        let cases: Vec<NodeId> = self.ast.list(cases).to_vec();
        let mut all = Vec::new();
        for &c in &cases {
            if let NodeKind::SwitchCase { body, .. } = self.ast.node(c).kind {
                all.extend_from_slice(self.ast.list(body));
            }
        }
        self.hoist_functions(&all);
        let brk = self.label();
        self.push_breakable(BRK_SWITCH, brk, None, None);
        let labels: Vec<Label> = cases.iter().map(|_| self.label()).collect();
        let mut default = None;
        for (i, &c) in cases.iter().enumerate() {
            let NodeKind::SwitchCase { test, .. } = self.ast.node(c).kind else {
                continue;
            };
            match test {
                Some(t) => {
                    let m = self.mark();
                    let r = self.reg();
                    self.expr(t, r);
                    self.emit(Op::Bin {
                        op: BinOp::StrictEq,
                        dst: r,
                        a: d,
                        b: r,
                    });
                    self.jmp_true(r, labels[i]);
                    self.release(m);
                }
                None => default = Some(labels[i]),
            }
        }
        self.jmp(default.unwrap_or(brk));
        for (i, &c) in cases.iter().enumerate() {
            self.place(labels[i]);
            if let NodeKind::SwitchCase { body, .. } = self.ast.node(c).kind {
                let stmts: Vec<NodeId> = self.ast.list(body).to_vec();
                for s in stmts {
                    self.stmt(s);
                }
            }
        }
        self.place(brk);
        self.pop_ctl();
        if let (Some(s), Some(p)) = (scope, prev) {
            self.exit_scope(s, p);
        }
    }

    fn labeled(&mut self, n: NodeId) {
        let mut labels = Vec::new();
        let mut cur = n;
        while let NodeKind::Labeled { label, body } = self.ast.node(cur).kind {
            labels.push(label);
            cur = body;
            if labels.len() > 100_000 {
                break;
            }
        }
        let is_loop = matches!(
            self.ast.node(cur).kind,
            NodeKind::While { .. }
                | NodeKind::DoWhile { .. }
                | NodeKind::For { .. }
                | NodeKind::ForIn { .. }
                | NodeKind::ForOf { .. }
        );
        if is_loop {
            self.fs.pending_labels = labels;
            self.stmt(cur);
            self.fs.pending_labels.clear();
        } else {
            self.fs.pending_labels = labels;
            let brk = self.label();
            self.push_breakable(BRK_LABEL, brk, None, None);
            self.stmt(cur);
            self.place(brk);
            self.pop_ctl();
        }
    }

    fn with_stmt(&mut self, n: NodeId, object: NodeId, body: NodeId) {
        let t = self.reg();
        self.expr(object, t);
        self.reset_completion();
        self.emit(Op::PushWith { obj: t });
        self.fs.env_depth = self.fs.env_depth.saturating_add(1);
        let prev = self.fs.cur_scope;
        if let Some(&s) = self.an.scope_of.get(&n) {
            if self.scope(s).kind == SKind::With {
                self.fs.cur_scope = s;
            }
        }
        self.stmt(body);
        self.fs.cur_scope = prev;
        self.emit(Op::PopEnv);
        self.fs.env_depth = self.fs.env_depth.saturating_sub(1);
    }
}
