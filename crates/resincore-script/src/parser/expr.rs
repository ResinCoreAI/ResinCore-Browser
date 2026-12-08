//! Expressions (ECMA-262 §13).

use super::{PResult, Parser, kw};
use crate::ast::{
    AssignOp, BinaryOp, FnFlags, ListId, LogicalOp, MetaKind, NodeId, NodeKind, PropKind,
    RegExpFlags, StrId, UnaryOp, UpdateOp,
};
use crate::lexer::{F_ESCAPED, F_INVALID_ESCAPE, F_TAIL, Tok};

/// A binary or short-circuit operator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BinOp {
    Bin(BinaryOp),
    Logic(LogicalOp),
}

/// A prefix operator collected by [`Parser::parse_unary`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Prefix {
    Unary(UnaryOp),
    Update(UpdateOp),
    Await,
}

fn assign_op(t: Tok) -> Option<AssignOp> {
    Some(match t {
        Tok::Eq => AssignOp::Assign,
        Tok::PlusEq => AssignOp::Add,
        Tok::MinusEq => AssignOp::Sub,
        Tok::StarEq => AssignOp::Mul,
        Tok::SlashEq => AssignOp::Div,
        Tok::PercentEq => AssignOp::Rem,
        Tok::StarStarEq => AssignOp::Exp,
        Tok::ShlEq => AssignOp::Shl,
        Tok::ShrEq => AssignOp::Shr,
        Tok::UShrEq => AssignOp::UShr,
        Tok::PipeEq => AssignOp::BitOr,
        Tok::CaretEq => AssignOp::BitXor,
        Tok::AmpEq => AssignOp::BitAnd,
        Tok::PipePipeEq => AssignOp::LogicalOr,
        Tok::AmpAmpEq => AssignOp::LogicalAnd,
        Tok::QuestionQuestionEq => AssignOp::Coalesce,
        _ => return None,
    })
}

