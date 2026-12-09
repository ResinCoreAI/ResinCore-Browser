//! The syntax tree: an arena of [`Node`]s addressed by [`NodeId`] (ADR 0010: index, not pointer).
//!
//! Child lists live in one shared vector and are addressed by [`ListId`]; identifier names are
//! interned ([`Name`]); string literal values are UTF-16 ([`StrId`]) because JavaScript strings
//! may hold lone surrogates.
//!
//! The shape follows ESTree with a few changes: function declarations, expressions and arrows
//! share [`Function`]; methods are [`NodeKind::Method`] (classes) or [`NodeKind::Property`]
//! with `method: true` (object literals); parentheses are not nodes but set
//! [`Node::parenthesized`].

use std::collections::HashMap;
use std::fmt::Write as _;
use std::num::NonZeroU32;

/// Handle of a node in an [`Ast`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeId(NonZeroU32);

impl NodeId {
    /// Index of the node in [`Ast::nodes`].
    pub fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }

    pub(crate) fn from_index(index: usize) -> Option<NodeId> {
        u32::try_from(index + 1)
            .ok()
            .and_then(NonZeroU32::new)
            .map(NodeId)
    }
}

/// Handle of a child list in an [`Ast`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ListId {
    start: u32,
    len: u32,
}

impl ListId {
    /// Number of entries.
    pub fn len(self) -> usize {
        self.len as usize
    }

    /// Is the list empty?
    pub fn is_empty(self) -> bool {
        self.len == 0
    }
}

/// An interned identifier name (or other source text such as a BigInt's digits).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Name(pub(crate) u32);

/// A string literal value in UTF-16.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StrId(pub(crate) u32);

/// Byte range in the source text.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Span {
    /// First byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

/// One node of the tree.
#[derive(Clone, Copy, Debug)]
pub struct Node {
    /// What the node is.
    pub kind: NodeKind,
    /// Source range.
    pub span: Span,
    /// The expression was written inside parentheses.
    pub parenthesized: bool,
    pub(crate) trailing_comma_after_rest: bool,
}

/// `var`, `let` or `const`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeclKind {
    /// `var`
    Var,
    /// `let`
    Let,
    /// `const`
    Const,
}

/// Kind of a class method.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MethodKind {
    /// The class constructor.
    Constructor,
    /// An ordinary method.
    Method,
    /// `get`
    Get,
    /// `set`
    Set,
}

/// Kind of an object literal property.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PropKind {
    /// `key: value`, shorthand, or method.
    Init,
    /// `get key() {}`
    Get,
    /// `set key(v) {}`
    Set,
}

/// Prefix operators.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnaryOp {
    /// `-`
    Minus,
    /// `+`
    Plus,
    /// `!`
    Not,
    /// `~`
    BitNot,
    /// `typeof`
    Typeof,
    /// `void`
    Void,
    /// `delete`
    Delete,
}

/// `++` or `--`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpdateOp {
    /// `++`
    Increment,
    /// `--`
    Decrement,
}

/// Binary operators (not the short-circuit ones).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BinaryOp {
    /// `==`
    Eq,
    /// `!=`
    NotEq,
    /// `===`
    StrictEq,
    /// `!==`
    StrictNotEq,
    /// `<`
    Lt,
    /// `<=`
    LtEq,
    /// `>`
    Gt,
    /// `>=`
    GtEq,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `>>>`
    UShr,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Rem,
    /// `**`
    Exp,
    /// `|`
    BitOr,
    /// `^`
    BitXor,
    /// `&`
    BitAnd,
    /// `in`
    In,
    /// `instanceof`
    Instanceof,
}

/// Short-circuit operators.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogicalOp {
    /// `||`
    Or,
    /// `&&`
    And,
    /// `??`
    Coalesce,
}

/// Assignment operators.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AssignOp {
    /// `=`
    Assign,
    /// `+=`
    Add,
    /// `-=`
    Sub,
    /// `*=`
    Mul,
    /// `/=`
    Div,
    /// `%=`
    Rem,
    /// `**=`
    Exp,
    /// `<<=`
    Shl,
    /// `>>=`
    Shr,
    /// `>>>=`
    UShr,
    /// `|=`
    BitOr,
    /// `^=`
    BitXor,
    /// `&=`
    BitAnd,
    /// `||=`
    LogicalOr,
    /// `&&=`
    LogicalAnd,
    /// `??=`
    Coalesce,
}

/// `new.target` or `import.meta`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MetaKind {
    /// `new.target`
    NewTarget,
    /// `import.meta`
    ImportMeta,
}

/// Validated regular expression flags (`d g i m s u y`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct RegExpFlags(pub(crate) u8);

impl RegExpFlags {
    /// `g`
    pub const GLOBAL: u8 = 1;
    /// `i`
    pub const IGNORE_CASE: u8 = 2;
    /// `m`
    pub const MULTILINE: u8 = 4;
    /// `s`
    pub const DOT_ALL: u8 = 8;
    /// `u`
    pub const UNICODE: u8 = 16;
    /// `y`
    pub const STICKY: u8 = 32;
    /// `d`
    pub const HAS_INDICES: u8 = 64;

    /// Raw bit set of the constants above.
    pub fn bits(self) -> u8 {
        self.0
    }

