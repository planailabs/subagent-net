use serde::{Deserialize, Serialize};

/// Result type for parsing a class body: (constructor, its members in
/// source order).
pub type ClassBodyParts = (Option<Box<FunctionDef>>, Vec<ClassMember>);

/// Span information for error reporting.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl std::fmt::Display for Span {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

impl From<oxc_span::Span> for Span {
    fn from(s: oxc_span::Span) -> Self {
        Span {
            start: s.start,
            end: s.end,
        }
    }
}

/// A complete program — a list of statements.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Program {
    pub body: Vec<Statement>,
    pub functions: Vec<FunctionDef>,
    /// (0025) The source the spans are in (`String(f)` gives a slice).
    #[serde(default)]
    pub source: String,
    /// (0032) Where the program's code after a `//# script` line starts
    /// among `body` (a host's prelude is before it): a module's own.
    #[serde(default)]
    pub script_from: usize,
    /// (0036) The source the program's own code is in: from the end of its
    /// `//# script` line to its `//# end` line (`None`: no such line, all
    /// of it the host's). The host's names (`__…`) of the code before and
    /// after it are not the script's.
    #[serde(default)]
    pub script_span: Option<(u32, u32)>,
}

/// Function definition stored separately (hoisted).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionDef {
    pub name: Option<String>,
    pub params: Vec<ParamPattern>,
    pub body: Vec<Statement>,
    pub is_async: bool,
    pub is_generator: bool,
    pub is_arrow: bool,
    pub span: Span,
    /// (0024) A method, getter or setter (of a class or an object literal):
    /// no constructor.
    #[serde(default)]
    pub is_method: bool,
    /// (0025) The name an anonymous function gets by where it stands
    /// (`const f = () => {}`, `{ f: function () {} }`): its `name`, no
    /// binding.
    #[serde(default)]
    pub inferred_name: Option<String>,
    /// (0025) A function (no arrow) whose body names `arguments`.
    #[serde(default)]
    pub uses_arguments: bool,
    /// (0028) An anonymous function at a computed key (`[k]: () => 1`,
    /// `get [k]() {}`): named when it is defined, this (`"get "`, …) then
    /// the key's name.
    #[serde(default)]
    pub computed_prefix: Option<String>,
    /// (0030) V8's guess at an anonymous function's name, for a stack's
    /// frames only (no `name`): where it was assigned (`retry.next = …`:
    /// `retry.next`, `o[k]`: `o.<computed>`), the variable an array of it
    /// was declared as.
    #[serde(default)]
    pub guessed_name: Option<String>,
}

