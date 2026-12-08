//! Expressions. Every expression is evaluated into a destination register the caller owns;
//! binary/logical trees, unary prefixes, member/call chains and comma lists are emitted
//! with explicit work lists.

use super::Unit;
use super::scope::{MetaRes, Res};
use crate::ast::{
    AssignOp, BinaryOp, FnFlags, LogicalOp, MethodKind, NodeId, NodeKind, PropKind, UnaryOp,
    UpdateOp,
};
use crate::vm::bytecode::{BinOp, Code, CodeKind, ErrKind, Op, Reg, TemplateSite, UnOp};
use crate::vm::value::Value;

/// Arguments of a call: consecutive registers, or an array (spread).
enum Args {
    Regs(Reg, u16),
    Array(Reg),
}

enum Work {
    Eval(NodeId, Reg),
    Apply(BinOp, Reg, Reg, u32),
    Short(LogicalOp, Reg, super::Label),
    Place(super::Label),
}

fn bin_op(op: BinaryOp) -> BinOp {
    match op {
        BinaryOp::Eq => BinOp::Eq,
        BinaryOp::NotEq => BinOp::Ne,
        BinaryOp::StrictEq => BinOp::StrictEq,
        BinaryOp::StrictNotEq => BinOp::StrictNe,
        BinaryOp::Lt => BinOp::Lt,
        BinaryOp::LtEq => BinOp::Le,
        BinaryOp::Gt => BinOp::Gt,
        BinaryOp::GtEq => BinOp::Ge,
        BinaryOp::Shl => BinOp::Shl,
        BinaryOp::Shr => BinOp::Shr,
        BinaryOp::UShr => BinOp::UShr,
        BinaryOp::Add => BinOp::Add,
        BinaryOp::Sub => BinOp::Sub,
        BinaryOp::Mul => BinOp::Mul,
        BinaryOp::Div => BinOp::Div,
        BinaryOp::Rem => BinOp::Rem,
        BinaryOp::Exp => BinOp::Exp,
        BinaryOp::BitOr => BinOp::BitOr,
        BinaryOp::BitXor => BinOp::BitXor,
        BinaryOp::BitAnd => BinOp::BitAnd,
        BinaryOp::In => BinOp::In,
        BinaryOp::Instanceof => BinOp::InstanceOf,
    }
}

fn assign_op(op: AssignOp) -> Option<BinOp> {
    Some(match op {
        AssignOp::Assign => return None,
        AssignOp::Add => BinOp::Add,
        AssignOp::Sub => BinOp::Sub,
        AssignOp::Mul => BinOp::Mul,
        AssignOp::Div => BinOp::Div,
        AssignOp::Rem => BinOp::Rem,
        AssignOp::Exp => BinOp::Exp,
        AssignOp::Shl => BinOp::Shl,
        AssignOp::Shr => BinOp::Shr,
        AssignOp::UShr => BinOp::UShr,
        AssignOp::BitOr => BinOp::BitOr,
        AssignOp::BitXor => BinOp::BitXor,
        AssignOp::BitAnd => BinOp::BitAnd,
    })
}