    /// Is `flag` (one of the constants) set?
    pub fn contains(self, flag: u8) -> bool {
        self.0 & flag != 0
    }
}

/// Flags of a [`Function`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FnFlags(pub(crate) u16);

impl FnFlags {
    /// `async`
    pub const ASYNC: u16 = 1;
    /// `function*` or `*method`
    pub const GENERATOR: u16 = 2;
    /// Arrow function.
    pub const ARROW: u16 = 4;
    /// Arrow function whose body is an expression (the body list holds that expression).
    pub const EXPRESSION_BODY: u16 = 8;
    /// Function declaration (statement).
    pub const DECLARATION: u16 = 16;
    /// Method, getter, setter or constructor.
    pub const METHOD: u16 = 32;
    /// The function's code is strict.
    pub const STRICT: u16 = 64;
    /// The parameter list is simple (plain identifiers only).
    pub const SIMPLE_PARAMS: u16 = 128;

    /// Raw bit set of the constants above.
    pub fn bits(self) -> u16 {
        self.0
    }

    /// Is `flag` (one of the constants) set?
    pub fn contains(self, flag: u16) -> bool {
        self.0 & flag != 0
    }
}

/// A function of any form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Function {
    /// Name (an `Identifier` node), if any.
    pub id: Option<NodeId>,
    /// Parameters: patterns, `AssignPattern` for defaults, `Rest` last.
    pub params: ListId,
    /// Body statements (or the single expression of an expression-bodied arrow).
    pub body: ListId,
    /// See [`FnFlags`].
    pub flags: FnFlags,
}

/// A class declaration or expression.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Class {
    /// Name (an `Identifier` node), if any.
    pub id: Option<NodeId>,
    /// `extends` expression.
    pub super_class: Option<NodeId>,
    /// `Method` nodes.
    pub body: ListId,
    /// Declaration (statement) rather than expression.
    pub declaration: bool,
}

