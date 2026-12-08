//! Register bytecode (phase-4 design §5.1): a fixed-size [`Op`] enum in a `Vec`, a constant
//! pool, nested function templates and an exception handler table per [`Code`].

use std::rc::Rc;

use super::value::{CodeRef, StrRef, Value};

/// A register index inside a frame.
pub(crate) type Reg = u16;

/// `u32` index meaning "none".
pub(crate) const NONE: u32 = u32::MAX;

/// Binary operators.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Exp,
    Shl,
    Shr,
    UShr,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    InstanceOf,
}

/// Unary operators.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnOp {
    Neg,
    ToNumber,
    Not,
    BitNot,
    Typeof,
    ToNumeric,
    Inc,
    Dec,
    ToPropertyKey,
    ToString,
    RequireObjectCoercible,
}

/// Error constructors `ThrowError` can name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ErrKind {
    Reference,
    Syntax,
}

/// One instruction.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Op {
    Const {
        dst: Reg,
        idx: u32,
    },
    Undef {
        dst: Reg,
    },
    Null {
        dst: Reg,
    },
    Bool {
        dst: Reg,
        v: bool,
    },
    Empty {
        dst: Reg,
    },
    Int {
        dst: Reg,
        v: i32,
    },
    Mov {
        dst: Reg,
        src: Reg,
    },
    This {
        dst: Reg,
    },
    SetThis {
        src: Reg,
    },
    NewTarget {
        dst: Reg,
    },
    Callee {
        dst: Reg,
    },

    PushEnv {
        slots: u16,
        desc: u32,
    },
    PopEnv,
    CopyEnv,
    PushWith {
        obj: Reg,
    },
    GetEnv {
        dst: Reg,
        hops: u16,
        slot: u16,
    },
    GetEnvChecked {
        dst: Reg,
        hops: u16,
        slot: u16,
        name: u32,
    },
    /// Read an import binding: the slot holds an import cell (or a namespace object).
    GetImport {
        dst: Reg,
        hops: u16,
        slot: u16,
        name: u32,
    },
    /// `import(src)`.
    ImportCall {
        dst: Reg,
        src: Reg,
    },
    /// `import.meta`.
    ImportMeta {
        dst: Reg,
    },
    SetEnv {
        src: Reg,
        hops: u16,
        slot: u16,
    },
    SetEnvChecked {
        src: Reg,
        hops: u16,
        slot: u16,
        name: u32,
    },
    CheckTdz {
        reg: Reg,
        name: u32,
    },
    ThrowConst {
        name: u32,
    },

    GetGlobal {
        dst: Reg,
        name: u32,
    },
    TypeofGlobal {
        dst: Reg,
        name: u32,
    },
    SetGlobal {
        src: Reg,
        name: u32,
        strict: bool,
    },
    /// Global declaration instantiation: `kind` 0 = var, 1 = function (value in `src`),
    /// 2 = let, 3 = const/class.
    DeclareGlobal {
        src: Reg,
        name: u32,
        kind: u8,
    },
    InitGlobalLex {
        src: Reg,
        name: u32,
    },
    GetName {
        dst: Reg,
        name: u32,
    },
    TypeofName {
        dst: Reg,
        name: u32,
    },
    SetName {
        src: Reg,
        name: u32,
        strict: bool,
    },
    /// Like `SetName` but initialises (sloppy eval `var`, function declarations in eval code).
    DeclareName {
        src: Reg,
        name: u32,
        kind: u8,
    },
    DeleteName {
        dst: Reg,
        name: u32,
    },
    /// `this` value for a call of an identifier reference (the `with` object or undefined).
    NameThis {
        dst: Reg,
        name: u32,
    },

    GetProp {
        dst: Reg,
        obj: Reg,
        name: u32,
    },
    SetProp {
        obj: Reg,
        name: u32,
        src: Reg,
        strict: bool,
    },
    GetElem {
        dst: Reg,
        obj: Reg,
        key: Reg,
    },
    SetElem {
        obj: Reg,
        key: Reg,
        src: Reg,
        strict: bool,
    },
    DelElem {
        dst: Reg,
        obj: Reg,
        key: Reg,
        strict: bool,
    },
    GetSuper {
        dst: Reg,
        key: Reg,
        this: Reg,
    },
    SetSuper {
        key: Reg,
        src: Reg,
        this: Reg,
    },
    DefineData {
        obj: Reg,
        key: Reg,
        src: Reg,
    },
    DefineAccessor {
        obj: Reg,
        key: Reg,
        src: Reg,
        setter: bool,
        enumerable: bool,
    },
    DefineMethod {
        obj: Reg,
        key: Reg,
        src: Reg,
        enumerable: bool,
    },
    SetFnName {
        func: Reg,
        key: Reg,
        prefix: u8,
    },
    SetProtoLit {
        obj: Reg,
        src: Reg,
    },
    CopyProps {
        dst: Reg,
        src: Reg,
    },
    CopyPropsExcept {
        dst: Reg,
        src: Reg,
        keys: Reg,
        count: u16,
    },

    Bin {
        op: BinOp,
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    Un {
        op: UnOp,
        dst: Reg,
        src: Reg,
    },

    Jmp {
        to: u32,
    },
    JmpTrue {
        cond: Reg,
        to: u32,
    },
    JmpFalse {
        cond: Reg,
        to: u32,
    },
    JmpNullish {
        src: Reg,
        to: u32,
    },
    JmpNotNullish {
        src: Reg,
        to: u32,
    },
    JmpNotUndef {
        src: Reg,
        to: u32,
    },

    Call {
        dst: Reg,
        callee: Reg,
        this: Reg,
        args: Reg,
        argc: u16,
    },
    CallSpread {
        dst: Reg,
        callee: Reg,
        this: Reg,
        arr: Reg,
    },
    CallEval {
        dst: Reg,
        callee: Reg,
        args: Reg,
        argc: u16,
    },
    New {
        dst: Reg,
        callee: Reg,
        args: Reg,
        argc: u16,
    },
    NewSpread {
        dst: Reg,
        callee: Reg,
        arr: Reg,
    },
    SuperCall {
        dst: Reg,
        args: Reg,
        argc: u16,
    },
    SuperCallSpread {
        dst: Reg,
        arr: Reg,
    },
    Ret {
        src: Reg,
    },
    Throw {
        src: Reg,
    },
    ThrowError {
        kind: ErrKind,
        msg: u32,
    },

    NewObject {
        dst: Reg,
    },
    NewArray {
        dst: Reg,
    },
    ArrPush {
        arr: Reg,
        src: Reg,
    },
    ArrHole {
        arr: Reg,
    },
    ArrSpread {
        arr: Reg,
        src: Reg,
    },
    Closure {
        dst: Reg,
        idx: u32,
    },
    /// A fresh private name (a private symbol described by constant `name`, `#x`).
    NewPrivateName {
        dst: Reg,
        name: u32,
    },
    /// `obj.#x` where `key` holds the private name.
    PrivateGet {
        dst: Reg,
        obj: Reg,
        key: Reg,
    },
    /// `obj.#x = src`.
    PrivateSet {
        obj: Reg,
        key: Reg,
        src: Reg,
    },
    /// `#x in obj`.
    PrivateIn {
        dst: Reg,
        key: Reg,
        obj: Reg,
    },
    /// Defines a class field on `obj`: `CreateDataPropertyOrThrow`, or `PrivateFieldAdd`
    /// for a private name.
    DefineField {
        obj: Reg,
        key: Reg,
        src: Reg,
    },
    /// Adds a private method (`get` holds it, `accessor` false) or accessor pair (`get`,
    /// `get + 1`) to `obj`.
    PrivateMethod {
        obj: Reg,
        key: Reg,
        get: Reg,
        accessor: bool,
    },
    /// Stores the instance element list (an array of `[kind, key, a, b]` groups) on class
    /// constructor `ctor`.
    SetFields {
        ctor: Reg,
        list: Reg,
    },
    /// Sets the home object (`super` base) of class element function `func`.
    SetHome {
        func: Reg,
        obj: Reg,
    },
    /// Runs the instance elements of the active class constructor on `this`.
    InitFields {
        this: Reg,
    },
    /// Creates class constructor `dst` from child code `idx` and its prototype in `dst + 1`.
    Class {
        dst: Reg,
        idx: u32,
        sup: Reg,
        has_super: bool,
    },
    RegExp {
        dst: Reg,
        pattern: u32,
        flags: u32,
    },
    Template {
        dst: Reg,
        idx: u32,
    },
    Args {
        dst: Reg,
    },
    Rest {
        dst: Reg,
        from: u16,
    },

    /// Iterator of `src` into `dst` and its `next` method into `dst + 1`.
    GetIter {
        dst: Reg,
        src: Reg,
    },
    /// One step of the iterator in `iter`/`iter + 1`; `done` register tracks completion.
    IterStep {
        dst: Reg,
        iter: Reg,
        done: Reg,
    },
    /// Like `IterStep` but jumps to `to` when the iterator is done.
    IterNext {
        dst: Reg,
        iter: Reg,
        to: u32,
    },
    IterClose {
        iter: Reg,
    },
    /// `IteratorClose` for a throw completion: calls `return` and ignores its result/errors.
    IterCloseQuiet {
        iter: Reg,
    },
    ForInStart {
        dst: Reg,
        src: Reg,
    },
    ForInNext {
        dst: Reg,
        iter: Reg,
        to: u32,
    },

    Debugger,

    /// Generator start: after the parameters and declarations, create the generator object,
    /// suspend this frame into it and return the object to the caller.
    InitialYield,
    /// Suspend a generator, producing `src` (`raw`: an iterator result passed through by
    /// `yield*`). On resumption the sent value is in `dst` and the resumption kind
    /// (`RESUME_*`) in `dst + 1`.
    Yield {
        dst: Reg,
        src: Reg,
        raw: bool,
    },
    /// `await src`: the fulfilled value lands in `dst`; a rejection is thrown here.
    Await {
        dst: Reg,
        src: Reg,
    },
    /// After a `Yield` (kind in `val + 1`): `next` jumps to `to`; `throw` throws `val`, or
    /// jumps to `to` when `!throws`; `return` falls through (to the return path).
    ResumeJump {
        val: Reg,
        to: u32,
        throws: bool,
    },
    /// `GetIterator(src, async)` into `dst` and its `next` method into `dst + 1`.
    GetAsyncIter {
        dst: Reg,
        src: Reg,
    },
    /// TypeError unless `src` is an object (iterator results).
    CheckObject {
        src: Reg,
    },
    /// One step of `yield*`: call `next`, `throw` or `return` (by the resumption kind in
    /// `val + 1`) of the iterator in `iter`/`iter + 1` with `val`; the result goes to `dst`,
    /// or a jump to `to` when a `return` resumption finds no `return` method.
    DelegateCall {
        dst: Reg,
        iter: Reg,
        val: Reg,
        to: u32,
    },
    /// Start of `AsyncIteratorClose`: the result of `iter.return()` in `dst`, or a jump to
    /// `to` when there is no `return` method.
    AsyncIterClose {
        dst: Reg,
        iter: Reg,
        to: u32,
    },
}