impl Unit<'_> {
    pub(super) fn expr(&mut self, n: NodeId, dst: Reg) {
        self.expr_named(n, dst, None);
    }

    /// Evaluate `n` into `dst`; anonymous functions and classes get the name `hint`.
    pub(super) fn expr_named(&mut self, n: NodeId, dst: Reg, hint: Option<&[u16]>) {
        if !self.descend() {
            return;
        }
        let m = self.mark();
        match self.ast.node(n).kind {
            NodeKind::Identifier { name } => self.ident_read(n, name, dst),
            NodeKind::Null => self.emit(Op::Null { dst }),
            NodeKind::Bool(v) => self.emit(Op::Bool { dst, v }),
            NodeKind::Number(v) => self.num(dst, v),
            NodeKind::String(s) => {
                let units = self.ast.string(s).to_vec();
                let idx = self.str_const_units(&units);
                self.emit(Op::Const { dst, idx });
            }
            NodeKind::BigInt(_) => self.throw_error(ErrKind::Syntax, "BigInt is not supported yet"),
            NodeKind::RegExp { pattern, flags } => self.regexp(dst, pattern, flags),
            NodeKind::Template {
                quasis,
                expressions,
            } => self.template(dst, quasis, expressions),
            NodeKind::TaggedTemplate { tag, quasi } => self.tagged(dst, tag, quasi),
            NodeKind::This => self.emit_this(n, dst),
            NodeKind::Array { elements } => self.array_lit(dst, elements),
            NodeKind::Object { properties } => self.object_lit(dst, properties),
            NodeKind::Function(f) => {
                let h = if f.id.is_none() { hint } else { None };
                let idx = self.function_child(n, None, h.map(<[u16]>::to_vec));
                self.emit(Op::Closure { dst, idx });
            }
            NodeKind::Class(c) => {
                let h = if c.id.is_none() { hint } else { None };
                self.class_expr(n, dst, h);
            }
            NodeKind::Unary { .. } => self.unary(n, dst),
            NodeKind::Binary { .. } | NodeKind::Logical { .. } => self.binary_tree(n, dst),
            NodeKind::Update {
                op,
                prefix,
                argument,
            } => self.update(dst, op, prefix, argument),
            NodeKind::Assign { op, target, value } => self.assign(dst, op, target, value),
            NodeKind::Conditional {
                test,
                consequent,
                alternate,
            } => {
                let t = self.reg();
                let else_l = self.label();
                let end = self.label();
                self.expr(test, t);
                self.jmp_false(t, else_l);
                self.expr_named(consequent, dst, hint);
                self.jmp(end);
                self.place(else_l);
                self.expr_named(alternate, dst, hint);
                self.place(end);
            }
            NodeKind::Call { callee, .. }
                if matches!(self.ast.node(callee).kind, NodeKind::Super) =>
            {
                self.super_call(n, dst)
            }
            NodeKind::Call { .. } | NodeKind::Member { .. } => self.spine(n, dst, None),
            NodeKind::New { callee, arguments } => {
                let f = self.reg();
                self.expr(callee, f);
                match self.args(arguments) {
                    Args::Regs(args, argc) => self.emit(Op::New {
                        dst,
                        callee: f,
                        args,
                        argc,
                    }),
                    Args::Array(arr) => self.emit(Op::NewSpread {
                        dst,
                        callee: f,
                        arr,
                    }),
                }
            }
            NodeKind::Chain { expression } => {
                let saved = self.fs.chain_nil;
                let nil = self.label();
                let end = self.label();
                self.fs.chain_nil = Some(nil);
                self.expr(expression, dst);
                self.fs.chain_nil = saved;
                self.jmp(end);
                self.place(nil);
                self.emit(Op::Undef { dst });
                self.place(end);
            }
            NodeKind::Sequence { expressions } => {
                let list: Vec<NodeId> = self.ast.list(expressions).to_vec();
                for e in list {
                    self.expr(e, dst);
                }
            }
            NodeKind::MetaProperty { .. } => match self.an.meta.get(&n).copied() {
                Some(MetaRes::Binding(s, i)) => self.read_binding(s, i, None, dst),
                _ => self.emit(Op::NewTarget { dst }),
            },
            NodeKind::Yield { argument, delegate } => {
                if delegate {
                    if let Some(a) = argument {
                        self.yield_star(a, dst);
                    }
                } else {
                    self.yield_expr(argument, dst);
                }
            }
            NodeKind::Await { argument } => {
                let t = self.regs(2);
                self.expr(argument, t);
                self.emit(Op::Await { dst: t, src: t });
                self.emit(Op::Mov { dst, src: t });
            }
            NodeKind::ImportCall { .. } => {
                self.throw_error(ErrKind::Syntax, "import() is not supported yet")
            }
            _ => self.emit(Op::Undef { dst }),
        }
        self.release(m);
        self.ascend();
    }

    fn regexp(&mut self, dst: Reg, pattern: crate::ast::Name, flags: crate::ast::RegExpFlags) {
        let p = self.ast.name(pattern).to_string();
        let mut f = String::new();
        for (bit, c) in [
            (crate::ast::RegExpFlags::GLOBAL, 'g'),
            (crate::ast::RegExpFlags::IGNORE_CASE, 'i'),
            (crate::ast::RegExpFlags::MULTILINE, 'm'),
            (crate::ast::RegExpFlags::DOT_ALL, 's'),
            (crate::ast::RegExpFlags::UNICODE, 'u'),
            (crate::ast::RegExpFlags::STICKY, 'y'),
        ] {
            if flags.contains(bit) {
                f.push(c);
            }
        }
        let pattern = self.str_const(&p);
        let flags = self.str_const(&f);
        self.emit(Op::RegExp {
            dst,
            pattern,
            flags,
        });
    }

    fn quasi_cooked(&mut self, q: NodeId) -> Option<u32> {
        match self.ast.node(q).kind {
            NodeKind::TemplateElement {
                cooked: Some(c), ..
            } => {
                let units = self.ast.string(c).to_vec();
                Some(self.str_const_units(&units))
            }
            _ => None,
        }
    }

    fn template(&mut self, dst: Reg, quasis: crate::ast::ListId, expressions: crate::ast::ListId) {
        let q: Vec<NodeId> = self.ast.list(quasis).to_vec();
        let e: Vec<NodeId> = self.ast.list(expressions).to_vec();
        let first = q.first().and_then(|&x| self.quasi_cooked(x));
        match first {
            Some(c) => self.emit(Op::Const { dst, idx: c }),
            None => {
                let c = self.str_const("");
                self.emit(Op::Const { dst, idx: c });
            }
        }
        let t = self.reg();
        for (i, &ex) in e.iter().enumerate() {
            self.expr(ex, t);
            self.emit(Op::Un {
                op: UnOp::ToString,
                dst: t,
                src: t,
            });
            self.emit(Op::Bin {
                op: BinOp::Add,
                dst,
                a: dst,
                b: t,
            });
            if let Some(&qn) = q.get(i + 1) {
                let empty = match self.ast.node(qn).kind {
                    NodeKind::TemplateElement {
                        cooked: Some(c), ..
                    } => self.ast.string(c).is_empty(),
                    _ => true,
                };
                if !empty {
                    if let Some(c) = self.quasi_cooked(qn) {
                        self.emit(Op::Const { dst: t, idx: c });
                        self.emit(Op::Bin {
                            op: BinOp::Add,
                            dst,
                            a: dst,
                            b: t,
                        });
                    }
                }
            }
        }
    }

    fn tagged(&mut self, dst: Reg, tag: NodeId, quasi: NodeId) {
        let NodeKind::Template {
            quasis,
            expressions,
        } = self.ast.node(quasi).kind
        else {
            return;
        };
        let f = self.reg();
        let this = self.reg();
        self.callee_and_this(tag, f, this);
        let q: Vec<NodeId> = self.ast.list(quasis).to_vec();
        let e: Vec<NodeId> = self.ast.list(expressions).to_vec();
        let mut cooked = Vec::new();
        let mut raw = Vec::new();
        for &qn in &q {
            if let NodeKind::TemplateElement {
                cooked: c, raw: r, ..
            } = self.ast.node(qn).kind
            {
                cooked.push(match c {
                    Some(c) => {
                        let units = self.ast.string(c).to_vec();
                        self.str_const_units(&units)
                    }
                    None => crate::vm::bytecode::NONE,
                });
                let text = self.ast.name(r).to_string();
                raw.push(self.str_const(&text));
            }
        }
        let idx = self.fs.templates.len() as u32;
        self.fs.templates.push(TemplateSite { cooked, raw });
        let argc = 1 + e.len();
        if argc > u16::MAX as usize {
            self.fail(crate::ErrorKind::Syntax, "too many template substitutions");
            return;
        }
        let args = self.regs(argc as u32);
        self.emit(Op::Template { dst: args, idx });
        for (i, &ex) in e.iter().enumerate() {
            self.expr(ex, args + 1 + i as Reg);
        }
        self.emit(Op::Call {
            dst,
            callee: f,
            this,
            args,
            argc: argc as u16,
        });
    }

    /// Evaluate a callee into `f` and its `this` value into `this`.
    fn callee_and_this(&mut self, callee: NodeId, f: Reg, this: Reg) {
        match self.ast.node(callee).kind {
            NodeKind::Member { .. } | NodeKind::Call { .. } if !self.is_super_call(callee) => {
                self.spine(callee, f, Some(this));
            }
            NodeKind::Identifier { name } => {
                self.ident_read(callee, name, f);
                if self.res_of(callee) == Res::Dynamic {
                    let c = self.name_const(name);
                    self.emit(Op::NameThis { dst: this, name: c });
                } else {
                    self.emit(Op::Undef { dst: this });
                }
            }
            _ => {
                self.expr(callee, f);
                self.emit(Op::Undef { dst: this });
            }
        }
    }

    fn is_super_call(&self, n: NodeId) -> bool {
        matches!(self.ast.node(n).kind, NodeKind::Call { callee, .. }
            if matches!(self.ast.node(callee).kind, NodeKind::Super))
    }

    /// Arguments into consecutive registers, or an array when there is a spread.
    fn args(&mut self, list: crate::ast::ListId) -> Args {
        let items: Vec<NodeId> = self.ast.list(list).to_vec();
        let spread = items
            .iter()
            .any(|&a| matches!(self.ast.node(a).kind, NodeKind::Spread { .. }));
        if spread || items.len() > 60_000 {
            let arr = self.reg();
            self.emit(Op::NewArray { dst: arr });
            let t = self.reg();
            for a in items {
                match self.ast.node(a).kind {
                    NodeKind::Spread { argument } => {
                        self.expr(argument, t);
                        self.emit(Op::ArrSpread { arr, src: t });
                    }
                    _ => {
                        self.expr(a, t);
                        self.emit(Op::ArrPush { arr, src: t });
                    }
                }
            }
            return Args::Array(arr);
        }
        let start = self.regs(items.len() as u32);
        for (i, &a) in items.iter().enumerate() {
            self.expr(a, start + i as Reg);
        }
        Args::Regs(start, items.len() as u16)
    }

    /// A member/call chain, iteratively. `this_out` receives the receiver of the last link
    /// (for a following call).
    pub(super) fn spine(&mut self, n: NodeId, dst: Reg, this_out: Option<Reg>) {
        let mut links = Vec::new();
        let mut cur = n;
        loop {
            match self.ast.node(cur).kind {
                NodeKind::Member { object, .. } => {
                    links.push(cur);
                    cur = object;
                }
                NodeKind::Call { callee, .. }
                    if !matches!(self.ast.node(callee).kind, NodeKind::Super) =>
                {
                    links.push(cur);
                    cur = callee;
                }
                _ => break,
            }
        }
        links.reverse();
        let base = cur;
        let m = self.mark();
        let val = self.reg();
        let obj = self.reg();
        let mut has_recv = false;
        let mut super_base = false;
        let mut eval_call = false;
        let first_is_call = links.first().is_some_and(|&l| {
            matches!(
                self.ast.node(l).kind,
                NodeKind::Call {
                    optional: false,
                    ..
                }
            )
        });
        match self.ast.node(base).kind {
            NodeKind::Super => super_base = true,
            NodeKind::Identifier { name } if first_is_call => {
                self.ident_read(base, name, val);
                if self.res_of(base) == Res::Dynamic {
                    let c = self.name_const(name);
                    self.emit(Op::NameThis { dst: obj, name: c });
                    has_recv = true;
                }
                eval_call = self.ast.name(name) == "eval";
            }
            _ => self.expr(base, val),
        }
        for (k, &link) in links.iter().enumerate() {
            let lm = self.mark();
            match self.ast.node(link).kind {
                NodeKind::Member {
                    property,
                    computed,
                    optional,
                    ..
                } => {
                    if optional {
                        if let Some(nil) = self.fs.chain_nil {
                            self.jmp_nullish(val, nil);
                        }
                    }
                    if super_base && k == 0 {
                        self.emit_this(base, obj);
                        let key = self.reg();
                        if computed {
                            self.expr(property, key);
                        } else {
                            let c = self.prop_name_const(property);
                            self.emit(Op::Const { dst: key, idx: c });
                        }
                        self.emit(Op::GetSuper {
                            dst: val,
                            key,
                            this: obj,
                        });
                    } else {
                        self.emit(Op::Mov { dst: obj, src: val });
                        if computed {
                            let key = self.reg();
                            self.expr(property, key);
                            self.emit(Op::GetElem { dst: val, obj, key });
                        } else {
                            let name = self.prop_name_const(property);
                            self.emit(Op::GetProp {
                                dst: val,
                                obj,
                                name,
                            });
                        }
                    }
                    has_recv = true;
                }
                NodeKind::Call {
                    arguments,
                    optional,
                    ..
                } => {
                    if optional {
                        if let Some(nil) = self.fs.chain_nil {
                            self.jmp_nullish(val, nil);
                        }
                    }
                    if !has_recv {
                        self.emit(Op::Undef { dst: obj });
                    }
                    let direct_eval = eval_call && k == 0;
                    match self.args(arguments) {
                        Args::Regs(args, argc) => {
                            if direct_eval {
                                self.emit(Op::CallEval {
                                    dst: val,
                                    callee: val,
                                    args,
                                    argc,
                                });
                            } else {
                                self.emit(Op::Call {
                                    dst: val,
                                    callee: val,
                                    this: obj,
                                    args,
                                    argc,
                                });
                            }
                        }
                        Args::Array(arr) => self.emit(Op::CallSpread {
                            dst: val,
                            callee: val,
                            this: obj,
                            arr,
                        }),
                    }
                    has_recv = false;
                }
                _ => {}
            }
            self.release(lm);
        }
        if let Some(t) = this_out {
            if has_recv {
                self.emit(Op::Mov { dst: t, src: obj });
            } else {
                self.emit(Op::Undef { dst: t });
            }
        }
        self.emit(Op::Mov { dst, src: val });
        self.release(m);
    }

    fn super_call(&mut self, n: NodeId, dst: Reg) {
        let NodeKind::Call { arguments, .. } = self.ast.node(n).kind else {
            return;
        };
        let r = self.reg();
        match self.args(arguments) {
            Args::Regs(args, argc) => self.emit(Op::SuperCall { dst: r, args, argc }),
            Args::Array(arr) => self.emit(Op::SuperCallSpread { dst: r, arr }),
        }
        self.emit(Op::SetThis { src: r });
        match self.an.meta.get(&n).copied() {
            Some(MetaRes::Binding(s, i)) => self.write_binding(s, i, None, r, true),
            _ => {
                // The constructor itself: update its pseudo-binding when arrows read it.
                let fscope = self.an.funcs[self.fs.func as usize].scope;
                if let Some(i) = self.scope(fscope).find(super::scope::BName::This) {
                    self.write_binding(fscope, i, None, r, true);
                }
            }
        }
        self.emit(Op::Mov { dst, src: r });
    }

    fn array_lit(&mut self, dst: Reg, elements: crate::ast::ListId) {
        let items: Vec<NodeId> = self.ast.list(elements).to_vec();
        let arr = self.reg();
        let t = self.reg();
        self.emit(Op::NewArray { dst: arr });
        for e in items {
            match self.ast.node(e).kind {
                NodeKind::Hole => self.emit(Op::ArrHole { arr }),
                NodeKind::Spread { argument } => {
                    self.expr(argument, t);
                    self.emit(Op::ArrSpread { arr, src: t });
                }
                _ => {
                    self.expr(e, t);
                    self.emit(Op::ArrPush { arr, src: t });
                }
            }
        }
        self.emit(Op::Mov { dst, src: arr });
    }

    /// UTF-16 text of a non-computed property key.
    pub(super) fn static_key_units(&self, key: NodeId) -> Option<Vec<u16>> {
        match self.ast.node(key).kind {
            NodeKind::Identifier { name } => Some(self.ast.name(name).encode_utf16().collect()),
            NodeKind::String(s) => Some(self.ast.string(s).to_vec()),
            NodeKind::Number(v) => Some(
                crate::vm::numconv::number_to_string(v)
                    .encode_utf16()
                    .collect(),
            ),
            NodeKind::BigInt(n) => Some(self.ast.name(n).encode_utf16().collect()),
            _ => None,
        }
    }

    /// Evaluate a property key into `k` (computed keys are converted to property keys).
    fn key_into(&mut self, key: NodeId, computed: bool, k: Reg) -> Option<Vec<u16>> {
        if computed {
            self.expr(key, k);
            self.emit(Op::Un {
                op: UnOp::ToPropertyKey,
                dst: k,
                src: k,
            });
            None
        } else {
            let units = self.static_key_units(key).unwrap_or_default();
            let c = self.str_const_units(&units);
            self.emit(Op::Const { dst: k, idx: c });
            Some(units)
        }
    }

    fn is_anon_fn(&self, n: NodeId) -> bool {
        match self.ast.node(n).kind {
            NodeKind::Function(f) => f.id.is_none(),
            NodeKind::Class(c) => c.id.is_none(),
            _ => false,
        }
    }

    fn object_lit(&mut self, dst: Reg, properties: crate::ast::ListId) {
        let props: Vec<NodeId> = self.ast.list(properties).to_vec();
        let o = self.reg();
        self.emit(Op::NewObject { dst: o });
        for p in props {
            let m = self.mark();
            match self.ast.node(p).kind {
                NodeKind::Spread { argument } => {
                    let v = self.reg();
                    self.expr(argument, v);
                    self.emit(Op::CopyProps { dst: o, src: v });
                }
                NodeKind::Property {
                    key,
                    value,
                    kind,
                    method,
                    shorthand,
                    computed,
                } => {
                    let k = self.reg();
                    let v = self.reg();
                    if kind == PropKind::Init && !method && !computed && !shorthand {
                        let is_proto = self
                            .static_key_units(key)
                            .is_some_and(|u| u == "__proto__".encode_utf16().collect::<Vec<_>>());
                        if is_proto {
                            self.expr(value, v);
                            self.emit(Op::SetProtoLit { obj: o, src: v });
                            self.release(m);
                            continue;
                        }
                    }
                    let units = self.key_into(key, computed, k);
                    match kind {
                        PropKind::Init if !method => {
                            self.expr_named(value, v, units.as_deref());
                            if computed && self.is_anon_fn(value) {
                                self.emit(Op::SetFnName {
                                    func: v,
                                    key: k,
                                    prefix: 0,
                                });
                            }
                            self.emit(Op::DefineData {
                                obj: o,
                                key: k,
                                src: v,
                            });
                        }
                        PropKind::Init => {
                            let idx = self.function_child(value, Some(CodeKind::Method), units);
                            self.emit(Op::Closure { dst: v, idx });
                            if computed {
                                self.emit(Op::SetFnName {
                                    func: v,
                                    key: k,
                                    prefix: 0,
                                });
                            }
                            self.emit(Op::DefineMethod {
                                obj: o,
                                key: k,
                                src: v,
                                enumerable: true,
                            });
                        }
                        PropKind::Get | PropKind::Set => {
                            let setter = kind == PropKind::Set;
                            self.accessor(o, k, v, value, units, setter, true, computed);
                        }
                    }
                }
                _ => {}
            }
            self.release(m);
        }
        self.emit(Op::Mov { dst, src: o });
    }

    #[allow(clippy::too_many_arguments)]
    fn accessor(
        &mut self,
        obj: Reg,
        k: Reg,
        v: Reg,
        value: NodeId,
        units: Option<Vec<u16>>,
        setter: bool,
        enumerable: bool,
        computed: bool,
    ) {
        let name = units.map(|u| {
            let mut n: Vec<u16> = if setter { "set " } else { "get " }
                .encode_utf16()
                .collect();
            n.extend_from_slice(&u);
            n
        });
        let kind = if setter {
            CodeKind::Setter
        } else {
            CodeKind::Getter
        };
        let idx = self.function_child(value, Some(kind), name);
        self.emit(Op::Closure { dst: v, idx });
        if computed {
            self.emit(Op::SetFnName {
                func: v,
                key: k,
                prefix: if setter { 2 } else { 1 },
            });
        }
        self.emit(Op::DefineAccessor {
            obj,
            key: k,
            src: v,
            setter,
            enumerable,
        });
    }

    /// A class declaration or expression into `dst`.
    pub(super) fn class_expr(&mut self, n: NodeId, dst: Reg, hint: Option<&[u16]>) {
        let NodeKind::Class(c) = self.ast.node(n).kind else {
            return;
        };
        let scope = self.an.scope_of.get(&n).copied();
        let prev = scope.map(|s| self.enter_scope(s));
        let m = self.mark();
        let sup = self.reg();
        if let Some(sc) = c.super_class {
            self.expr(sc, sup);
        }
        let name: Vec<u16> = match c.id.and_then(|id| self.ident_name(id)) {
            Some(nm) => self.ast.name(nm).encode_utf16().collect(),
            None => hint.map(<[u16]>::to_vec).unwrap_or_default(),
        };
        let methods: Vec<NodeId> = self.ast.list(c.body).to_vec();
        let ctor = methods.iter().copied().find(|&mm| {
            matches!(
                self.ast.node(mm).kind,
                NodeKind::Method {
                    kind: MethodKind::Constructor,
                    ..
                }
            )
        });
        let derived = c.super_class.is_some();
        let kind = if derived {
            CodeKind::ClassDerived
        } else {
            CodeKind::ClassBase
        };
        let code = match ctor {
            Some(cm) => {
                let NodeKind::Method { value, .. } = self.ast.node(cm).kind else {
                    return;
                };
                let code = self.compile_function(value, Some(kind), Some(name.clone()));
                let span = self.ast.node(n).span;
                self.set_source(code, span.start, span.end);
                code
            }
            None => {
                let code = self.implicit_ctor(derived, &name);
                let span = self.ast.node(n).span;
                self.set_source(code, span.start, span.end);
                code
            }
        };
        let idx = self.push_child(code);
        let f = self.regs(2);
        self.emit(Op::Class {
            dst: f,
            idx,
            sup,
            has_super: derived,
        });
        for mm in methods {
            let NodeKind::Method {
                key,
                value,
                kind,
                is_static,
                computed,
            } = self.ast.node(mm).kind
            else {
                continue;
            };
            if kind == MethodKind::Constructor {
                continue;
            }
            let lm = self.mark();
            let target = if is_static { f } else { f + 1 };
            let k = self.reg();
            let v = self.reg();
            let units = self.key_into(key, computed, k);
            match kind {
                MethodKind::Method => {
                    let idx = self.function_child(value, Some(CodeKind::Method), units);
                    self.emit(Op::Closure { dst: v, idx });
                    if computed {
                        self.emit(Op::SetFnName {
                            func: v,
                            key: k,
                            prefix: 0,
                        });
                    }
                    self.emit(Op::DefineMethod {
                        obj: target,
                        key: k,
                        src: v,
                        enumerable: false,
                    });
                }
                MethodKind::Get | MethodKind::Set => {
                    let setter = kind == MethodKind::Set;
                    self.accessor(target, k, v, value, units, setter, false, computed);
                }
                MethodKind::Constructor => {}
            }
            self.release(lm);
        }
        if let (Some(s), Some(id)) = (scope, c.id) {
            if let Some(nm) = self.ident_name(id) {
                if let Some(i) = self.scope(s).find(super::scope::BName::Id(nm)) {
                    self.write_binding(s, i, None, f, true);
                }
            }
        }
        self.emit(Op::Mov { dst, src: f });
        self.release(m);
        if let (Some(s), Some(p)) = (scope, prev) {
            self.exit_scope(s, p);
        }
    }

    fn implicit_ctor(&mut self, derived: bool, name: &[u16]) -> crate::vm::value::CodeRef {
        let name_v = Value::string(self.rt.heap.intern(name));
        let (ops, nregs, kind) = if derived {
            (
                vec![
                    Op::Rest { dst: 0, from: 0 },
                    Op::SuperCallSpread { dst: 1, arr: 0 },
                    Op::SetThis { src: 1 },
                    Op::Undef { dst: 2 },
                    Op::Ret { src: 2 },
                ],
                3,
                CodeKind::ClassDerived,
            )
        } else {
            (
                vec![Op::Undef { dst: 0 }, Op::Ret { src: 0 }],
                1,
                CodeKind::ClassBase,
            )
        };
        let code = Code {
            ops: std::rc::Rc::from(ops),
            consts: Vec::new(),
            children: Vec::new(),
            handlers: Vec::new(),
            scopes: Vec::new(),
            templates: Vec::new(),
            template_cache: Vec::new(),
            nregs,
            nparams: 0,
            length: 0,
            name: name_v,
            kind,
            flavor: crate::vm::bytecode::Flavor::Normal,
            strict: true,
            keeps_args: derived,
            mapped_args: Box::new([]),
            eval_ctx: super::scope::EVAL_NEW_TARGET
                | super::scope::EVAL_SUPER_PROP
                | if derived {
                    super::scope::EVAL_SUPER_CALL
                } else {
                    0
                },
            source: None,
        };
        self.rt.heap.alloc_code(code)
    }

    /// Unary prefixes, iteratively: the innermost operator applies to the operand's
    /// reference (`typeof x`, `delete o.p`), the others to values.
    fn unary(&mut self, n: NodeId, dst: Reg) {
        let mut ops = Vec::new();
        let mut cur = n;
        while let NodeKind::Unary { op, argument } = self.ast.node(cur).kind {
            ops.push(op);
            cur = argument;
        }
        let Some(inner) = ops.pop() else {
            return;
        };
        match inner {
            UnaryOp::Typeof => self.typeof_operand(cur, dst),
            UnaryOp::Delete => self.delete_operand(cur, dst),
            _ => {
                self.expr(cur, dst);
                self.apply_unary(inner, dst);
            }
        }
        while let Some(op) = ops.pop() {
            self.apply_unary(op, dst);
        }
    }

    fn apply_unary(&mut self, op: UnaryOp, dst: Reg) {
        let un = match op {
            UnaryOp::Minus => UnOp::Neg,
            UnaryOp::Plus => UnOp::ToNumber,
            UnaryOp::Not => UnOp::Not,
            UnaryOp::BitNot => UnOp::BitNot,
            UnaryOp::Typeof => UnOp::Typeof,
            UnaryOp::Void => {
                self.emit(Op::Undef { dst });
                return;
            }
            UnaryOp::Delete => {
                self.emit(Op::Bool { dst, v: true });
                return;
            }
        };
        self.emit(Op::Un {
            op: un,
            dst,
            src: dst,
        });
    }

    fn typeof_operand(&mut self, operand: NodeId, dst: Reg) {
        if let NodeKind::Identifier { name } = self.ast.node(operand).kind {
            match self.res_of(operand) {
                Res::Global => {
                    let c = self.name_const(name);
                    self.emit(Op::TypeofGlobal { dst, name: c });
                    return;
                }
                Res::Dynamic => {
                    let c = self.name_const(name);
                    self.emit(Op::TypeofName { dst, name: c });
                    return;
                }
                Res::Local(..) => {}
            }
        }
        self.expr(operand, dst);
        self.emit(Op::Un {
            op: UnOp::Typeof,
            dst,
            src: dst,
        });
    }

    fn delete_operand(&mut self, operand: NodeId, dst: Reg) {
        match self.ast.node(operand).kind {
            NodeKind::Identifier { name } => match self.res_of(operand) {
                Res::Local(..) => self.emit(Op::Bool { dst, v: false }),
                Res::Global | Res::Dynamic => {
                    let c = self.name_const(name);
                    self.emit(Op::DeleteName { dst, name: c });
                }
            },
            NodeKind::Member {
                object,
                property,
                computed,
                ..
            } => self.delete_member(object, property, computed, dst),
            NodeKind::Chain { expression } => {
                let NodeKind::Member {
                    object,
                    property,
                    computed,
                    optional,
                } = self.ast.node(expression).kind
                else {
                    self.expr(operand, dst);
                    self.emit(Op::Bool { dst, v: true });
                    return;
                };
                let saved = self.fs.chain_nil;
                let nil = self.label();
                let end = self.label();
                self.fs.chain_nil = Some(nil);
                let o = self.reg();
                self.expr(object, o);
                if optional {
                    self.jmp_nullish(o, nil);
                }
                let k = self.reg();
                if computed {
                    self.expr(property, k);
                } else {
                    let c = self.prop_name_const(property);
                    self.emit(Op::Const { dst: k, idx: c });
                }
                let strict = self.fs.strict;
                self.emit(Op::DelElem {
                    dst,
                    obj: o,
                    key: k,
                    strict,
                });
                self.fs.chain_nil = saved;
                self.jmp(end);
                self.place(nil);
                self.emit(Op::Bool { dst, v: true });
                self.place(end);
            }
            _ => {
                self.expr(operand, dst);
                self.emit(Op::Bool { dst, v: true });
            }
        }
    }

    fn delete_member(&mut self, object: NodeId, property: NodeId, computed: bool, dst: Reg) {
        if matches!(self.ast.node(object).kind, NodeKind::Super) {
            let t = self.reg();
            self.emit_this(object, t);
            self.throw_error(ErrKind::Reference, "Unsupported reference to 'super'");
            return;
        }
        let o = self.reg();
        self.expr(object, o);
        let k = self.reg();
        if computed {
            self.expr(property, k);
        } else {
            let c = self.prop_name_const(property);
            self.emit(Op::Const { dst: k, idx: c });
        }
        let strict = self.fs.strict;
        self.emit(Op::DelElem {
            dst,
            obj: o,
            key: k,
            strict,
        });
    }

    /// Binary and logical operator trees with an explicit work list.
    fn binary_tree(&mut self, n: NodeId, dst: Reg) {
        let mut work = vec![Work::Eval(n, dst)];
        while let Some(w) = work.pop() {
            match w {
                Work::Eval(node, d) => match self.ast.node(node).kind {
                    NodeKind::Binary { op, left, right } => {
                        let mark = self.mark();
                        let t = self.reg();
                        work.push(Work::Apply(bin_op(op), d, t, mark));
                        work.push(Work::Eval(right, t));
                        work.push(Work::Eval(left, d));
                    }
                    NodeKind::Logical { op, left, right } => {
                        let end = self.label();
                        work.push(Work::Place(end));
                        work.push(Work::Eval(right, d));
                        work.push(Work::Short(op, d, end));
                        work.push(Work::Eval(left, d));
                    }
                    _ => self.expr(node, d),
                },
                Work::Apply(op, d, t, mark) => {
                    self.emit(Op::Bin {
                        op,
                        dst: d,
                        a: d,
                        b: t,
                    });
                    self.release(mark);
                }
                Work::Short(op, d, end) => match op {
                    LogicalOp::And => self.jmp_false(d, end),
                    LogicalOp::Or => self.jmp_true(d, end),
                    LogicalOp::Coalesce => self.jmp_not_nullish(d, end),
                },
                Work::Place(l) => self.place(l),
            }
        }
    }

    fn update(&mut self, dst: Reg, op: UpdateOp, prefix: bool, argument: NodeId) {
        let un = match op {
            UpdateOp::Increment => UnOp::Inc,
            UpdateOp::Decrement => UnOp::Dec,
        };
        let old = self.reg();
        let new = self.reg();
        match self.ast.node(argument).kind {
            NodeKind::Identifier { name } => {
                self.ident_read(argument, name, old);
                self.emit(Op::Un {
                    op: UnOp::ToNumeric,
                    dst: old,
                    src: old,
                });
                self.emit(Op::Un {
                    op: un,
                    dst: new,
                    src: old,
                });
                self.ident_write(argument, name, new);
            }
            NodeKind::Member { .. } => {
                let Some(r) = self.member_ref(argument) else {
                    return;
                };
                self.member_get(&r, old);
                self.emit(Op::Un {
                    op: UnOp::ToNumeric,
                    dst: old,
                    src: old,
                });
                self.emit(Op::Un {
                    op: un,
                    dst: new,
                    src: old,
                });
                self.member_put(&r, new);
            }
            _ => {
                self.expr(argument, old);
                self.throw_error(
                    ErrKind::Reference,
                    "Invalid left-hand side expression in update operation",
                );
                return;
            }
        }
        self.emit(Op::Mov {
            dst,
            src: if prefix { new } else { old },
        });
    }

    fn assign(&mut self, dst: Reg, op: AssignOp, target: NodeId, value: NodeId) {
        let v = self.reg();
        match (assign_op(op), self.ast.node(target).kind) {
            (None, NodeKind::Identifier { name }) => {
                let hint = self.ident_hint(target);
                self.expr_named(value, v, hint.as_deref());
                self.ident_write(target, name, v);
            }
            (None, NodeKind::Member { .. }) => {
                let Some(r) = self.member_ref_store(target) else {
                    return;
                };
                self.expr(value, v);
                self.member_put(&r, v);
            }
            (None, NodeKind::ArrayPattern { .. } | NodeKind::ObjectPattern { .. }) => {
                self.expr(value, v);
                self.pattern_assign(target, v);
            }
            (Some(bop), NodeKind::Identifier { name }) => {
                let cur = self.reg();
                self.ident_read(target, name, cur);
                self.expr(value, v);
                self.emit(Op::Bin {
                    op: bop,
                    dst: v,
                    a: cur,
                    b: v,
                });
                self.ident_write(target, name, v);
            }
            (Some(bop), NodeKind::Member { .. }) => {
                let Some(r) = self.member_ref(target) else {
                    return;
                };
                let cur = self.reg();
                self.member_get(&r, cur);
                self.expr(value, v);
                self.emit(Op::Bin {
                    op: bop,
                    dst: v,
                    a: cur,
                    b: v,
                });
                self.member_put(&r, v);
            }
            _ => {
                let t = self.reg();
                self.expr(target, t);
                self.throw_error(ErrKind::Reference, "Invalid left-hand side in assignment");
                return;
            }
        }
        self.emit(Op::Mov { dst, src: v });
    }
}

#[allow(dead_code)]
fn is_arrow(f: &crate::ast::Function) -> bool {
    f.flags.contains(FnFlags::ARROW)
}