/// Every kind of node.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum NodeKind {
    /// Root of a script or module.
    Program {
        /// Statements and module items.
        body: ListId,
    },
    /// An expression used as a statement.
    ExpressionStatement {
        /// The expression.
        expr: NodeId,
        /// The statement is a directive (`"use strict"` and friends) in a directive prologue.
        directive: bool,
    },
    /// `{ ... }`
    Block {
        /// Statements.
        body: ListId,
    },
    /// `;`
    Empty,
    /// `debugger;`
    Debugger,
    /// `var`/`let`/`const` declaration.
    VarDecl {
        /// Declaration keyword.
        kind: DeclKind,
        /// `Declarator` nodes.
        declarators: ListId,
    },
    /// One `target = init` of a declaration.
    Declarator {
        /// Binding pattern.
        target: NodeId,
        /// Initializer.
        init: Option<NodeId>,
    },
    /// Function declaration, function expression, arrow function or method body.
    Function(Function),
    /// Class declaration or expression.
    Class(Class),
    /// A class field. `value` is a method-like `Function` node (flags `METHOD |
    /// EXPRESSION_BODY`) whose body is the initializer expression; `None` without one.
    Field {
        /// Key: identifier, literal, computed expression or `PrivateName`.
        key: NodeId,
        /// Initializer function.
        value: Option<NodeId>,
        /// `static`
        is_static: bool,
        /// `[key]`
        computed: bool,
    },
    /// `static { ... }`: `body` is a method-like `Function` node holding the block.
    StaticBlock {
        /// The block as a function.
        body: NodeId,
    },
    /// `#name` (the name includes `#`): a class element key, the property of a member
    /// expression, or the left operand of `in`.
    PrivateName {
        /// Name.
        name: Name,
    },
    /// A class element.
    Method {
        /// Key expression (identifier, literal or computed expression).
        key: NodeId,
        /// The `Function` node.
        value: NodeId,
        /// Method kind.
        kind: MethodKind,
        /// `static`
        is_static: bool,
        /// `[key]`
        computed: bool,
    },
    /// `if`
    If {
        /// Condition.
        test: NodeId,
        /// Then branch.
        consequent: NodeId,
        /// Else branch.
        alternate: Option<NodeId>,
    },
    /// `for (init; test; update)`
    For {
        /// Initializer (declaration or expression).
        init: Option<NodeId>,
        /// Condition.
        test: Option<NodeId>,
        /// Update expression.
        update: Option<NodeId>,
        /// Body.
        body: NodeId,
    },
    /// `for (left in right)`
    ForIn {
        /// Declaration or assignment target.
        left: NodeId,
        /// Object expression.
        right: NodeId,
        /// Body.
        body: NodeId,
    },
    /// `for (left of right)` and `for await`
    ForOf {
        /// Declaration or assignment target.
        left: NodeId,
        /// Iterable expression.
        right: NodeId,
        /// Body.
        body: NodeId,
        /// `for await`
        is_await: bool,
    },
    /// `while`
    While {
        /// Condition.
        test: NodeId,
        /// Body.
        body: NodeId,
    },
    /// `do ... while`
    DoWhile {
        /// Body.
        body: NodeId,
        /// Condition.
        test: NodeId,
    },
    /// `continue`
    Continue {
        /// Label.
        label: Option<Name>,
    },
    /// `break`
    Break {
        /// Label.
        label: Option<Name>,
    },
    /// `return`
    Return {
        /// Value.
        argument: Option<NodeId>,
    },
    /// `throw`
    Throw {
        /// Value.
        argument: NodeId,
    },
    /// `with`
    With {
        /// Object.
        object: NodeId,
        /// Body.
        body: NodeId,
    },
    /// `switch`
    Switch {
        /// Discriminant.
        discriminant: NodeId,
        /// `SwitchCase` nodes.
        cases: ListId,
    },
    /// `case test:` or `default:`
    SwitchCase {
        /// `None` for `default`.
        test: Option<NodeId>,
        /// Statements.
        body: ListId,
    },
    /// `label: body`
    Labeled {
        /// Label.
        label: Name,
        /// Statement.
        body: NodeId,
    },
    /// `try`
    Try {
        /// Protected block.
        block: NodeId,
        /// `Catch` node.
        handler: Option<NodeId>,
        /// `finally` block.
        finalizer: Option<NodeId>,
    },
    /// `catch (param) body`
    Catch {
        /// Binding pattern (optional catch binding when `None`).
        param: Option<NodeId>,
        /// Block.
        body: NodeId,
    },
    /// `import ... from "source"` or `import "source"`
    Import {
        /// `ImportSpecifier`, `ImportDefault`, `ImportNamespace` nodes.
        specifiers: ListId,
        /// `String` node.
        source: NodeId,
    },
    /// `{ imported as local }`
    ImportSpecifier {
        /// Exported name in the other module.
        imported: Name,
        /// Local binding (`Identifier`).
        local: NodeId,
    },
    /// `import local from`
    ImportDefault {
        /// Local binding (`Identifier`).
        local: NodeId,
    },
    /// `import * as local from`
    ImportNamespace {
        /// Local binding (`Identifier`).
        local: NodeId,
    },
    /// `export { ... } [from "source"]` or `export <declaration>`
    ExportNamed {
        /// Exported declaration.
        declaration: Option<NodeId>,
        /// `ExportSpecifier` nodes.
        specifiers: ListId,
        /// `String` node for re-exports.
        source: Option<NodeId>,
    },
    /// `local as exported`
    ExportSpecifier {
        /// Local (or re-exported) name.
        local: Name,
        /// Exported name.
        exported: Name,
    },
    /// `export default ...`
    ExportDefault {
        /// Declaration or expression.
        value: NodeId,
    },
    /// `export * [as exported] from "source"`
    ExportAll {
        /// Namespace export name.
        exported: Option<Name>,
        /// `String` node.
        source: NodeId,
    },
    /// Identifier reference or binding.
    Identifier {
        /// Name (escapes decoded).
        name: Name,
    },
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// Numeric literal.
    Number(f64),
    /// String literal.
    String(StrId),
    /// BigInt literal: source digits with any `0x`/`0o`/`0b` prefix, without the `n`.
    BigInt(Name),
    /// Regular expression literal (not compiled).
    RegExp {
        /// Pattern source between the slashes.
        pattern: Name,
        /// Flags.
        flags: RegExpFlags,
    },
    /// Template literal.
    Template {
        /// `TemplateElement` nodes (one more than expressions).
        quasis: ListId,
        /// Substitutions.
        expressions: ListId,
    },
    /// One literal piece of a template.
    TemplateElement {
        /// Cooked value; `None` for an invalid escape in a tagged template.
        cooked: Option<StrId>,
        /// Raw source text (line terminators normalised to LF).
        raw: Name,
        /// Last piece.
        tail: bool,
    },
    /// ``tag`...` ``
    TaggedTemplate {
        /// Tag expression.
        tag: NodeId,
        /// `Template` node.
        quasi: NodeId,
    },
    /// `this`
    This,
    /// `super` (as callee or member object).
    Super,
    /// Array literal.
    Array {
        /// Elements (`Hole` for elisions, `Spread`).
        elements: ListId,
    },
    /// An elision in an array literal or pattern.
    Hole,
    /// Object literal.
    Object {
        /// `Property` and `Spread` nodes.
        properties: ListId,
    },
    /// Object literal or pattern property.
    Property {
        /// Key expression.
        key: NodeId,
        /// Value (a `Function` for methods, a pattern in an `ObjectPattern`).
        value: NodeId,
        /// Init, get or set.
        kind: PropKind,
        /// `key() {}`
        method: bool,
        /// `{ key }`
        shorthand: bool,
        /// `[key]`
        computed: bool,
    },
    /// Prefix unary operator.
    Unary {
        /// Operator.
        op: UnaryOp,
        /// Operand.
        argument: NodeId,
    },
    /// `++` / `--`
    Update {
        /// Operator.
        op: UpdateOp,
        /// Prefix form.
        prefix: bool,
        /// Operand.
        argument: NodeId,
    },
    /// Binary operator.
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Left operand.
        left: NodeId,
        /// Right operand.
        right: NodeId,
    },
    /// `||`, `&&`, `??`
    Logical {
        /// Operator.
        op: LogicalOp,
        /// Left operand.
        left: NodeId,
        /// Right operand.
        right: NodeId,
    },
    /// Assignment.
    Assign {
        /// Operator.
        op: AssignOp,
        /// Target (a pattern for destructuring assignment).
        target: NodeId,
        /// Value.
        value: NodeId,
    },
    /// `test ? consequent : alternate`
    Conditional {
        /// Condition.
        test: NodeId,
        /// Value if true.
        consequent: NodeId,
        /// Value if false.
        alternate: NodeId,
    },
    /// Call.
    Call {
        /// Callee (`Super` for `super(...)`).
        callee: NodeId,
        /// Arguments (`Spread` allowed).
        arguments: ListId,
        /// `callee?.(...)`
        optional: bool,
    },
    /// `new callee(arguments)`
    New {
        /// Constructor expression.
        callee: NodeId,
        /// Arguments.
        arguments: ListId,
    },
    /// Property access.
    Member {
        /// Object (`Super` for `super.x`).
        object: NodeId,
        /// `Identifier` for `.name`, any expression when computed.
        property: NodeId,
        /// `object[property]`
        computed: bool,
        /// `object?.property`
        optional: bool,
    },
    /// Wrapper around an optional chain.
    Chain {
        /// The chain's outermost member or call.
        expression: NodeId,
    },
    /// Comma expression.
    Sequence {
        /// Expressions.
        expressions: ListId,
    },
    /// `...argument` in an array literal, call or object literal.
    Spread {
        /// Spread expression.
        argument: NodeId,
    },
    /// `yield` / `yield*`
    Yield {
        /// Value.
        argument: Option<NodeId>,
        /// `yield*`
        delegate: bool,
    },
    /// `await`
    Await {
        /// Value.
        argument: NodeId,
    },
    /// `new.target` / `import.meta`
    MetaProperty {
        /// Which one.
        meta: MetaKind,
    },
    /// `import(source)`
    ImportCall {
        /// Specifier expression.
        source: NodeId,
    },
    /// Array destructuring pattern.
    ArrayPattern {
        /// Elements (`Hole`, patterns, `AssignPattern`, `Rest`).
        elements: ListId,
    },
    /// Object destructuring pattern.
    ObjectPattern {
        /// `Property` nodes (value is the pattern) and a final `Rest`.
        properties: ListId,
    },
    /// `target = default` in a pattern or parameter list.
    AssignPattern {
        /// Target pattern.
        target: NodeId,
        /// Default value.
        default: NodeId,
    },
    /// `...argument` in a pattern or parameter list.
    Rest {
        /// Target pattern.
        argument: NodeId,
    },
}