/// Resumption kinds of a suspended generator.
pub(crate) const RESUME_NEXT: i32 = 0;
pub(crate) const RESUME_THROW: i32 = 1;
pub(crate) const RESUME_RETURN: i32 = 2;

/// Whether a function body runs to completion, suspends at `yield`, at `await`, or both.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Flavor {
    Normal,
    Generator,
    Async,
    AsyncGenerator,
}

impl Flavor {
    pub(crate) fn is_generator(self) -> bool {
        matches!(self, Flavor::Generator | Flavor::AsyncGenerator)
    }
}

/// One entry of the exception table: a throw in `[start, end)` jumps to `target` with the
/// exception in `reg`, after popping environments down to `env_depth`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Handler {
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) target: u32,
    pub(crate) reg: Reg,
    pub(crate) env_depth: u16,
}

/// What a [`Code`] is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CodeKind {
    Script,
    Eval,
    Module,
    Normal,
    Arrow,
    Method,
    Getter,
    Setter,
    ClassBase,
    ClassDerived,
    /// A body that could not be compiled (calling it throws).
    Unsupported,
}

impl CodeKind {
    pub(crate) fn is_constructor(self) -> bool {
        matches!(
            self,
            CodeKind::Normal | CodeKind::ClassBase | CodeKind::ClassDerived
        )
    }