/// Parameter pattern (simple name or destructuring).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ParamPattern {
    Ident(String),
    ObjectDestructure(Vec<DestructureField>),
    ArrayDestructure(Vec<Option<ParamPattern>>),
    Rest(String),
    DefaultValue {
        pattern: Box<ParamPattern>,
        default: Expr,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DestructureField {
    pub key: String,
    pub alias: Option<String>,
    pub default: Option<Expr>,
    /// (subnet patch) A pattern the property is destructured into, in place
    /// of a name: `{ a: { b }, c: [d] }`.
    #[serde(default)]
    pub pattern: Option<Box<ParamPattern>>,
    /// (subnet patch) `...rest` (named by `key`): the properties not taken.
    #[serde(default)]
    pub rest: bool,
    /// (0022) A computed key's expression (`{ [k]: v }`), evaluated in its
    /// turn (`key` is then unused, the binding is `alias` or `pattern`).
    #[serde(default)]
    pub key_expr: Option<Box<Expr>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Statement {
    VariableDecl {
        kind: VarKind,
        declarations: Vec<VarDeclarator>,
        span: Span,
    },
    Expression {
        expr: Expr,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    If {
        test: Expr,
        consequent: Vec<Statement>,
        alternate: Option<Vec<Statement>>,
        span: Span,
    },
    While {
        test: Expr,
        body: Vec<Statement>,
        span: Span,
    },
    ForOf {
        binding: ForBinding,
        iterable: Expr,
        body: Vec<Statement>,
        span: Span,
        /// (subnet patch) `for (var x of …)`: the binding is the function's,
        /// not the loop's.
        #[serde(default)]
        is_var: bool,
        /// (subnet patch) `for (const x of …)`: the binding can't be assigned.
        #[serde(default)]
        is_const: bool,
        /// (subnet patch) `for await (… of …)`: an async iterator's results
        /// (an async generator's), or a sync iterator's values, awaited.
        #[serde(default)]
        is_await: bool,
    },
    For {
        init: Option<Box<Statement>>,
        test: Option<Expr>,
        update: Option<Expr>,
        body: Vec<Statement>,
        span: Span,
    },
    Block {
        body: Vec<Statement>,
        span: Span,
    },
    Throw {
        value: Expr,
        span: Span,
    },
    TryCatch {
        try_body: Vec<Statement>,
        catch_param: Option<String>,
        catch_body: Vec<Statement>,
        finally_body: Option<Vec<Statement>>,
        /// (subnet patch) Whether it has a `catch` clause at all.
        #[serde(default)]
        has_catch: bool,
        span: Span,
    },
    Break {
        /// (subnet patch) `break label`.
        #[serde(default)]
        label: Option<String>,
        span: Span,
    },
    Continue {
        /// (subnet patch) `continue label`.
        #[serde(default)]
        label: Option<String>,
        span: Span,
    },
    /// (subnet patch) `label: body`: a loop `break label`/`continue label`
    /// go to, or any other statement `break label` leaves.
    Labeled {
        label: String,
        body: Box<Statement>,
        span: Span,
    },
    FunctionDecl {
        func_index: usize,
        span: Span,
    },
    Switch {
        discriminant: Expr,
        cases: Vec<SwitchCase>,
        span: Span,
    },
    DoWhile {
        body: Vec<Statement>,
        test: Expr,
        span: Span,
    },
    ClassDecl {
        name: String,
        super_class: Option<Box<Expr>>,
        constructor: Option<Box<FunctionDef>>,
        /// (0024) Its methods, fields and static blocks, in source order.
        members: Vec<ClassMember>,
        span: Span,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassMethod {
    pub name: String,
    pub func: FunctionDef,
    /// (subnet patch) A method, a getter or a setter.
    #[serde(default)]
    pub kind: MethodKind,
    /// (subnet patch) A computed name (`[Symbol.iterator]() {}`), evaluated.
    #[serde(default)]
    pub key_expr: Option<Box<Expr>>,
    /// (0024) A private method's (`#m() {}`) key.
    #[serde(default)]
    pub private: Option<String>,
}

/// (0024) A class's member, in source order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassMember {
    pub is_static: bool,
    pub kind: ClassMemberKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClassMemberKind {
    Method(ClassMethod),
    /// `x = v;`, `x;`, `[k] = v;`, `#x = v;` (`static` ones too).
    Field { key: ClassKey, value: Option<Expr> },
    /// `static { … }`.
    StaticBlock(Vec<Statement>),
}

/// (0024) A field's key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClassKey {
    Name(String),
    Computed(Box<Expr>),
    /// A private name, by its key (see `value::private_name_key`).
    Private(String),
}

/// (subnet patch) What a class member (or an object literal's accessor) is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MethodKind {
    #[default]
    Method,
    Get,
    Set,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchCase {
    pub test: Option<Expr>,
    pub consequent: Vec<Statement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ForBinding {
    Ident(String),
    Destructure(ParamPattern),
    /// (subnet patch) Existing bindings (or members) assigned each
    /// iteration: `for (x of xs)`, `for ([k, v] of entries)`.
    Assign(AssignPattern),
}

/// (subnet patch) Where a destructuring assignment puts what it takes:
/// `[a, b] = …`, `({ x, y: z, ...o } = …)`, nested, with defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AssignPattern {
    /// A name, `o.p` or `o[k]`.
    Target(Expr),
    /// `target = default` (when what it takes is `undefined`).
    Default { target: Box<AssignPattern>, default: Expr },
    /// `[a, , b, ...rest]`.
    Array { elems: Vec<Option<AssignPattern>>, rest: Option<Box<AssignPattern>> },
    /// `{ a, b: c, [k]: d, ...rest }`.
    Object { props: Vec<(AssignKey, AssignPattern)>, rest: Option<Box<AssignPattern>> },
}

/// (subnet patch) A key of an object assignment pattern.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AssignKey {
    Static(String),
    Computed(Expr),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum VarKind {
    Const,
    Let,
    Var,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VarDeclarator {
    pub pattern: AssignTarget,
    pub init: Option<Expr>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AssignTarget {
    Ident(String),
    ObjectDestructure(Vec<DestructureField>),
    ArrayDestructure(Vec<Option<AssignTarget>>),
    /// (subnet patch) `...rest`, last in an array pattern.
    Rest(String),
    /// (subnet patch) Any other pattern: nested, with defaults and rests.
    Pattern(ParamPattern),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Expr {
    // Literals
    NumberLit(f64),
    /// (0025) `123n`, by its decimal digits.
    BigIntLit(String),
    /// (0025) A tagged template's strings: one frozen array per `site`
    /// (the same each time it is evaluated), with its `raw` strings.
    TemplateObject {
        site: usize,
        cooked: Vec<Option<String>>,
        raw: Vec<String>,
    },
    StringLit(String),
    BoolLit(bool),
    NullLit,
    UndefinedLit,
    TemplateLit {
        quasis: Vec<String>,
        exprs: Vec<Expr>,
    },
    RegExpLit {
        pattern: String,
        flags: String,
    },

    // Identifiers
    Ident(String),

    // Compound
    Array(Vec<Option<Expr>>),
    Object(Vec<ObjProperty>),
    Spread(Box<Expr>),

    // Operations
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    Update {
        op: UpdateOp,
        prefix: bool,
        operand: Box<Expr>,
    },
    Logical {
        op: LogicalOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Conditional {
        test: Box<Expr>,
        consequent: Box<Expr>,
        alternate: Box<Expr>,
    },
    Assignment {
        op: AssignOp,
        target: Box<Expr>,
        value: Box<Expr>,
    },
    /// (subnet patch) `pattern = value`: its value is `value`'s.
    DestructureAssign {
        pattern: Box<AssignPattern>,
        value: Box<Expr>,
    },
    Sequence(Vec<Expr>),

    // Access
    Member {
        object: Box<Expr>,
        property: String,
        optional: bool,
        /// (0028) Where its property is (a `TypeError`'s position).
        #[serde(default)]
        pos: u32,
    },
    ComputedMember {
        object: Box<Expr>,
        property: Box<Expr>,
        optional: bool,
        /// (0028) Where its key is.
        #[serde(default)]
        pos: u32,
    },

    // Calls
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        optional: bool,
        /// (0026) Where V8 says the call is (the callee's name, a method's
        /// property): an error's `stack` names it.
        #[serde(default)]
        pos: u32,
    },
    New {
        callee: Box<Expr>,
        args: Vec<Expr>,
        /// (0026) Where it starts (`new`).
        #[serde(default)]
        pos: u32,
    },

    // Functions
    ArrowFunction {
        func_index: usize,
    },
    FunctionExpr {
        func_index: usize,
    },

    // Async
    /// (0027) With where the `await` is (an error's `stack` shows a frame
    /// waiting there).
    Await(Box<Expr>, u32),

    // Generators
    Yield {
        value: Option<Box<Expr>>,
        delegate: bool,
    },

    // Typeof
    TypeOf(Box<Expr>),

    /// (0024) An optional chain (`a?.b.c`): a `?.` on a nullish value ends
    /// all of it, as `undefined`.
    Chain(Box<Expr>),
    /// (0024) Where a constructor with TypeScript's parameter properties
    /// defines its class's instance fields: after assigning them.
    InitFields,
    /// (0024) `delete o.k`, `delete o[k]` (the operand a member).
    Delete(Box<Expr>),
    /// (0024) The keys `for (k in o)` visits: `o`'s enumerable string keys,
    /// own and inherited.
    ForInKeys(Box<Expr>),

    /// (0024) A class's private name (`#x` in `this.#x`, `#x in o`), by its
    /// key: a symbol no listing of keys shows.
    PrivateName(String),
    /// (0028) `new.target`.
    NewTarget,

    // Classes
    ClassExpr {
        name: Option<String>,
        super_class: Option<Box<Expr>>,
        constructor: Option<Box<FunctionDef>>,
        /// (0024) Its methods, fields and static blocks, in source order.
        members: Vec<ClassMember>,
        /// (0025) The name it gets by where it stands (`const A = class {}`).
        #[serde(default)]
        inferred: Option<String>,
        /// (0025) Where it is in the source.
        #[serde(default)]
        span: Span,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjProperty {
    pub kind: PropKind,
    pub key: String,
    pub value: Expr,
    pub computed: bool,
    /// (subnet patch) A computed key's expression (`{ [k]: v }`).
    #[serde(default)]
    pub key_expr: Option<Box<Expr>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum PropKind {
    Init,
    Get,
    Set,
    Method,
    Shorthand,
    Spread,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Eq,
    Neq,
    StrictEq,
    StrictNeq,
    Lt,
    Lte,
    Gt,
    Gte,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Ushr,
    In,
    InstanceOf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
    Void,
    /// (0025) `+x` (a BigInt is a `TypeError`).
    Plus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum UpdateOp {
    Increment,
    Decrement,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum LogicalOp {
    And,
    Or,
    NullishCoalescing,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    RemAssign,
    PowAssign,
    BitAndAssign,
    BitOrAssign,
    BitXorAssign,
    ShlAssign,
    ShrAssign,
    UshrAssign,
    NullishAssign,
    AndAssign,
    OrAssign,
}