/// Interned names: identifier names, BigInt digits, template raw strings, regex sources.
#[derive(Clone, Debug, Default)]
pub(crate) struct Interner {
    map: HashMap<Box<str>, u32>,
    list: Vec<Box<str>>,
}

/// Names every interner has at fixed indices (the parser's keywords, `parser::kw`).
pub(crate) const KEYWORDS: [&str; 59] = [
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "await",
    "let",
    "static",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "async",
    "of",
    "get",
    "set",
    "target",
    "meta",
    "as",
    "from",
    "eval",
    "arguments",
    "constructor",
    "prototype",
    "__proto__",
];

/// Index of `s` in [`KEYWORDS`].
fn keyword_index(s: &str) -> Option<u32> {
    Some(match s {
        "break" => 0,
        "case" => 1,
        "catch" => 2,
        "class" => 3,
        "const" => 4,
        "continue" => 5,
        "debugger" => 6,
        "default" => 7,
        "delete" => 8,
        "do" => 9,
        "else" => 10,
        "enum" => 11,
        "export" => 12,
        "extends" => 13,
        "false" => 14,
        "finally" => 15,
        "for" => 16,
        "function" => 17,
        "if" => 18,
        "import" => 19,
        "in" => 20,
        "instanceof" => 21,
        "new" => 22,
        "null" => 23,
        "return" => 24,
        "super" => 25,
        "switch" => 26,
        "this" => 27,
        "throw" => 28,
        "true" => 29,
        "try" => 30,
        "typeof" => 31,
        "var" => 32,
        "void" => 33,
        "while" => 34,
        "with" => 35,
        "yield" => 36,
        "await" => 37,
        "let" => 38,
        "static" => 39,
        "implements" => 40,
        "interface" => 41,
        "package" => 42,
        "private" => 43,
        "protected" => 44,
        "public" => 45,
        "async" => 46,
        "of" => 47,
        "get" => 48,
        "set" => 49,
        "target" => 50,
        "meta" => 51,
        "as" => 52,
        "from" => 53,
        "eval" => 54,
        "arguments" => 55,
        "constructor" => 56,
        "prototype" => 57,
        "__proto__" => 58,
        _ => return None,
    })
}

const N_KEYWORDS: u32 = KEYWORDS.len() as u32;

impl Interner {
    pub(crate) fn intern(&mut self, s: &str) -> Name {
        if let Some(n) = self.lookup(s) {
            return n;
        }
        let n = N_KEYWORDS + self.list.len() as u32;
        self.list.push(s.into());
        self.map.insert(s.into(), n);
        Name(n)
    }

    pub(crate) fn lookup(&self, s: &str) -> Option<Name> {
        if let Some(i) = keyword_index(s) {
            return Some(Name(i));
        }
        self.map.get(s).map(|&n| Name(n))
    }