impl Parser<'_> {
    // ----- entry points -----

    /// `Expression` (comma list); cover constructs are errors.
    pub(super) fn parse_expression(&mut self) -> PResult<NodeId> {
        let saved = self.pending_cover.take();
        let e = self.parse_expression_cover()?;
        if let Some((at, msg)) = self.pending_cover {
            return self.err(msg, at);
        }
        self.pending_cover = saved;
        Ok(e)
    }

    /// `Expression[+In]`.
    pub(super) fn parse_expression_in(&mut self) -> PResult<NodeId> {
        let saved = self.no_in;
        self.no_in = false;
        let r = self.parse_expression();
        self.no_in = saved;
        r
    }

    /// `Expression` that may still be reinterpreted (for-in/of heads).
    pub(super) fn parse_expression_cover(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        let first = self.parse_assign_cover()?;
        if !self.at(Tok::Comma) {
            return Ok(first);
        }
        if let Some((at, msg)) = self.pending_cover {
            return self.err(msg, at);
        }
        let mark = self.scratch.len();
        self.scratch.push(first);
        while self.eat(Tok::Comma)? {
            let e = self.parse_assign()?;
            self.scratch.push(e);
        }
        let expressions = self.list_from(mark);
        Ok(self.node(NodeKind::Sequence { expressions }, start))
    }

    /// `AssignmentExpression`; cover constructs are errors.
    pub(super) fn parse_assign(&mut self) -> PResult<NodeId> {
        let saved = self.pending_cover.take();
        let e = self.parse_assign_cover()?;
        if let Some((at, msg)) = self.pending_cover {
            return self.err(msg, at);
        }
        self.pending_cover = saved;
        Ok(e)
    }

    /// `AssignmentExpression[+In]`.
    pub(super) fn parse_assign_in(&mut self) -> PResult<NodeId> {
        let saved = self.no_in;
        self.no_in = false;
        let r = self.parse_assign();
        self.no_in = saved;
        r
    }

    /// `AssignmentExpression` that leaves an unresolved cover construct in `pending_cover`
    /// when the result is an array/object literal (it may become a pattern).
    pub(super) fn parse_assign_cover(&mut self) -> PResult<NodeId> {
        self.enter()?;
        let r = self.parse_assign_inner();
        self.leave();
        r
    }

    fn parse_assign_inner(&mut self) -> PResult<NodeId> {
        if self.ctx.yield_ && self.is_kw(kw::YIELD) {
            return self.parse_yield();
        }
        if self.ctx.gen_params && self.is_kw(kw::YIELD) {
            return self.err("yield expression in formal parameters", self.tok.start);
        }
        let start = self.tok.start;
        let saved = self.pending_cover.take();
        let lhs = self.parse_conditional()?;
        if self.is_bare_arrow(lhs) {
            self.pending_cover = saved;
            return Ok(lhs);
        }
        let Some(op) = assign_op(self.tok.kind) else {
            if self.pending_cover.is_some() && !self.is_pattern_literal(lhs) {
                let (at, msg) = self.pending_cover.unwrap_or((start, "invalid expression"));
                return self.err(msg, at);
            }
            if self.pending_cover.is_none() {
                self.pending_cover = saved;
            }
            return Ok(lhs);
        };
        if op == AssignOp::Assign && self.is_pattern_literal(lhs) {
            self.reinterpret_as_pattern(lhs, false)?;
        } else {
            if let Some((at, msg)) = self.pending_cover {
                return self.err(msg, at);
            }
            self.check_assign_target(op, lhs, start)?;
        }
        self.pending_cover = saved;
        self.next()?;
        let value = self.parse_assign()?;
        Ok(self.node(
            NodeKind::Assign {
                op,
                target: lhs,
                value,
            },
            start,
        ))
    }

    /// Early errors of a non-pattern assignment target. Out of line to keep the frame of
    /// `parse_assign_inner`, which every nesting level passes through, small.
    #[inline(never)]
    fn check_assign_target(&mut self, op: AssignOp, lhs: NodeId, start: u32) -> PResult<()> {
        self.check_simple_target(lhs)?;
        // Annex B's call-expression targets do not extend to logical assignment.
        if matches!(
            op,
            AssignOp::LogicalOr | AssignOp::LogicalAnd | AssignOp::Coalesce
        ) && matches!(self.kind(lhs), NodeKind::Call { .. })
        {
            return self.err("invalid assignment target", start);
        }
        Ok(())
    }

    /// An arrow function that was not parenthesized: nothing may follow it in an operator.
    pub(super) fn is_bare_arrow(&self, id: NodeId) -> bool {
        let n = self.ast.node(id);
        !n.parenthesized
            && matches!(n.kind, NodeKind::Function(f) if f.flags.contains(FnFlags::ARROW))
    }

    fn check_no_pending(&self) -> PResult<()> {
        if let Some((at, msg)) = self.pending_cover {
            return self.err(msg, at);
        }
        Ok(())
    }

    fn parse_yield(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        if self.ctx.gen_params {
            return self.err("yield expression in formal parameters", start);
        }
        self.yield_pos.get_or_insert(start);
        self.next()?;
        let mut delegate = false;
        let mut argument = None;
        if !self.tok.newline_before {
            if self.eat(Tok::Star)? {
                delegate = true;
                argument = Some(self.parse_assign()?);
            } else if !matches!(
                self.tok.kind,
                Tok::RParen
                    | Tok::RBracket
                    | Tok::RBrace
                    | Tok::Comma
                    | Tok::Semi
                    | Tok::Colon
                    | Tok::Eof
                    | Tok::Question
                    | Tok::Arrow
            ) && !self.is_kw(kw::IN)
                && !self.is_kw(kw::OF)
            {
                argument = Some(self.parse_assign()?);
            }
        }
        Ok(self.node(NodeKind::Yield { argument, delegate }, start))
    }

    fn parse_conditional(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        let test = self.parse_binary()?;
        if !self.at(Tok::Question) || self.is_bare_arrow(test) {
            return Ok(test);
        }
        self.check_no_pending()?;
        self.next()?;
        let consequent = self.parse_assign_in()?;
        self.expect(Tok::Colon)?;
        let alternate = self.parse_assign()?;
        Ok(self.node(
            NodeKind::Conditional {
                test,
                consequent,
                alternate,
            },
            start,
        ))
    }

    fn binary_op(&self) -> Option<(BinOp, u8)> {
        use BinaryOp as B;
        let b = |op, p| Some((BinOp::Bin(op), p));
        match self.tok.kind {
            Tok::QuestionQuestion => Some((BinOp::Logic(LogicalOp::Coalesce), 1)),
            Tok::PipePipe => Some((BinOp::Logic(LogicalOp::Or), 1)),
            Tok::AmpAmp => Some((BinOp::Logic(LogicalOp::And), 2)),
            Tok::Pipe => b(B::BitOr, 3),
            Tok::Caret => b(B::BitXor, 4),
            Tok::Amp => b(B::BitAnd, 5),
            Tok::EqEq => b(B::Eq, 6),
            Tok::NotEq => b(B::NotEq, 6),
            Tok::EqEqEq => b(B::StrictEq, 6),
            Tok::NotEqEq => b(B::StrictNotEq, 6),
            Tok::Lt => b(B::Lt, 7),
            Tok::Gt => b(B::Gt, 7),
            Tok::LtEq => b(B::LtEq, 7),
            Tok::GtEq => b(B::GtEq, 7),
            Tok::Ident if self.is_kw(kw::INSTANCEOF) => b(B::Instanceof, 7),
            Tok::Ident if self.is_kw(kw::IN) && !self.no_in => b(B::In, 7),
            Tok::Shl => b(B::Shl, 8),
            Tok::Shr => b(B::Shr, 8),
            Tok::UShr => b(B::UShr, 8),
            Tok::Plus => b(B::Add, 9),
            Tok::Minus => b(B::Sub, 9),
            Tok::Star => b(B::Mul, 10),
            Tok::Slash => b(B::Div, 10),
            Tok::Percent => b(B::Rem, 10),
            Tok::StarStar => b(B::Exp, 11),
            _ => None,
        }
    }

    fn make_binary(
        &mut self,
        op: BinOp,
        left: NodeId,
        right: NodeId,
        start: u32,
    ) -> PResult<NodeId> {
        if matches!(self.kind(right), NodeKind::PrivateName { .. })
            || (matches!(self.kind(left), NodeKind::PrivateName { .. })
                && op != BinOp::Bin(BinaryOp::In))
        {
            return self.err("unexpected private name", start);
        }
        match op {
            BinOp::Bin(op) => Ok(self.node(NodeKind::Binary { op, left, right }, start)),
            BinOp::Logic(op) => {
                let mixes = |p: &Self, id: NodeId| {
                    let n = p.ast.node(id);
                    if n.parenthesized {
                        return false;
                    }
                    match n.kind {
                        NodeKind::Logical { op: inner, .. } => {
                            (op == LogicalOp::Coalesce) != (inner == LogicalOp::Coalesce)
                        }
                        _ => false,
                    }
                };
                if mixes(self, left) || mixes(self, right) {
                    return self.err("cannot mix ?? with || or && without parentheses", start);
                }
                Ok(self.node(NodeKind::Logical { op, left, right }, start))
            }
        }
    }

    /// Binary operators with an explicit operator stack (no recursion per precedence level).
    fn parse_binary(&mut self) -> PResult<NodeId> {
        let base = self.bin_stack.len();
        let mut left_start = self.tok.start;
        let mut left = self.parse_unary()?;
        loop {
            if self.is_bare_arrow(left) {
                if self.bin_stack.len() > base {
                    return self.err("arrow function is not a valid operand", left_start);
                }
                break;
            }
            let Some((op, prec)) = self.binary_op() else {
                break;
            };
            self.check_no_pending()?;
            if op == BinOp::Bin(BinaryOp::Exp) {
                let n = self.ast.node(left);
                if !n.parenthesized
                    && matches!(n.kind, NodeKind::Unary { .. } | NodeKind::Await { .. })
                {
                    return self.err(
                        "unary operator before ** must be parenthesized",
                        n.span.start,
                    );
                }
            }
            let right_assoc = op == BinOp::Bin(BinaryOp::Exp);
            while self.bin_stack.len() > base {
                let Some(&(l, lop, lprec, lstart)) = self.bin_stack.last() else {
                    break;
                };
                if lprec > prec || (lprec == prec && !right_assoc) {
                    self.bin_stack.pop();
                    left = self.make_binary(lop, l, left, lstart)?;
                    left_start = lstart;
                } else {
                    break;
                }
            }
            self.bin_stack.push((left, op, prec, left_start));
            self.next()?;
            left_start = self.tok.start;
            left = self.parse_unary()?;
        }
        if self.bin_stack.len() > base {
            self.check_no_pending()?;
        }
        while self.bin_stack.len() > base {
            let Some((l, lop, _, lstart)) = self.bin_stack.pop() else {
                break;
            };
            left = self.make_binary(lop, l, left, lstart)?;
        }
        Ok(left)
    }

    /// A binary operand starting with a private name: `#x` directly before `in`. Kept out of
    /// line: the parser's recursion runs through `parse_unary`, whose frame should not grow.
    #[inline(never)]
    fn private_in_operand(&mut self) -> PResult<NodeId> {
        let t = self.tok;
        let p = self.peek()?;
        if p.kind == Tok::Ident && p.name() == kw::IN && !self.no_in {
            self.next()?;
            self.note_private_ref(t.name(), t.start)?;
            return Ok(self.node(NodeKind::PrivateName { name: t.name() }, t.start));
        }
        self.unexpected()
    }

    /// Whether `id` is `a.#x` (possibly in an optional chain).
    fn is_private_member(&self, id: NodeId) -> bool {
        let id = match self.kind(id) {
            NodeKind::Chain { expression } => expression,
            _ => id,
        };
        matches!(self.kind(id), NodeKind::Member { property, computed: false, .. }
            if matches!(self.kind(property), NodeKind::PrivateName { .. }))
    }

    /// Prefix operators collected in a loop, then applied innermost first.
    fn parse_unary(&mut self) -> PResult<NodeId> {
        // Only `parse_binary` calls this, so a private name here is a binary operand.
        if self.at(Tok::PrivateName) {
            return self.private_in_operand();
        }
        let base = self.unary_stack.len();
        loop {
            let start = self.tok.start;
            let p = match self.tok.kind {
                Tok::Bang => Prefix::Unary(UnaryOp::Not),
                Tok::Tilde => Prefix::Unary(UnaryOp::BitNot),
                Tok::Plus => Prefix::Unary(UnaryOp::Plus),
                Tok::Minus => Prefix::Unary(UnaryOp::Minus),
                Tok::PlusPlus => Prefix::Update(UpdateOp::Increment),
                Tok::MinusMinus => Prefix::Update(UpdateOp::Decrement),
                Tok::Ident if self.is_kw(kw::TYPEOF) => Prefix::Unary(UnaryOp::Typeof),
                Tok::Ident if self.is_kw(kw::VOID) => Prefix::Unary(UnaryOp::Void),
                Tok::Ident if self.is_kw(kw::DELETE) => Prefix::Unary(UnaryOp::Delete),
                Tok::Ident
                    if self.is_kw(kw::AWAIT) && (self.ctx.await_ || self.ctx.async_params) =>
                {
                    if self.ctx.async_params {
                        return self.err("await expression in formal parameters", start);
                    }
                    self.await_pos.get_or_insert(start);
                    Prefix::Await
                }
                _ => break,
            };
            self.unary_stack.push((p, start));
            self.next()?;
        }
        let mut operand = self.parse_postfix()?;
        while self.unary_stack.len() > base {
            let Some((p, start)) = self.unary_stack.pop() else {
                break;
            };
            if self.is_bare_arrow(operand) {
                return self.err("arrow function is not a valid operand", start);
            }
            self.check_no_pending()?;
            operand = match p {
                Prefix::Update(op) => {
                    self.check_simple_target(operand)?;
                    self.node(
                        NodeKind::Update {
                            op,
                            prefix: true,
                            argument: operand,
                        },
                        start,
                    )
                }
                Prefix::Await => self.node(NodeKind::Await { argument: operand }, start),
                Prefix::Unary(op) => {
                    if op == UnaryOp::Delete
                        && self.ctx.strict
                        && matches!(self.kind(operand), NodeKind::Identifier { .. })
                    {
                        return self
                            .err("delete of an unqualified identifier in strict mode", start);
                    }
                    if op == UnaryOp::Delete && self.is_private_member(operand) {
                        return self.err("private fields cannot be deleted", start);
                    }
                    self.node(
                        NodeKind::Unary {
                            op,
                            argument: operand,
                        },
                        start,
                    )
                }
            };
        }
        Ok(operand)
    }

    fn parse_postfix(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        let e = self.parse_lhs()?;
        if (self.at(Tok::PlusPlus) || self.at(Tok::MinusMinus))
            && !self.tok.newline_before
            && !self.is_bare_arrow(e)
        {
            self.check_no_pending()?;
            self.check_simple_target(e)?;
            let op = if self.at(Tok::PlusPlus) {
                UpdateOp::Increment
            } else {
                UpdateOp::Decrement
            };
            self.next()?;
            return Ok(self.node(
                NodeKind::Update {
                    op,
                    prefix: false,
                    argument: e,
                },
                start,
            ));
        }
        Ok(e)
    }

    /// `LeftHandSideExpression`: `new`, calls, member accesses, optional chains.
    pub(super) fn parse_lhs(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        let e = if self.is_kw(kw::NEW) {
            self.parse_new()?
        } else if self.is_kw(kw::SUPER) {
            self.parse_super(true)?
        } else if self.is_kw(kw::IMPORT) {
            self.parse_import_expr()?
        } else {
            self.parse_primary()?
        };
        self.parse_call_tail(e, start, true)
    }

    fn parse_call_tail(&mut self, mut e: NodeId, start: u32, allow_call: bool) -> PResult<NodeId> {
        let mut in_chain = false;
        loop {
            if self.is_bare_arrow(e) {
                break;
            }
            e = match self.tok.kind {
                Tok::Dot => self.tail_dot(e, start)?,
                Tok::LBracket => self.tail_index(e, start, false)?,
                Tok::Template => {
                    if in_chain {
                        return self.err("tagged template in optional chain", self.tok.start);
                    }
                    self.tail_tagged(e, start)?
                }
                Tok::LParen if allow_call => self.tail_call(e, start, false)?,
                Tok::QuestionDot => {
                    if !allow_call {
                        return self.err("optional chain in new expression", self.tok.start);
                    }
                    in_chain = true;
                    self.tail_optional(e, start)?
                }
                _ => break,
            };
        }
        if in_chain {
            e = self.node(NodeKind::Chain { expression: e }, start);
        }
        Ok(e)
    }

    #[inline(never)]
    fn tail_dot(&mut self, object: NodeId, start: u32) -> PResult<NodeId> {
        self.check_no_pending()?;
        self.next()?;
        if self.at(Tok::PrivateName) && matches!(self.kind(object), NodeKind::Super) {
            return self.err("unexpected private name after super", self.tok.start);
        }
        let property = self.parse_member_name()?;
        Ok(self.node(
            NodeKind::Member {
                object,
                property,
                computed: false,
                optional: false,
            },
            start,
        ))
    }

    #[inline(never)]
    fn tail_index(&mut self, object: NodeId, start: u32, optional: bool) -> PResult<NodeId> {
        self.check_no_pending()?;
        self.next()?;
        let property = self.parse_expression_in()?;
        self.expect(Tok::RBracket)?;
        Ok(self.node(
            NodeKind::Member {
                object,
                property,
                computed: true,
                optional,
            },
            start,
        ))
    }

    #[inline(never)]
    fn tail_tagged(&mut self, tag: NodeId, start: u32) -> PResult<NodeId> {
        self.check_no_pending()?;
        let quasi = self.parse_template(true)?;
        Ok(self.node(NodeKind::TaggedTemplate { tag, quasi }, start))
    }

    #[inline(never)]
    fn tail_call(&mut self, callee: NodeId, start: u32, optional: bool) -> PResult<NodeId> {
        self.check_no_pending()?;
        let saved = self.pending_cover.take();
        let (arguments, _) = self.parse_arguments()?;
        self.check_no_pending()?;
        self.pending_cover = saved;
        Ok(self.node(
            NodeKind::Call {
                callee,
                arguments,
                optional,
            },
            start,
        ))
    }

    #[inline(never)]
    fn tail_optional(&mut self, object: NodeId, start: u32) -> PResult<NodeId> {
        self.check_no_pending()?;
        self.next()?;
        match self.tok.kind {
            Tok::LParen => self.tail_call(object, start, true),
            Tok::LBracket => {
                // `?.[`: the `[` is still current.
                self.tail_index(object, start, true)
            }
            Tok::Template => self.err("tagged template in optional chain", self.tok.start),
            _ => {
                let property = self.parse_member_name()?;
                Ok(self.node(
                    NodeKind::Member {
                        object,
                        property,
                        computed: false,
                        optional: true,
                    },
                    start,
                ))
            }
        }
    }

    fn parse_member_name(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        if self.at(Tok::PrivateName) {
            let name = self.tok.name();
            self.note_private_ref(name, start)?;
            self.next()?;
            return Ok(self.node(NodeKind::PrivateName { name }, start));
        }
        let name = self.parse_ident_name()?;
        Ok(self.node(NodeKind::Identifier { name }, start))
    }

    /// `( args )`; returns the list and whether a comma followed a final spread.
    pub(super) fn parse_arguments(&mut self) -> PResult<(ListId, bool)> {
        self.expect(Tok::LParen)?;
        let saved_in = self.no_in;
        self.no_in = false;
        let mark = self.scratch.len();
        let mut comma_after_spread = false;
        while !self.at(Tok::RParen) {
            let start = self.tok.start;
            let spread = self.eat(Tok::Ellipsis)?;
            let mut arg = self.parse_assign_cover()?;
            if spread {
                arg = self.node(NodeKind::Spread { argument: arg }, start);
            }
            self.scratch.push(arg);
            if !self.eat(Tok::Comma)? {
                break;
            }
            comma_after_spread = spread;
        }
        self.expect(Tok::RParen)?;
        self.no_in = saved_in;
        Ok((self.list_from(mark), comma_after_spread))
    }

    fn parse_new(&mut self) -> PResult<NodeId> {
        self.enter()?;
        let r = self.parse_new_inner();
        self.leave();
        r
    }

    fn parse_new_inner(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        if self.at(Tok::Dot) {
            self.next()?;
            if !self.is_kw(kw::TARGET) {
                return self.unexpected();
            }
            if !self.ctx.new_target {
                return self.err("new.target outside a function", start);
            }
            self.next()?;
            return Ok(self.node(
                NodeKind::MetaProperty {
                    meta: MetaKind::NewTarget,
                },
                start,
            ));
        }
        let callee_start = self.tok.start;
        let callee = if self.is_kw(kw::NEW) {
            self.parse_new()?
        } else if self.is_kw(kw::SUPER) {
            self.parse_super(false)?
        } else if self.is_kw(kw::IMPORT) {
            let p = self.peek()?;
            if p.kind == Tok::LParen {
                return self.err("cannot use new with import()", self.tok.start);
            }
            self.parse_import_expr()?
        } else {
            self.parse_primary()?
        };
        if self.is_bare_arrow(callee) {
            return self.err("arrow function is not a valid constructor", callee_start);
        }
        let callee = self.parse_call_tail(callee, callee_start, false)?;
        let arguments = if self.at(Tok::LParen) {
            let saved = self.pending_cover.take();
            let (a, _) = self.parse_arguments()?;
            self.check_no_pending()?;
            self.pending_cover = saved;
            a
        } else {
            ListId::default()
        };
        Ok(self.node(NodeKind::New { callee, arguments }, start))
    }

    fn parse_super(&mut self, allow_call: bool) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        match self.tok.kind {
            Tok::LParen if allow_call => {
                if !self.ctx.super_call {
                    return self.err("super() is only valid in derived class constructors", start);
                }
            }
            Tok::Dot | Tok::LBracket => {
                if !self.ctx.super_prop {
                    return self.err("super property access outside a method", start);
                }
            }
            _ => return self.err("unexpected super", start),
        }
        Ok(self.node(NodeKind::Super, start))
    }

    fn parse_import_expr(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        if self.at(Tok::Dot) {
            self.next()?;
            if !self.is_kw(kw::META) {
                return self.unexpected();
            }
            if !self.module {
                return self.err("import.meta is only valid in modules", start);
            }
            self.next()?;
            return Ok(self.node(
                NodeKind::MetaProperty {
                    meta: MetaKind::ImportMeta,
                },
                start,
            ));
        }
        if !self.at(Tok::LParen) {
            return self.unexpected();
        }
        self.next()?;
        let source = self.parse_assign_in()?;
        self.expect(Tok::RParen)?;
        Ok(self.node(NodeKind::ImportCall { source }, start))
    }

    // ----- primary -----

    fn parse_primary(&mut self) -> PResult<NodeId> {
        match self.tok.kind {
            Tok::Ident => self.primary_ident(),
            Tok::Number | Tok::String | Tok::BigInt | Tok::Slash | Tok::SlashEq => {
                self.primary_literal()
            }
            Tok::Template => self.parse_template(false),
            Tok::LParen => self.parse_paren(),
            Tok::LBracket => self.parse_array_literal(),
            Tok::LBrace => self.parse_object_literal(),
            _ => self.unexpected(),
        }
    }

    #[inline(never)]
    fn primary_literal(&mut self) -> PResult<NodeId> {
        let t = self.tok;
        let start = t.start;
        match t.kind {
            Tok::Number => {
                self.check_literal(&t)?;
                self.next()?;
                Ok(self.node(NodeKind::Number(t.num), start))
            }
            Tok::String => {
                self.check_literal(&t)?;
                self.next()?;
                Ok(self.node(NodeKind::String(StrId(t.value)), start))
            }
            Tok::BigInt => {
                self.next()?;
                Ok(self.node(NodeKind::BigInt(t.name()), start))
            }
            _ => {
                self.rescan_regex()?;
                let r = self.tok;
                self.check_regexp(r.name(), r.aux as u8, start)?;
                self.next()?;
                Ok(self.node(
                    NodeKind::RegExp {
                        pattern: r.name(),
                        flags: RegExpFlags(r.aux as u8),
                    },
                    start,
                ))
            }
        }
    }

    /// Early errors of a regular expression literal (pattern grammar).
    #[inline(never)]
    fn check_regexp(&mut self, pattern: crate::ast::Name, flags: u8, at: u32) -> PResult<()> {
        let p: Vec<u16> = self.lx.names.get(pattern).encode_utf16().collect();
        let f = crate::regexp::Flags {
            global: flags & RegExpFlags::GLOBAL != 0,
            ignore_case: flags & RegExpFlags::IGNORE_CASE != 0,
            multiline: flags & RegExpFlags::MULTILINE != 0,
            dot_all: flags & RegExpFlags::DOT_ALL != 0,
            unicode: flags & RegExpFlags::UNICODE != 0,
            sticky: flags & RegExpFlags::STICKY != 0,
            has_indices: flags & RegExpFlags::HAS_INDICES != 0,
        };
        match crate::regexp::Regex::check(&p, f) {
            Ok(()) => Ok(()),
            Err(_) => self.err("invalid regular expression", at),
        }
    }

    #[inline(never)]
    fn primary_ident(&mut self) -> PResult<NodeId> {
        let t = self.tok;
        let start = t.start;
        if !t.has(F_ESCAPED) {
            let n = t.name();
            if n == kw::THIS || n == kw::NULL || n == kw::TRUE || n == kw::FALSE {
                self.next()?;
                let kind = if n == kw::THIS {
                    NodeKind::This
                } else if n == kw::NULL {
                    NodeKind::Null
                } else {
                    NodeKind::Bool(n == kw::TRUE)
                };
                return Ok(self.node(kind, start));
            }
            if n == kw::FUNCTION {
                return self.parse_function_expr(start, false);
            }
            if n == kw::CLASS {
                return self.parse_class(start, false, false);
            }
            if n == kw::ASYNC {
                let p = self.peek()?;
                if !p.newline_before {
                    if Self::tok_is_kw(&p, kw::FUNCTION) {
                        self.next()?;
                        return self.parse_function_expr(start, true);
                    }
                    if p.kind == Tok::Ident {
                        return self.parse_async_arrow_ident(start);
                    }
                    if p.kind == Tok::LParen {
                        return self.parse_async_call_or_arrow(start);
                    }
                }
            }
        }
        let p = self.peek()?;
        if p.kind == Tok::Arrow && !p.newline_before {
            let param = self.parse_binding_ident()?;
            let params = self.ast.push_list(&[param]);
            return self.parse_arrow_rest(start, params, false, true);
        }
        self.parse_ident_ref()
    }

    pub(super) fn parse_template(&mut self, tagged: bool) -> PResult<NodeId> {
        let start = self.tok.start;
        let mut quasis = Vec::new();
        let mut exprs = Vec::new();
        loop {
            let t = self.tok;
            if t.kind != Tok::Template {
                return self.unexpected();
            }
            if !tagged && t.has(F_INVALID_ESCAPE) {
                return self.err("invalid escape sequence in template literal", t.start);
            }
            let cooked = if t.has(F_INVALID_ESCAPE) {
                None
            } else {
                Some(StrId(t.aux))
            };
            let tail = t.has(F_TAIL);
            self.next()?;
            let q = self.node(
                NodeKind::TemplateElement {
                    cooked,
                    raw: t.name(),
                    tail,
                },
                t.start,
            );
            quasis.push(q);
            if tail {
                break;
            }
            self.enter()?;
            let e = self.parse_expression_in()?;
            self.leave();
            exprs.push(e);
            if !self.at(Tok::RBrace) {
                return self.unexpected();
            }
            self.rescan_template()?;
        }
        let quasis = self.ast.push_list(&quasis);
        let expressions = self.ast.push_list(&exprs);
        Ok(self.node(
            NodeKind::Template {
                quasis,
                expressions,
            },
            start,
        ))
    }

    fn parse_array_literal(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let saved_in = self.no_in;
        self.no_in = false;
        let mark = self.scratch.len();
        let mut trailing_after_spread = false;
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
                _ => {}
            }
            let s = self.tok.start;
            let spread = self.eat(Tok::Ellipsis)?;
            let mut el = self.parse_assign_cover()?;
            if spread {
                el = self.node(NodeKind::Spread { argument: el }, s);
            }
            self.scratch.push(el);
            if self.at(Tok::RBracket) {
                break;
            }
            self.expect(Tok::Comma)?;
            if spread {
                trailing_after_spread = true;
            }
        }
        self.expect(Tok::RBracket)?;
        self.no_in = saved_in;
        let elements = self.list_from(mark);
        let id = self.node(NodeKind::Array { elements }, start);
        self.ast.node_mut(id).trailing_comma_after_rest = trailing_after_spread;
        Ok(id)
    }

    fn parse_object_literal(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let saved_in = self.no_in;
        self.no_in = false;
        let mark = self.scratch.len();
        let mut proto_seen = false;
        let mut trailing_after_spread = false;
        loop {
            if self.at(Tok::RBrace) {
                break;
            }
            let (p, spread) = self.parse_object_member(&mut proto_seen)?;
            self.scratch.push(p);
            if self.at(Tok::RBrace) {
                break;
            }
            self.expect(Tok::Comma)?;
            if spread {
                trailing_after_spread = true;
            }
        }
        self.expect(Tok::RBrace)?;
        self.no_in = saved_in;
        let properties = self.list_from(mark);
        let id = self.node(NodeKind::Object { properties }, start);
        self.ast.node_mut(id).trailing_comma_after_rest = trailing_after_spread;
        Ok(id)
    }

    /// Is the token after a `get`/`set`/`async`/`static` prefix the start of a property name
    /// (so the prefix is a modifier, not the name itself)?
    pub(super) fn modifier_applies(&mut self) -> PResult<bool> {
        let p = self.peek()?;
        Ok(matches!(
            p.kind,
            Tok::Ident | Tok::String | Tok::Number | Tok::BigInt | Tok::LBracket | Tok::Star
        ))
    }

    fn parse_object_member(&mut self, proto_seen: &mut bool) -> PResult<(NodeId, bool)> {
        let start = self.tok.start;
        if self.eat(Tok::Ellipsis)? {
            let argument = self.parse_assign_cover()?;
            return Ok((self.node(NodeKind::Spread { argument }, start), true));
        }
        let mut is_async = false;
        let mut is_gen = false;
        let mut kind = PropKind::Init;
        if self.is_kw(kw::ASYNC) && self.modifier_applies()? && !self.peek()?.newline_before {
            is_async = true;
            self.next()?;
        }
        if self.at(Tok::Star) {
            is_gen = true;
            self.next()?;
        }
        if !is_async && !is_gen && (self.is_kw(kw::GET) || self.is_kw(kw::SET)) {
            let p = self.peek()?;
            if matches!(
                p.kind,
                Tok::Ident | Tok::String | Tok::Number | Tok::BigInt | Tok::LBracket
            ) {
                kind = if self.is_kw(kw::GET) {
                    PropKind::Get
                } else {
                    PropKind::Set
                };
                self.next()?;
            }
        }
        let key_tok = self.tok;
        let (key, computed, static_name) = self.parse_property_name()?;
        if is_async || is_gen || kind != PropKind::Init || self.at(Tok::LParen) {
            let mut flags: u16 = 0;
            if is_async {
                flags |= FnFlags::ASYNC;
            }
            if is_gen {
                flags |= FnFlags::GENERATOR;
            }
            let value = self.parse_method(start, flags, kind_to_accessor(kind), false)?;
            return Ok((
                self.node(
                    NodeKind::Property {
                        key,
                        value,
                        kind,
                        method: kind == PropKind::Init,
                        shorthand: false,
                        computed,
                    },
                    start,
                ),
                false,
            ));
        }
        if self.eat(Tok::Colon)? {
            let value = self.parse_assign_cover()?;
            if !computed && static_name == Some(kw::PROTO) {
                if *proto_seen {
                    self.pending_cover
                        .get_or_insert((key_tok.start, "duplicate __proto__ property"));
                }
                *proto_seen = true;
            }
            return Ok((
                self.node(
                    NodeKind::Property {
                        key,
                        value,
                        kind,
                        method: false,
                        shorthand: false,
                        computed,
                    },
                    start,
                ),
                false,
            ));
        }
        // Shorthand.
        if computed || key_tok.kind != Tok::Ident {
            return self.unexpected();
        }
        self.check_ident_ref(key_tok.name(), key_tok.start)?;
        let mut value = self.node(
            NodeKind::Identifier {
                name: key_tok.name(),
            },
            start,
        );
        if self.at(Tok::Eq) {
            self.pending_cover
                .get_or_insert((self.tok.start, "invalid shorthand property initializer"));
            self.next()?;
            let default = self.parse_assign_in()?;
            value = self.node(
                NodeKind::Assign {
                    op: AssignOp::Assign,
                    target: value,
                    value: default,
                },
                start,
            );
        }
        Ok((
            self.node(
                NodeKind::Property {
                    key,
                    value,
                    kind,
                    method: false,
                    shorthand: true,
                    computed: false,
                },
                start,
            ),
            false,
        ))
    }

    /// `PropertyName`: returns the key node, whether it is computed, and its name when it is
    /// an identifier or a string whose value is a valid name (for `__proto__`/`constructor`).
    pub(super) fn parse_property_name(
        &mut self,
    ) -> PResult<(NodeId, bool, Option<crate::ast::Name>)> {
        let t = self.tok;
        let start = t.start;
        match t.kind {
            Tok::Ident => {
                self.next()?;
                Ok((
                    self.node(NodeKind::Identifier { name: t.name() }, start),
                    false,
                    Some(t.name()),
                ))
            }
            Tok::String => {
                self.check_literal(&t)?;
                self.next()?;
                let id = StrId(t.value);
                let name = String::from_utf16(self.lx.strings.get(id))
                    .ok()
                    .map(|s| self.lx.names.intern(&s));
                Ok((self.node(NodeKind::String(id), start), false, name))
            }
            Tok::Number => {
                self.check_literal(&t)?;
                self.next()?;
                Ok((self.node(NodeKind::Number(t.num), start), false, None))
            }
            Tok::BigInt => {
                self.next()?;
                Ok((self.node(NodeKind::BigInt(t.name()), start), false, None))
            }
            Tok::LBracket => {
                self.next()?;
                let e = self.parse_assign_in()?;
                self.expect(Tok::RBracket)?;
                Ok((e, true, None))
            }
            _ => self.unexpected(),
        }
    }

    // ----- parentheses and arrows -----

    fn parse_paren(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let saved_in = self.no_in;
        self.no_in = false;
        let saved_pending = self.pending_cover.take();
        let saved_yield = self.yield_pos.take();
        let saved_await = self.await_pos.take();
        let saved_await_ident = self.await_ident_pos.take();
        let mark = self.scratch.len();
        let mut trailing_comma = None;
        let mut rest = None;
        let mut first_start = None;
        loop {
            if self.at(Tok::RParen) {
                break;
            }
            first_start.get_or_insert(self.tok.start);
            if self.at(Tok::Ellipsis) {
                let s = self.tok.start;
                self.next()?;
                let argument = self.parse_binding_target()?;
                rest = Some(self.node(NodeKind::Rest { argument }, s));
                if !self.at(Tok::RParen) {
                    return self.err("rest parameter must be last", self.tok.start);
                }
                break;
            }
            let e = self.parse_assign_cover()?;
            self.scratch.push(e);
            if self.at(Tok::Comma) {
                let c = self.tok.start;
                self.next()?;
                if self.at(Tok::RParen) {
                    trailing_comma = Some(c);
                    break;
                }
            } else {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        self.no_in = saved_in;
        if self.at(Tok::Arrow) && !self.tok.newline_before {
            if let Some(at) = self.yield_pos.or(self.await_pos) {
                return self.err("yield or await expression in arrow parameters", at);
            }
            let items: Vec<NodeId> = self.scratch.get(mark..).unwrap_or(&[]).to_vec();
            let mut simple = rest.is_none();
            for &item in &items {
                if !matches!(self.kind(item), NodeKind::Identifier { .. }) {
                    simple = false;
                }
                self.reinterpret_as_pattern(item, true)?;
            }
            if let Some(r) = rest {
                self.scratch.push(r);
            }
            let params = self.list_from(mark);
            self.pending_cover = saved_pending;
            self.yield_pos = saved_yield;
            self.await_pos = saved_await;
            // An `await` name in these parameters is still an error if they sit inside the
            // parameters of an enclosing async arrow.
            self.await_ident_pos = saved_await_ident.or(self.await_ident_pos);
            return self.parse_arrow_rest(start, params, false, simple);
        }
        if let Some(r) = rest {
            return self.err("unexpected rest element", self.ast.node(r).span.start);
        }
        if let Some(c) = trailing_comma {
            return self.err("unexpected trailing comma", c);
        }
        let Some(first_start) = first_start else {
            return self.err("empty parentheses", start);
        };
        if let Some((at, msg)) = self.pending_cover {
            return self.err(msg, at);
        }
        self.pending_cover = saved_pending;
        self.yield_pos = saved_yield.or(self.yield_pos);
        self.await_pos = saved_await.or(self.await_pos);
        self.await_ident_pos = saved_await_ident.or(self.await_ident_pos);
        let e = if self.scratch.len() - mark == 1 {
            let e = self.scratch[mark];
            self.scratch.truncate(mark);
            e
        } else {
            let expressions = self.list_from(mark);
            self.node(NodeKind::Sequence { expressions }, first_start)
        };
        let n = self.ast.node_mut(e);
        n.parenthesized = true;
        Ok(e)
    }

    fn parse_async_arrow_ident(&mut self, start: u32) -> PResult<NodeId> {
        // `async x => ...`
        self.next()?;
        let t = self.tok;
        self.check_binding(t.name(), t.start)?;
        if t.name() == kw::AWAIT {
            return self.err("await is not a valid parameter name here", t.start);
        }
        self.next()?;
        let param = self.node(NodeKind::Identifier { name: t.name() }, t.start);
        if !self.at(Tok::Arrow) || self.tok.newline_before {
            return self.unexpected();
        }
        let params = self.ast.push_list(&[param]);
        self.parse_arrow_rest(start, params, true, true)
    }

    fn parse_async_call_or_arrow(&mut self, start: u32) -> PResult<NodeId> {
        let async_tok = self.tok;
        self.check_ident_ref(async_tok.name(), async_tok.start)?;
        self.next()?;
        let callee = self.node(
            NodeKind::Identifier {
                name: async_tok.name(),
            },
            start,
        );
        let saved_pending = self.pending_cover.take();
        let saved_yield = self.yield_pos.take();
        let saved_await = self.await_pos.take();
        let saved_await_ident = self.await_ident_pos.take();
        let (arguments, comma_after_spread) = self.parse_arguments()?;
        if self.at(Tok::Arrow) && !self.tok.newline_before {
            if let Some(at) = self.yield_pos.or(self.await_pos).or(self.await_ident_pos) {
                return self.err("yield or await in async arrow parameters", at);
            }
            let items: Vec<NodeId> = self.ast.list(arguments).to_vec();
            let n = items.len();
            let mut simple = true;
            for (i, &item) in items.iter().enumerate() {
                match self.kind(item) {
                    NodeKind::Spread { argument } => {
                        if i + 1 != n || comma_after_spread {
                            return self.err(
                                "rest parameter must be last",
                                self.ast.node(item).span.start,
                            );
                        }
                        simple = false;
                        self.reinterpret_as_pattern(argument, true)?;
                        if matches!(self.kind(argument), NodeKind::AssignPattern { .. }) {
                            return self.err(
                                "rest parameter may not have a default",
                                self.ast.node(argument).span.start,
                            );
                        }
                        *self.ast.kind_mut(item) = NodeKind::Rest { argument };
                    }
                    k => {
                        if !matches!(k, NodeKind::Identifier { .. }) {
                            simple = false;
                        }
                        self.reinterpret_as_pattern(item, true)?;
                    }
                }
            }
            self.pending_cover = saved_pending;
            self.yield_pos = saved_yield;
            self.await_pos = saved_await;
            self.await_ident_pos = saved_await_ident;
            return self.parse_arrow_rest(start, arguments, true, simple);
        }
        if let Some((at, msg)) = self.pending_cover {
            return self.err(msg, at);
        }
        self.pending_cover = saved_pending;
        self.yield_pos = saved_yield.or(self.yield_pos);
        self.await_pos = saved_await.or(self.await_pos);
        self.await_ident_pos = saved_await_ident.or(self.await_ident_pos);
        Ok(self.node(
            NodeKind::Call {
                callee,
                arguments,
                optional: false,
            },
            start,
        ))
    }
}

fn kind_to_accessor(kind: PropKind) -> u8 {
    match kind {
        PropKind::Init => 0,
        PropKind::Get => 1,
        PropKind::Set => 2,
    }
}
