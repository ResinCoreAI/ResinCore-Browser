//! Binding patterns, cover-grammar reinterpretation and bound names.

use super::scope::Bind;
use super::{PResult, Parser, kw};
use crate::ast::{AssignOp, Name, NodeId, NodeKind, PropKind};
use crate::lexer::Tok;

impl Parser<'_> {
    /// `BindingIdentifier` or `BindingPattern`.
    pub(super) fn parse_binding_target(&mut self) -> PResult<NodeId> {
        self.enter()?;
        let r = match self.tok.kind {
            Tok::LBracket => self.parse_array_binding(),
            Tok::LBrace => self.parse_object_binding(),
            _ => self.parse_binding_ident(),
        };
        self.leave();
        r
    }

    /// `BindingElement`: a target with an optional initializer.
    pub(super) fn parse_binding_element(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        let target = self.parse_binding_target()?;
        if self.eat(Tok::Eq)? {
            let default = self.parse_assign_in()?;
            return Ok(self.node(NodeKind::AssignPattern { target, default }, start));
        }
        Ok(target)
    }

    fn parse_array_binding(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let mark = self.scratch.len();
        loop {
            match self.tok.kind {
                Tok::RBracket => break,
                Tok::Comma => {
                    let s = self.tok.start;
                    self.next()?;
                    let h = self.node(NodeKind::Hole, s);
                    self.scratch.push(h);
                    continue;
                }
                Tok::Ellipsis => {
                    let s = self.tok.start;
                    self.next()?;
                    let argument = self.parse_binding_target()?;
                    let r = self.node(NodeKind::Rest { argument }, s);
                    self.scratch.push(r);
                    if !self.at(Tok::RBracket) {
                        return self.err("rest element must be last", self.tok.start);
                    }
                    break;
                }
                _ => {
                    let e = self.parse_binding_element()?;
                    self.scratch.push(e);
                }
            }
            if self.at(Tok::RBracket) {
                break;
            }
            self.expect(Tok::Comma)?;
        }
        self.expect(Tok::RBracket)?;
        let elements = self.list_from(mark);
        Ok(self.node(NodeKind::ArrayPattern { elements }, start))
    }

    fn parse_object_binding(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let mark = self.scratch.len();
        loop {
            if self.at(Tok::RBrace) {
                break;
            }
            let pstart = self.tok.start;
            if self.at(Tok::Ellipsis) {
                self.next()?;
                let argument = self.parse_binding_ident()?;
                let r = self.node(NodeKind::Rest { argument }, pstart);
                self.scratch.push(r);
                if !self.at(Tok::RBrace) {
                    return self.err("rest element must be last", self.tok.start);
                }
                break;
            }
            let key_tok = self.tok;
            let (key, computed, _) = self.parse_property_name()?;
            let shorthand = !computed && key_tok.kind == Tok::Ident && !self.at(Tok::Colon);
            let value = if shorthand {
                // Shorthand `{ a }` / `{ a = 1 }`.
                self.check_binding(key_tok.name(), key_tok.start)?;
                let id = self.node(
                    NodeKind::Identifier {
                        name: key_tok.name(),
                    },
                    pstart,
                );
                if self.eat(Tok::Eq)? {
                    let default = self.parse_assign_in()?;
                    self.node(
                        NodeKind::AssignPattern {
                            target: id,
                            default,
                        },
                        pstart,
                    )
                } else {
                    id
                }
            } else {
                self.expect(Tok::Colon)?;
                self.parse_binding_element()?
            };
            let p = self.node(
                NodeKind::Property {
                    key,
                    value,
                    kind: PropKind::Init,
                    method: false,
                    shorthand,
                    computed,
                },
                pstart,
            );
            self.scratch.push(p);
            if self.at(Tok::RBrace) {
                break;
            }
            self.expect(Tok::Comma)?;
        }
        self.expect(Tok::RBrace)?;
        let properties = self.list_from(mark);
        Ok(self.node(NodeKind::ObjectPattern { properties }, start))
    }

    /// Is `id` an array or object literal that may still become a pattern?
    pub(super) fn is_pattern_literal(&self, id: NodeId) -> bool {
        let n = self.ast.node(id);
        !n.parenthesized && matches!(n.kind, NodeKind::Array { .. } | NodeKind::Object { .. })
    }

    /// Early errors of a simple assignment target (`++`, compound assignment, `=` with a
    /// non-literal left side, for-in/of heads).
    pub(super) fn check_simple_target(&self, id: NodeId) -> PResult<()> {
        let n = self.ast.node(id);
        match n.kind {
            NodeKind::Identifier { name } => {
                if self.ctx.strict && (name == kw::EVAL || name == kw::ARGUMENTS) {
                    return self.err("invalid assignment target in strict mode", n.span.start);
                }
                Ok(())
            }
            NodeKind::Member {
                optional: false, ..
            } => Ok(()),
            // Web compatibility (ECMA-262 §13.15.1, Annex B): `f() = 1` is a runtime
            // ReferenceError rather than an early error in sloppy mode.
            NodeKind::Call {
                optional: false, ..
            } if !self.ctx.strict => Ok(()),
            _ => self.err("invalid assignment target", n.span.start),
        }
    }

    /// Reinterpret an expression as a destructuring pattern in place: an assignment pattern
    /// (`binding == false`) or arrow parameters (`binding == true`).
    pub(super) fn reinterpret_as_pattern(&mut self, root: NodeId, binding: bool) -> PResult<()> {
        // (node, may be `target = default`)
        let mut work: Vec<(NodeId, bool)> = vec![(root, binding)];
        let mut items: Vec<NodeId> = Vec::new();
        while let Some((id, elem)) = work.pop() {
            let node = *self.ast.node(id);
            let at = node.span.start;
            if binding && node.parenthesized {
                return self.err("invalid destructuring target", at);
            }
            match node.kind {
                NodeKind::Identifier { name } => {
                    if binding {
                        self.check_binding(name, at)?;
                    } else {
                        self.check_simple_target(id)?;
                    }
                }
                NodeKind::Member {
                    optional: false, ..
                } if !binding => {}
                NodeKind::Array { elements } | NodeKind::ArrayPattern { elements }
                    if !node.parenthesized =>
                {
                    *self.ast.kind_mut(id) = NodeKind::ArrayPattern { elements };
                    items.clear();
                    items.extend_from_slice(self.ast.list(elements));
                    let n = items.len();
                    for (i, &el) in items.iter().enumerate() {
                        match self.kind(el) {
                            NodeKind::Hole => {}
                            NodeKind::Spread { argument } | NodeKind::Rest { argument } => {
                                if i + 1 != n || node.trailing_comma_after_rest {
                                    return self.err(
                                        "rest element must be last",
                                        self.ast.node(el).span.start,
                                    );
                                }
                                if matches!(
                                    self.kind(argument),
                                    NodeKind::Assign { .. } | NodeKind::AssignPattern { .. }
                                ) && !self.ast.node(argument).parenthesized
                                {
                                    return self.err(
                                        "rest element may not have a default",
                                        self.ast.node(argument).span.start,
                                    );
                                }
                                *self.ast.kind_mut(el) = NodeKind::Rest { argument };
                                work.push((argument, false));
                            }
                            _ => work.push((el, true)),
                        }
                    }
                }
                NodeKind::Object { properties } | NodeKind::ObjectPattern { properties }
                    if !node.parenthesized =>
                {
                    *self.ast.kind_mut(id) = NodeKind::ObjectPattern { properties };
                    items.clear();
                    items.extend_from_slice(self.ast.list(properties));
                    let n = items.len();
                    for (i, &p) in items.iter().enumerate() {
                        let pn = *self.ast.node(p);
                        match pn.kind {
                            NodeKind::Property {
                                kind: PropKind::Init,
                                method: false,
                                value,
                                ..
                            } => work.push((value, true)),
                            NodeKind::Spread { argument } | NodeKind::Rest { argument } => {
                                if i + 1 != n || node.trailing_comma_after_rest {
                                    return self.err("rest element must be last", pn.span.start);
                                }
                                let a = self.ast.node(argument);
                                let ok = if binding {
                                    matches!(a.kind, NodeKind::Identifier { .. })
                                } else {
                                    matches!(
                                        a.kind,
                                        NodeKind::Identifier { .. }
                                            | NodeKind::Member {
                                                optional: false,
                                                ..
                                            }
                                    )
                                };
                                if !ok {
                                    return self.err("invalid rest element target", a.span.start);
                                }
                                *self.ast.kind_mut(p) = NodeKind::Rest { argument };
                                work.push((argument, false));
                            }
                            _ => return self.err("invalid destructuring target", pn.span.start),
                        }
                    }
                }
                NodeKind::Assign {
                    op: AssignOp::Assign,
                    target,
                    value,
                } if elem && !node.parenthesized => {
                    *self.ast.kind_mut(id) = NodeKind::AssignPattern {
                        target,
                        default: value,
                    };
                    work.push((target, false));
                }
                NodeKind::AssignPattern { target, .. } if elem && !node.parenthesized => {
                    work.push((target, false));
                }
                _ => return self.err("invalid destructuring target", at),
            }
        }
        Ok(())
    }

    /// Bound names of a pattern (iterative), appended to `out` with their offsets.
    pub(super) fn bound_names(&self, root: NodeId, out: &mut Vec<(Name, u32)>) {
        let mut work = vec![root];
        let mut kids = Vec::new();
        while let Some(id) = work.pop() {
            let n = self.ast.node(id);
            match n.kind {
                NodeKind::Identifier { name } => out.push((name, n.span.start)),
                NodeKind::ArrayPattern { elements } => {
                    kids.clear();
                    kids.extend_from_slice(self.ast.list(elements));
                    work.extend(kids.iter().rev());
                }
                NodeKind::ObjectPattern { properties } => {
                    kids.clear();
                    kids.extend_from_slice(self.ast.list(properties));
                    work.extend(kids.iter().rev());
                }
                NodeKind::Property { value, .. } => work.push(value),
                NodeKind::AssignPattern { target, .. } => work.push(target),
                NodeKind::Rest { argument } => work.push(argument),
                _ => {}
            }
        }
    }

    /// Declare every name bound by `pattern`.
    pub(super) fn declare_pattern(&mut self, pattern: NodeId, bind: Bind) -> PResult<()> {
        let mut names = Vec::new();
        self.bound_names(pattern, &mut names);
        for (name, at) in names {
            if bind == Bind::Lexical && name == kw::LET {
                return self.err("let is not a valid lexically bound name", at);
            }
            self.declare(name, bind, at)?;
        }
        Ok(())
    }
}