    /// Every interned name other than the keywords.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (Name, &str)> {
        self.list
            .iter()
            .enumerate()
            .map(|(i, s)| (Name(N_KEYWORDS + i as u32), &**s))
    }

    pub(crate) fn get(&self, n: Name) -> &str {
        match n.0.checked_sub(N_KEYWORDS) {
            None => KEYWORDS.get(n.0 as usize).copied().unwrap_or(""),
            Some(i) => self.list.get(i as usize).map(|s| &**s).unwrap_or(""),
        }
    }
}

/// UTF-16 string literal values.
#[derive(Debug, Default)]
pub(crate) struct StrPool {
    data: Vec<u16>,
    ranges: Vec<(u32, u32)>,
}

impl StrPool {
    pub(crate) fn push(&mut self, units: &[u16]) -> StrId {
        let start = self.data.len() as u32;
        self.data.extend_from_slice(units);
        self.ranges.push((start, units.len() as u32));
        StrId(self.ranges.len() as u32 - 1)
    }

    pub(crate) fn get(&self, s: StrId) -> &[u16] {
        match self.ranges.get(s.0 as usize) {
            Some(&(start, len)) => self
                .data
                .get(start as usize..(start + len) as usize)
                .unwrap_or(&[]),
            None => &[],
        }
    }
}

/// A parsed script or module.
#[derive(Debug)]
pub struct Ast {
    pub(crate) nodes: Vec<Node>,
    pub(crate) lists: Vec<NodeId>,
    pub(crate) names: Interner,
    pub(crate) strings: StrPool,
    pub(crate) root: Option<NodeId>,
    pub(crate) module: bool,
    pub(crate) strict: bool,
    /// Eval code: private names used outside any class of the eval code, which the
    /// calling code's classes must declare (`AllPrivateIdentifiersValid`).
    pub(crate) outer_privates: Vec<Name>,
    /// Byte offset of the `(` of each method's parameters, by method `Function` node, in
    /// node order (lazy compilation re-parses a method from there).
    pub(crate) method_parens: Vec<(NodeId, u32)>,
}

impl Ast {
    /// Byte offset of the `(` that opens the parameters of method `f`.
    pub(crate) fn method_paren(&self, f: NodeId) -> Option<u32> {
        let i = self
            .method_parens
            .binary_search_by_key(&f.index(), |&(n, _)| n.index())
            .ok()?;
        self.method_parens.get(i).map(|&(_, p)| p)
    }

    pub(crate) fn new(module: bool) -> Ast {
        Ast {
            nodes: Vec::new(),
            lists: Vec::new(),
            names: Interner::default(),
            strings: StrPool::default(),
            root: None,
            module,
            strict: module,
            outer_privates: Vec::new(),
            method_parens: Vec::new(),
        }
    }

    /// The `Program` node.
    ///
    /// # Panics
    /// Never for an `Ast` returned by [`crate::parse_script`] or [`crate::parse_module`].
    pub fn root(&self) -> NodeId {
        self.root.unwrap_or(NodeId(NonZeroU32::MIN))
    }

    /// Every node, indexed by [`NodeId::index`].
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The node behind a handle.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    /// The handles in a list.
    pub fn list(&self, list: ListId) -> &[NodeId] {
        self.lists
            .get(list.start as usize..(list.start + list.len) as usize)
            .unwrap_or(&[])
    }

    /// Text of an interned name.
    pub fn name(&self, name: Name) -> &str {
        self.names.get(name)
    }

    /// UTF-16 code units of a string literal value.
    pub fn string(&self, s: StrId) -> &[u16] {
        self.strings.get(s)
    }

    /// Parsed as a module.
    pub fn is_module(&self) -> bool {
        self.module
    }

    /// The top-level code is strict (always for modules; `"use strict"` prologue for scripts).
    pub fn is_strict(&self) -> bool {
        self.strict
    }

    pub(crate) fn push(&mut self, kind: NodeKind, span: Span) -> NodeId {
        self.nodes.push(Node {
            kind,
            span,
            parenthesized: false,
            trailing_comma_after_rest: false,
        });
        // The parser bounds the node count far below u32::MAX (token limit), so this exists.
        NodeId::from_index(self.nodes.len() - 1).unwrap_or(NodeId(NonZeroU32::MAX))
    }

    pub(crate) fn push_list(&mut self, items: &[NodeId]) -> ListId {
        let start = self.lists.len() as u32;
        self.lists.extend_from_slice(items);
        ListId {
            start,
            len: items.len() as u32,
        }
    }

    pub(crate) fn kind_mut(&mut self, id: NodeId) -> &mut NodeKind {
        &mut self.nodes[id.index()].kind
    }

