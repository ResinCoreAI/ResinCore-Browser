//! Destructuring: binding initialisation (declarations, parameters, `catch`) and
//! destructuring assignment.

use super::Unit;
use crate::ast::{NodeId, NodeKind};
use crate::vm::bytecode::{ErrKind, Handler, NONE, Op, Reg, UnOp};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PMode {
    Init { lexical: bool },
    Assign,
}

/// A pre-evaluated member reference of an assignment target.
enum MemberRef {
    Prop { obj: Reg, name: u32 },
    Elem { obj: Reg, key: Reg },
    Super { this: Reg, key: Reg },
    Private { obj: Reg, key: Reg },
}

impl Unit<'_> {
    /// Initialise the bindings of declaration target `target` from `src`.
    pub(super) fn pattern_init(&mut self, target: NodeId, src: Reg, lexical: bool) {
        self.pattern(target, src, PMode::Init { lexical });
    }

    /// Destructuring assignment of `src` to `target` (also plain identifier/member targets).
    pub(super) fn pattern_assign(&mut self, target: NodeId, src: Reg) {
        self.pattern(target, src, PMode::Assign);
    }

    fn pattern(&mut self, target: NodeId, src: Reg, mode: PMode) {
        if !self.descend() {
            return;
        }
        let m = self.mark();
        match self.ast.node(target).kind {
            NodeKind::Identifier { name } => match mode {
                PMode::Init { lexical } => self.ident_init(target, name, src, lexical),
                PMode::Assign => self.ident_write(target, name, src),
            },
            NodeKind::Member { .. } => {
                if let Some(r) = self.member_ref_store(target) {
                    self.member_put(&r, src);
                }
            }
            NodeKind::AssignPattern { target: t, default } => {
                let v = self.reg();
                self.emit(Op::Mov { dst: v, src });
                self.apply_default(t, default, v);
                self.pattern(t, v, mode);
            }
            NodeKind::ArrayPattern { elements } => self.array_pattern(elements, src, mode),
            NodeKind::ObjectPattern { properties } => self.object_pattern(properties, src, mode),
            _ => {
                // Call expressions as assignment targets (sloppy mode): a runtime error.
                let t = self.reg();
                self.expr(target, t);
                self.throw_error(ErrKind::Reference, "Invalid left-hand side in assignment");
            }
        }
        self.release(m);
        self.ascend();
    }

    /// `v = default` when `v` is undefined (with function naming for identifier targets).
    fn apply_default(&mut self, target: NodeId, default: NodeId, v: Reg) {
        let skip = self.label();
        self.jmp_not_undef(v, skip);
        let hint = self.ident_hint(target);
        self.expr_named(default, v, hint.as_deref());
        self.place(skip);
    }

    /// Evaluate the object (and key) of a member target.
    pub(super) fn member_ref(&mut self, target: NodeId) -> Option<MemberRefOut> {
        self.member_ref_with(target, true)
    }

    /// A reference for a plain assignment target: the key is converted by the store, after
    /// the right-hand side has run.
    pub(super) fn member_ref_store(&mut self, target: NodeId) -> Option<MemberRefOut> {
        self.member_ref_with(target, false)
    }

    /// `convert`: check the base and convert a computed key now (references that are read
    /// before they are written: compound assignment, update, and so on).
    fn member_ref_with(&mut self, target: NodeId, convert: bool) -> Option<MemberRefOut> {
        let NodeKind::Member {
            object,
            property,
            computed,
            ..
        } = self.ast.node(target).kind
        else {
            return None;
        };
        if matches!(self.ast.node(object).kind, NodeKind::Super) {
            let this = self.reg();
            self.emit_this(object, this);
            let key = self.reg();
            if computed {
                self.expr(property, key);
                self.emit(Op::Un {
                    op: UnOp::ToPropertyKey,
                    dst: key,
                    src: key,
                });
            } else {
                let name = self.prop_name_const(property);
                self.emit(Op::Const {
                    dst: key,
                    idx: name,
                });
            }
            return Some(MemberRefOut(MemberRef::Super { this, key }));
        }
        let obj = self.reg();
        self.expr(object, obj);
        if let NodeKind::PrivateName { name } = self.ast.node(property).kind {
            let key = self.reg();
            self.ident_read(property, name, key);
            return Some(MemberRefOut(MemberRef::Private { obj, key }));
        }
        if computed {
            let key = self.reg();
            self.expr(property, key);
            if !convert {
                return Some(MemberRefOut(MemberRef::Elem { obj, key }));
            }
            // GetValue/PutValue check the base before converting the key.
            let scratch = self.reg();
            self.emit(Op::Un {
                op: UnOp::RequireObjectCoercible,
                dst: scratch,
                src: obj,
            });
            self.emit(Op::Un {
                op: UnOp::ToPropertyKey,
                dst: key,
                src: key,
            });
            Some(MemberRefOut(MemberRef::Elem { obj, key }))
        } else {
            let name = self.prop_name_const(property);
            Some(MemberRefOut(MemberRef::Prop { obj, name }))
        }
    }

    pub(super) fn member_get(&mut self, r: &MemberRefOut, dst: Reg) {
        match r.0 {
            MemberRef::Prop { obj, name } => self.emit(Op::GetProp {
                dst,
                obj,
                name,
                ic: 0,
            }),
            MemberRef::Elem { obj, key } => self.emit(Op::GetElem { dst, obj, key }),
            MemberRef::Super { this, key } => self.emit(Op::GetSuper { dst, key, this }),
            MemberRef::Private { obj, key } => self.emit(Op::PrivateGet { dst, obj, key }),
        }
    }

    pub(super) fn member_put(&mut self, r: &MemberRefOut, src: Reg) {
        let strict = self.fs.strict;
        match r.0 {
            MemberRef::Prop { obj, name } => self.emit(Op::SetProp {
                obj,
                name,
                src,
                strict,
                ic: 0,
            }),
            MemberRef::Elem { obj, key } => self.emit(Op::SetElem {
                obj,
                key,
                src,
                strict,
            }),
            MemberRef::Super { this, key } => self.emit(Op::SetSuper { key, src, this }),
            MemberRef::Private { obj, key } => self.emit(Op::PrivateSet { obj, key, src }),
        }
    }

    /// Name constant of a non-computed property (identifier).
    pub(super) fn prop_name_const(&mut self, property: NodeId) -> u32 {
        match self.ast.node(property).kind {
            NodeKind::Identifier { name } => self.name_const(name),
            _ => {
                let units = self.static_key_units(property).unwrap_or_default();
                self.str_const_units(&units)
            }
        }
    }

    /// The target of a pattern element after stripping a default.
    fn element_target(&self, el: NodeId) -> NodeId {
        match self.ast.node(el).kind {
            NodeKind::AssignPattern { target, .. } => target,
            _ => el,
        }
    }

    /// Store `v` into element target `el` (handling the default), with a member reference
    /// evaluated beforehand for assignment patterns.
    fn store_element(&mut self, el: NodeId, v: Reg, pre: Option<MemberRefOut>, mode: PMode) {
        let (target, default) = match self.ast.node(el).kind {
            NodeKind::AssignPattern { target, default } => (target, Some(default)),
            _ => (el, None),
        };
        if let Some(d) = default {
            self.apply_default(target, d, v);
        }
        match pre {
            Some(r) => self.member_put(&r, v),
            None => self.pattern(target, v, mode),
        }
    }

    fn pre_ref(&mut self, el: NodeId, mode: PMode) -> Option<MemberRefOut> {
        if mode != PMode::Assign {
            return None;
        }
        let t = self.element_target(el);
        if matches!(self.ast.node(t).kind, NodeKind::Member { .. }) {
            self.member_ref(t)
        } else {
            None
        }
    }

    fn array_pattern(&mut self, elements: crate::ast::ListId, src: Reg, mode: PMode) {
        let els: Vec<NodeId> = self.ast.list(elements).to_vec();
        let it = self.regs(2);
        let done = self.reg();
        let exc = self.reg();
        self.emit(Op::GetIter { dst: it, src });
        self.emit(Op::Bool {
            dst: done,
            v: false,
        });
        let depth = self.fs.env_depth;
        let start = self.pc();
        for el in els {
            let m = self.mark();
            match self.ast.node(el).kind {
                NodeKind::Hole => {
                    let v = self.reg();
                    self.emit(Op::IterStep {
                        dst: v,
                        iter: it,
                        done,
                    });
                }
                NodeKind::Rest { argument } => {
                    let pre = self.pre_ref(argument, mode);
                    let arr = self.reg();
                    self.emit(Op::NewArray { dst: arr });
                    let top = self.label();
                    let end = self.label();
                    let v = self.reg();
                    self.place(top);
                    self.emit(Op::IterStep {
                        dst: v,
                        iter: it,
                        done,
                    });
                    self.jmp_true(done, end);
                    self.emit(Op::ArrPush { arr, src: v });
                    self.jmp(top);
                    self.place(end);
                    match pre {
                        Some(r) => self.member_put(&r, arr),
                        None => self.pattern(argument, arr, mode),
                    }
                }
                _ => {
                    let pre = self.pre_ref(el, mode);
                    let v = self.reg();
                    self.emit(Op::IterStep {
                        dst: v,
                        iter: it,
                        done,
                    });
                    self.store_element(el, v, pre, mode);
                }
            }
            self.release(m);
        }
        let end = self.pc();
        let skip = self.label();
        let after = self.label();
        self.jmp_true(done, skip);
        self.emit(Op::IterClose { iter: it });
        self.place(skip);
        self.jmp(after);
        let pad = self.pc();
        self.fs.handlers.push(Handler {
            start,
            end,
            target: pad,
            reg: exc,
            env_depth: depth,
        });
        let rethrow = self.label();
        self.jmp_true(done, rethrow);
        self.emit(Op::IterCloseQuiet { iter: it });
        self.place(rethrow);
        self.emit(Op::Throw { src: exc });
        self.place(after);
        let _ = NONE;
    }

    fn object_pattern(&mut self, properties: crate::ast::ListId, src: Reg, mode: PMode) {
        let props: Vec<NodeId> = self.ast.list(properties).to_vec();
        self.emit(Op::Un {
            op: UnOp::RequireObjectCoercible,
            dst: src,
            src,
        });
        let has_rest = props
            .last()
            .is_some_and(|&p| matches!(self.ast.node(p).kind, NodeKind::Rest { .. }));
        let nkeys = if has_rest { props.len() - 1 } else { 0 };
        let keys = if has_rest { self.regs(nkeys as u32) } else { 0 };
        for (k, &p) in props.iter().enumerate() {
            let m = self.mark();
            match self.ast.node(p).kind {
                NodeKind::Property {
                    key,
                    value,
                    computed,
                    ..
                } => {
                    let kr = if has_rest {
                        keys + k as Reg
                    } else {
                        self.reg()
                    };
                    if computed {
                        self.expr(key, kr);
                        self.emit(Op::Un {
                            op: UnOp::ToPropertyKey,
                            dst: kr,
                            src: kr,
                        });
                    } else {
                        let c = self.prop_name_const(key);
                        self.emit(Op::Const { dst: kr, idx: c });
                    }
                    let pre = self.pre_ref(value, mode);
                    let v = self.reg();
                    self.emit(Op::GetElem {
                        dst: v,
                        obj: src,
                        key: kr,
                    });
                    self.store_element(value, v, pre, mode);
                }
                NodeKind::Rest { argument } => {
                    let pre = self.pre_ref(argument, mode);
                    let o = self.reg();
                    self.emit(Op::NewObject { dst: o });
                    self.emit(Op::CopyPropsExcept {
                        dst: o,
                        src,
                        keys,
                        count: nkeys.min(u16::MAX as usize) as u16,
                    });
                    match pre {
                        Some(r) => self.member_put(&r, o),
                        None => self.pattern(argument, o, mode),
                    }
                }
                _ => {}
            }
            self.release(m);
        }
    }
}

/// Opaque handle for a pre-evaluated member reference.
pub(super) struct MemberRefOut(MemberRef);
