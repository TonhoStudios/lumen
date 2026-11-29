#![forbid(unsafe_code)]

//! Compact AST definitions for `lumen-script`.

/// Complete parsed script program.
#[derive(Debug, Clone)]
pub(crate) struct Program {
    pub(crate) statements: Vec<Stmt>,
}

/// Binding pattern for variable declarations and `for..of` targets.
#[derive(Debug, Clone)]
pub(crate) enum BindingPattern {
    Ident(String),
    Array(Vec<ArrayPatternElem>),
    Object(Vec<ObjectPatternProp>),
}

/// Single element slot inside an array destructuring pattern.
#[derive(Debug, Clone)]
pub(crate) enum ArrayPatternElem {
    Hole,
    Rest(Box<BindingPattern>),
    Elem {
        pattern: BindingPattern,
        default: Option<Expr>,
    },
}

/// Single property entry inside an object destructuring pattern.
#[derive(Debug, Clone)]
pub(crate) enum ObjectPatternProp {
    Rest(String),
    Prop {
        key: String,
        pattern: BindingPattern,
        default: Option<Expr>,
    },
}

/// Single `case expr:` or `default:` clause inside a `switch` statement.
#[derive(Debug, Clone)]
pub(crate) struct SwitchCase {
    pub(crate) test: Option<Expr>,
    pub(crate) body: Vec<Stmt>,
}

/// Method definition inside a `class` declaration or expression.
#[derive(Debug, Clone)]
pub(crate) struct ClassMethod {
    pub(crate) name: String,
    pub(crate) params: Vec<String>,
    pub(crate) body: Vec<Stmt>,
    pub(crate) is_async: bool,
}

/// Element inside an array literal (`[a, ...b]`).
#[derive(Debug, Clone)]
pub(crate) enum ArrayItem {
    Expr(Expr),
    Spread(Expr),
}

/// Property entry inside an object literal (`{ a: 1, ...obj }`).
#[derive(Debug, Clone)]
pub(crate) enum ObjectProp {
    KeyValue(String, Expr),
    Spread(Expr),
}

/// Argument inside a function/constructor call (`fn(a, ...rest)`).
#[derive(Debug, Clone)]
pub(crate) enum CallArg {
    Expr(Expr),
    Spread(Expr),
}

/// Statement node in the script AST.
#[derive(Debug, Clone)]
pub(crate) enum Stmt {
    VarDecl {
        pattern: BindingPattern,
        init: Option<Expr>,
    },
    FnDecl {
        name: String,
        params: Vec<String>,
        body: Vec<Stmt>,
        is_async: bool,
    },
    ClassDecl {
        name: String,
        super_class: Option<Expr>,
        constructor: Option<ClassMethod>,
        methods: Vec<ClassMethod>,
    },
    Block(Vec<Stmt>),
    If {
        cond: Expr,
        then_branch: Box<Stmt>,
        else_branch: Option<Box<Stmt>>,
    },
    Switch {
        discriminant: Expr,
        cases: Vec<SwitchCase>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        update: Option<Expr>,
        body: Box<Stmt>,
    },
    ForOf {
        pattern: BindingPattern,
        iterable: Expr,
        body: Box<Stmt>,
    },
    Return(Option<Expr>),
    Throw(Expr),
    Try {
        try_block: Vec<Stmt>,
        catch_param: Option<String>,
        catch_block: Option<Vec<Stmt>>,
        finally_block: Option<Vec<Stmt>>,
    },
    Break,
    Continue,
    Expr(Expr),
    Empty,
}

/// Unary prefix operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnaryOp {
    Not,
    Neg,
    Pos,
    Typeof,
}

/// Binary arithmetic and comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Mul,
    Div,
    Mod,
    Add,
    Sub,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    StrictEq,
    Ne,
    StrictNe,
}

/// Short-circuiting logical operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogicalOp {
    And,
    Or,
}

/// Increment/decrement operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateOp {
    Inc,
    Dec,
}

/// Assignment operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
}

/// Valid left-hand-side assignment targets.
#[derive(Debug, Clone)]
pub(crate) enum AssignTarget {
    Ident(String),
    Member { object: Box<Expr>, property: String },
    Index { object: Box<Expr>, index: Box<Expr> },
}

/// Expression node in the script AST.
#[derive(Debug, Clone)]
pub(crate) enum Expr {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Ident(String),
    This,
    Array(Vec<ArrayItem>),
    Object(Vec<ObjectProp>),
    Function {
        params: Vec<String>,
        body: Vec<Stmt>,
        is_async: bool,
    },
    Class {
        name: Option<String>,
        super_class: Option<Box<Expr>>,
        constructor: Option<ClassMethod>,
        methods: Vec<ClassMethod>,
    },
    Await(Box<Expr>),
    Member {
        object: Box<Expr>,
        property: String,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    New {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    SuperCall(Vec<CallArg>),
    SuperMember {
        property: String,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Update {
        target: AssignTarget,
        op: UpdateOp,
        prefix: bool,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Logical {
        op: LogicalOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    Assign {
        target: AssignTarget,
        op: AssignOp,
        value: Box<Expr>,
    },
}