    pub(crate) fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id.index()]
    }

    /// Children of a node in source order (iterative helper for walkers).
    pub fn children(&self, id: NodeId, out: &mut Vec<NodeId>) {
        fn opt(out: &mut Vec<NodeId>, n: Option<NodeId>) {
            if let Some(n) = n {
                out.push(n);
            }
        }
        match self.node(id).kind {
            NodeKind::Program { body } | NodeKind::Block { body } => {
                out.extend_from_slice(self.list(body))
            }
            NodeKind::ExpressionStatement { expr, .. } => opt(out, Some(expr)),
            NodeKind::Empty
            | NodeKind::Debugger
            | NodeKind::Continue { .. }
            | NodeKind::Break { .. }
            | NodeKind::ExportSpecifier { .. }
            | NodeKind::Identifier { .. }
            | NodeKind::PrivateName { .. }
            | NodeKind::Null
            | NodeKind::Bool(_)
            | NodeKind::Number(_)
            | NodeKind::String(_)
            | NodeKind::BigInt(_)
            | NodeKind::RegExp { .. }
            | NodeKind::TemplateElement { .. }
            | NodeKind::This
            | NodeKind::Super
            | NodeKind::Hole
            | NodeKind::MetaProperty { .. } => {}
            NodeKind::VarDecl { declarators, .. } => out.extend_from_slice(self.list(declarators)),
            NodeKind::Declarator { target, init } => {
                opt(out, Some(target));
                opt(out, init);
            }
            NodeKind::Function(f) => {
                opt(out, f.id);
                out.extend_from_slice(self.list(f.params));
                out.extend_from_slice(self.list(f.body));
            }
            NodeKind::Class(c) => {
                opt(out, c.id);
                opt(out, c.super_class);
                out.extend_from_slice(self.list(c.body));
            }
            NodeKind::Method { key, value, .. } => {
                opt(out, Some(key));
                opt(out, Some(value));
            }
            NodeKind::Field { key, value, .. } => {
                opt(out, Some(key));
                opt(out, value);
            }
            NodeKind::StaticBlock { body } => opt(out, Some(body)),
            NodeKind::If {
                test,
                consequent,
                alternate,
            } => {
                opt(out, Some(test));
                opt(out, Some(consequent));
                opt(out, alternate);
            }
            NodeKind::For {
                init,
                test,
                update,
                body,
            } => {
                opt(out, init);
                opt(out, test);
                opt(out, update);
                opt(out, Some(body));
            }
            NodeKind::ForIn { left, right, body }
            | NodeKind::ForOf {
                left, right, body, ..
            } => {
                opt(out, Some(left));
                opt(out, Some(right));
                opt(out, Some(body));
            }
            NodeKind::While { test, body } => {
                opt(out, Some(test));
                opt(out, Some(body));
            }
            NodeKind::DoWhile { body, test } => {
                opt(out, Some(body));
                opt(out, Some(test));
            }
            NodeKind::Return { argument } => opt(out, argument),
            NodeKind::Throw { argument }
            | NodeKind::Spread { argument }
            | NodeKind::Await { argument }
            | NodeKind::Rest { argument }
            | NodeKind::Unary { argument, .. }
            | NodeKind::Update { argument, .. } => opt(out, Some(argument)),
            NodeKind::With { object, body } => {
                opt(out, Some(object));
                opt(out, Some(body));
            }
            NodeKind::Switch {
                discriminant,
                cases,
            } => {
                opt(out, Some(discriminant));
                out.extend_from_slice(self.list(cases));
            }
            NodeKind::SwitchCase { test, body } => {
                opt(out, test);
                out.extend_from_slice(self.list(body));
            }
            NodeKind::Labeled { body, .. } => opt(out, Some(body)),
            NodeKind::Try {
                block,
                handler,
                finalizer,
            } => {
                opt(out, Some(block));
                opt(out, handler);
                opt(out, finalizer);
            }
            NodeKind::Catch { param, body } => {
                opt(out, param);
                opt(out, Some(body));
            }
            NodeKind::Import { specifiers, source } => {
                out.extend_from_slice(self.list(specifiers));
                opt(out, Some(source));
            }
            NodeKind::ImportSpecifier { local, .. }
            | NodeKind::ImportDefault { local }
            | NodeKind::ImportNamespace { local } => opt(out, Some(local)),
            NodeKind::ExportNamed {
                declaration,
                specifiers,
                source,
            } => {
                opt(out, declaration);
                out.extend_from_slice(self.list(specifiers));
                opt(out, source);
            }
            NodeKind::ExportDefault { value } => opt(out, Some(value)),
            NodeKind::ExportAll { source, .. } => opt(out, Some(source)),
            NodeKind::Template {
                quasis,
                expressions,
            } => {
                // Source order: quasi, expr, quasi, ..., quasi.
                let q = self.list(quasis);
                let e = self.list(expressions);
                for (i, &qi) in q.iter().enumerate() {
                    out.push(qi);
                    if let Some(&ei) = e.get(i) {
                        out.push(ei);
                    }
                }
            }
            NodeKind::TaggedTemplate { tag, quasi } => {
                opt(out, Some(tag));
                opt(out, Some(quasi));
            }
            NodeKind::Array { elements } | NodeKind::ArrayPattern { elements } => {
                out.extend_from_slice(self.list(elements))
            }
            NodeKind::Object { properties } | NodeKind::ObjectPattern { properties } => {
                out.extend_from_slice(self.list(properties))
            }
            NodeKind::Property { key, value, .. } => {
                opt(out, Some(key));
                opt(out, Some(value));
            }
            NodeKind::Binary { left, right, .. } | NodeKind::Logical { left, right, .. } => {
                opt(out, Some(left));
                opt(out, Some(right));
            }
            NodeKind::Assign { target, value, .. } => {
                opt(out, Some(target));
                opt(out, Some(value));
            }
            NodeKind::Conditional {
                test,
                consequent,
                alternate,
            } => {
                opt(out, Some(test));
                opt(out, Some(consequent));
                opt(out, Some(alternate));
            }
            NodeKind::Call {
                callee, arguments, ..
            }
            | NodeKind::New { callee, arguments } => {
                opt(out, Some(callee));
                out.extend_from_slice(self.list(arguments));
            }
            NodeKind::Member {
                object, property, ..
            } => {
                opt(out, Some(object));
                opt(out, Some(property));
            }
            NodeKind::Chain { expression } => opt(out, Some(expression)),
            NodeKind::Sequence { expressions } => out.extend_from_slice(self.list(expressions)),
            NodeKind::Yield { argument, .. } => opt(out, argument),
            NodeKind::ImportCall { source } => opt(out, Some(source)),
            NodeKind::AssignPattern { target, default } => {
                opt(out, Some(target));
                opt(out, Some(default));
            }
        }
    }

    /// A compact S-expression rendering of the tree, for tests and debugging.
    ///
    /// Iterative: safe on arbitrarily deep left-nested chains such as `a+a+a+…`.
    pub fn dump(&self) -> String {
        enum Step {
            Open(NodeId),
            Close,
        }
        let mut out = String::new();
        let mut stack = vec![Step::Open(self.root())];
        let mut kids = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Close => out.push(')'),
                Step::Open(id) => {
                    if !out.is_empty() && !out.ends_with('(') {
                        out.push(' ');
                    }
                    out.push('(');
                    self.label(id, &mut out);
                    stack.push(Step::Close);
                    kids.clear();
                    self.children(id, &mut kids);
                    for &k in kids.iter().rev() {
                        stack.push(Step::Open(k));
                    }
                }
            }
        }
        out
    }

    fn label(&self, id: NodeId, out: &mut String) {
        let node = self.node(id);
        let kind = &node.kind;
        let s = match kind {
            NodeKind::Identifier { name } => {
                let _ = write!(out, "id {}", self.name(*name));
                ""
            }
            NodeKind::PrivateName { name } => {
                let _ = write!(out, "private {}", self.name(*name));
                ""
            }
            NodeKind::Field {
                is_static,
                computed,
                ..
            } => {
                let _ = write!(
                    out,
                    "field{}{}",
                    if *is_static { " static" } else { "" },
                    if *computed { " computed" } else { "" }
                );
                ""
            }
            NodeKind::Number(v) => {
                let _ = write!(out, "num {v}");
                ""
            }
            NodeKind::String(s) => {
                let _ = write!(out, "str {:?}", String::from_utf16_lossy(self.string(*s)));
                ""
            }
            NodeKind::BigInt(n) => {
                let _ = write!(out, "bigint {}", self.name(*n));
                ""
            }
            NodeKind::RegExp { pattern, flags } => {
                let _ = write!(out, "regexp /{}/", self.name(*pattern));
                for (bit, c) in [
                    (RegExpFlags::HAS_INDICES, 'd'),
                    (RegExpFlags::GLOBAL, 'g'),
                    (RegExpFlags::IGNORE_CASE, 'i'),
                    (RegExpFlags::MULTILINE, 'm'),
                    (RegExpFlags::DOT_ALL, 's'),
                    (RegExpFlags::UNICODE, 'u'),
                    (RegExpFlags::STICKY, 'y'),
                ] {
                    if flags.contains(bit) {
                        out.push(c);
                    }
                }
                ""
            }
            NodeKind::Bool(b) => {
                let _ = write!(out, "bool {b}");
                ""
            }
            NodeKind::TemplateElement { cooked, raw, .. } => {
                let _ = write!(out, "quasi {:?}", self.name(*raw));
                if cooked.is_none() {
                    out.push_str(" invalid-escape");
                }
                ""
            }
            NodeKind::Unary { op, .. } => {
                let _ = write!(out, "unary {op:?}");
                ""
            }
            NodeKind::Update { op, prefix, .. } => {
                let _ = write!(
                    out,
                    "update {op:?} {}",
                    if *prefix { "prefix" } else { "postfix" }
                );
                ""
            }
            NodeKind::Binary { op, .. } => {
                let _ = write!(out, "binary {op:?}");
                ""
            }
            NodeKind::Logical { op, .. } => {
                let _ = write!(out, "logical {op:?}");
                ""
            }
            NodeKind::Assign { op, .. } => {
                let _ = write!(out, "assign {op:?}");
                ""
            }
            NodeKind::VarDecl { kind, .. } => {
                let _ = write!(out, "decl {kind:?}");
                ""
            }
            NodeKind::Function(f) => {
                out.push_str("function");
                for (bit, word) in [
                    (FnFlags::ASYNC, "async"),
                    (FnFlags::GENERATOR, "generator"),
                    (FnFlags::ARROW, "arrow"),
                    (FnFlags::EXPRESSION_BODY, "expression"),
                    (FnFlags::DECLARATION, "declaration"),
                    (FnFlags::METHOD, "method"),
                    (FnFlags::STRICT, "strict"),
                    (FnFlags::SIMPLE_PARAMS, "simple"),
                ] {
                    if f.flags.contains(bit) {
                        out.push(' ');
                        out.push_str(word);
                    }
                }
                ""
            }
            NodeKind::Member {
                computed, optional, ..
            } => {
                let _ = write!(
                    out,
                    "member{}{}",
                    if *computed { " computed" } else { "" },
                    if *optional { " optional" } else { "" }
                );
                ""
            }
            NodeKind::Call { optional, .. } => {
                if *optional {
                    "call optional"
                } else {
                    "call"
                }
            }
            NodeKind::Property {
                kind,
                method,
                shorthand,
                computed,
                ..
            } => {
                let _ = write!(
                    out,
                    "prop {kind:?}{}{}{}",
                    if *method { " method" } else { "" },
                    if *shorthand { " shorthand" } else { "" },
                    if *computed { " computed" } else { "" }
                );
                ""
            }
            NodeKind::Method {
                kind,
                is_static,
                computed,
                ..
            } => {
                let _ = write!(
                    out,
                    "method {kind:?}{}{}",
                    if *is_static { " static" } else { "" },
                    if *computed { " computed" } else { "" }
                );
                ""
            }
            NodeKind::Labeled { label, .. } => {
                let _ = write!(out, "label {}", self.name(*label));
                ""
            }
            NodeKind::Break { label } | NodeKind::Continue { label } => {
                let _ = write!(
                    out,
                    "{}{}",
                    if matches!(kind, NodeKind::Break { .. }) {
                        "break"
                    } else {
                        "continue"
                    },
                    label
                        .map(|l| format!(" {}", self.name(l)))
                        .unwrap_or_default()
                );
                ""
            }
            NodeKind::ImportSpecifier { imported, .. } => {
                let _ = write!(out, "import-spec {}", self.name(*imported));
                ""
            }
            NodeKind::ExportSpecifier { local, exported } => {
                let _ = write!(
                    out,
                    "export-spec {} {}",
                    self.name(*local),
                    self.name(*exported)
                );
                ""
            }
            NodeKind::ExportAll { exported, .. } => {
                let _ = write!(
                    out,
                    "export-all{}",
                    exported
                        .map(|e| format!(" {}", self.name(e)))
                        .unwrap_or_default()
                );
                ""
            }
            NodeKind::Yield { delegate, .. } => {
                if *delegate {
                    "yield*"
                } else {
                    "yield"
                }
            }
            NodeKind::MetaProperty { meta } => match meta {
                MetaKind::NewTarget => "new.target",
                MetaKind::ImportMeta => "import.meta",
            },
            NodeKind::ForOf { is_await, .. } => {
                if *is_await {
                    "for-await-of"
                } else {
                    "for-of"
                }
            }
            NodeKind::Class(c) => {
                if c.super_class.is_some() {
                    "class extends"
                } else {
                    "class"
                }
            }
            NodeKind::Program { .. } => "program",
            NodeKind::ExpressionStatement { directive, .. } => {
                if *directive {
                    "directive"
                } else {
                    "expr"
                }
            }
            NodeKind::Block { .. } => "block",
            NodeKind::Empty => "empty",
            NodeKind::Debugger => "debugger",
            NodeKind::Declarator { .. } => "declarator",
            NodeKind::If { .. } => "if",
            NodeKind::For { .. } => "for",
            NodeKind::ForIn { .. } => "for-in",
            NodeKind::While { .. } => "while",
            NodeKind::DoWhile { .. } => "do-while",
            NodeKind::Return { .. } => "return",
            NodeKind::Throw { .. } => "throw",
            NodeKind::With { .. } => "with",
            NodeKind::Switch { .. } => "switch",
            NodeKind::SwitchCase { .. } => "case",
            NodeKind::Try { .. } => "try",
            NodeKind::Catch { .. } => "catch",
            NodeKind::Import { .. } => "import",
            NodeKind::ImportDefault { .. } => "import-default",
            NodeKind::ImportNamespace { .. } => "import-ns",
            NodeKind::ExportNamed { .. } => "export",
            NodeKind::ExportDefault { .. } => "export-default",
            NodeKind::Null => "null",
            NodeKind::Template { .. } => "template",
            NodeKind::TaggedTemplate { .. } => "tagged",
            NodeKind::This => "this",
            NodeKind::Super => "super",
            NodeKind::Array { .. } => "array",
            NodeKind::Hole => "hole",
            NodeKind::Object { .. } => "object",
            NodeKind::Conditional { .. } => "cond",
            NodeKind::New { .. } => "new",
            NodeKind::Chain { .. } => "chain",
            NodeKind::Sequence { .. } => "seq",
            NodeKind::Spread { .. } => "spread",
            NodeKind::Await { .. } => "await",
            NodeKind::ImportCall { .. } => "import-call",
            NodeKind::ArrayPattern { .. } => "array-pattern",
            NodeKind::ObjectPattern { .. } => "object-pattern",
            NodeKind::AssignPattern { .. } => "assign-pattern",
            NodeKind::Rest { .. } => "rest",
            NodeKind::StaticBlock { .. } => "static-block",
        };
        out.push_str(s);
        if node.parenthesized {
            out.push_str(" paren");
        }
    }
}