    pub(crate) fn is_class(self) -> bool {
        matches!(self, CodeKind::ClassBase | CodeKind::ClassDerived)
    }
}

/// Names of a template literal's pieces (constant indices of strings, `NONE` for an invalid
/// cooked escape).
#[derive(Clone, Debug)]
pub(crate) struct TemplateSite {
    pub(crate) cooked: Vec<u32>,
    pub(crate) raw: Vec<u32>,
}

/// Binding of a dynamic (named) environment slot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NamedSlot {
    pub(crate) name: StrRef,
    /// 0 = mutable, 1 = immutable (const/class), 2 = immutable but silently ignore
    /// sloppy writes (function expression name).
    pub(crate) mode: u8,
}

/// Names of a dynamic scope's slots.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScopeDesc {
    pub(crate) slots: Vec<NamedSlot>,
    /// The scope is a function's (or eval's) variable scope.
    pub(crate) var_scope: bool,
}

pub(crate) struct Code {
    pub(crate) ops: Rc<[Op]>,
    pub(crate) consts: Vec<Value>,
    pub(crate) children: Vec<CodeRef>,
    pub(crate) handlers: Vec<Handler>,
    pub(crate) scopes: Vec<ScopeDesc>,
    pub(crate) templates: Vec<TemplateSite>,
    pub(crate) template_cache: Vec<Value>,
    pub(crate) nregs: u16,
    pub(crate) nparams: u16,
    pub(crate) length: u16,
    pub(crate) name: Value,
    pub(crate) kind: CodeKind,
    pub(crate) flavor: Flavor,
    pub(crate) strict: bool,
    /// The frame keeps a copy of every argument (for `arguments` and rest parameters).
    pub(crate) keeps_args: bool,
    /// Mapped `arguments`: environment slot of each parameter (`u32::MAX`: unmapped).
    /// Empty when the function's arguments object is unmapped.
    pub(crate) mapped_args: Box<[u32]>,
    /// What a direct eval in this code may use (`compile::scope::EVAL_*`).
    pub(crate) eval_ctx: u8,
    pub(crate) source: Option<(Rc<str>, u32, u32)>,
    /// The module this code belongs to (an index into the module map), or [`NONE`].
    pub(crate) module: u32,
}

impl Code {
    pub(crate) fn approx_bytes(&self) -> usize {
        std::mem::size_of::<Code>()
            + self.ops.len() * std::mem::size_of::<Op>()
            + self.consts.len() * 8
            + self.children.len() * 4
            + self.handlers.len() * std::mem::size_of::<Handler>()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn op_is_small() {
        assert!(std::mem::size_of::<super::Op>() <= 12);
    }
}
