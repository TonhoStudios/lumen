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
    pub(crate) body: std::sync::Arc<[Stmt]>,
    pub(crate) is_async: bool,
    /// Byte offset of the body in its script, for error messages.
    pub(crate) offset: usize,
}

/// Element inside an array literal (`[a, ...b]`).
#[derive(Debug, Clone)]
pub(crate) enum ArrayItem {
    Hole,
    Expr(Expr),
    Spread(Expr),
}

/// Property entry inside an object literal (`{ a: 1, ...obj }`).
#[derive(Debug, Clone)]
pub(crate) enum ObjectProp {
    KeyValue(String, Expr),
    Computed(Expr, Expr),
    Spread(Expr),
    /// `get name() {}` (`is_setter` false) or `set name(v) {}`; the key is computed when
    /// written as `get [expr]() {}`.
    Accessor {
        key: AccessorKey,
        is_setter: bool,
        function: Expr,
    },
}

/// Key of an accessor in an object literal.
#[derive(Debug, Clone)]
pub(crate) enum AccessorKey {
    Named(String),
    Computed(Expr),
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
        is_var: bool,
    },
    VarDeclList(Vec<Stmt>),
    FnDecl {
        name: String,
        params: Vec<String>,
        body: std::sync::Arc<[Stmt]>,
        is_async: bool,
        /// Byte offset of the body in its script, for error messages.
        offset: usize,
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
    DoWhile {
        body: Box<Stmt>,
        cond: Expr,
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
    ForIn {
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
    Labeled {
        label: String,
        body: Box<Stmt>,
    },
    Break(Option<String>),
    Continue(Option<String>),
    Expr(Expr),
    Empty,
}

/// Visit function-scoped declarations even in branches that never execute.
/// Nested functions and classes start separate declaration environments.
pub(crate) fn visit_var_names(stmts: &[Stmt], mut visit: impl FnMut(&str)) {
    let mut pending: Vec<_> = stmts.iter().collect();
    while let Some(stmt) = pending.pop() {
        match stmt {
            Stmt::VarDecl {
                pattern,
                is_var: true,
                ..
            } => pattern.visit_names(&mut visit),
            Stmt::Block(list) | Stmt::VarDeclList(list) => pending.extend(list),
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                pending.push(then_branch);
                pending.extend(else_branch.as_deref());
            }
            Stmt::Switch { cases, .. } => {
                for case in cases {
                    pending.extend(&case.body);
                }
            }
            Stmt::For { init, body, .. } => {
                pending.extend(init.as_deref());
                pending.push(body);
            }
            Stmt::While { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::Labeled { body, .. }
            | Stmt::ForOf { body, .. }
            | Stmt::ForIn { body, .. } => pending.push(body),
            Stmt::Try {
                try_block,
                catch_block,
                finally_block,
                ..
            } => {
                pending.extend(try_block);
                pending.extend(catch_block.iter().flatten());
                pending.extend(finally_block.iter().flatten());
            }
            _ => {}
        }
    }
}

impl BindingPattern {
    fn visit_names(&self, visit: &mut impl FnMut(&str)) {
        match self {
            Self::Ident(name) => visit(name),
            Self::Array(items) => {
                for item in items {
                    match item {
                        ArrayPatternElem::Hole => {}
                        ArrayPatternElem::Elem { pattern, .. } => pattern.visit_names(visit),
                        ArrayPatternElem::Rest(pattern) => pattern.visit_names(visit),
                    }
                }
            }
            Self::Object(props) => {
                for prop in props {
                    match prop {
                        ObjectPatternProp::Rest(name) => visit(name),
                        ObjectPatternProp::Prop { pattern, .. } => pattern.visit_names(visit),
                    }
                }
            }
        }
    }
}

/// Unary prefix operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnaryOp {
    Not,
    BitNot,
    Neg,
    Pos,
    Typeof,
    Void,
    Delete,
}

/// Binary arithmetic and comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Pow,
    Mul,
    Div,
    Mod,
    Add,
    Sub,
    Shl,
    Shr,
    UShr,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Instanceof,
    Eq,
    StrictEq,
    Ne,
    StrictNe,
    BitAnd,
    BitXor,
    BitOr,
}

/// Short-circuiting logical operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogicalOp {
    And,
    Or,
    Nullish,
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
    PowAssign,
    DivAssign,
    ModAssign,
    BitAndAssign,
    BitXorAssign,
    BitOrAssign,
    ShlAssign,
    ShrAssign,
    UShrAssign,
    AndAssign,
    OrAssign,
    NullishAssign,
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
    Regex {
        pattern: String,
        flags: String,
    },
    Ident(String),
    This,
    Array(Vec<ArrayItem>),
    Object(Vec<ObjectProp>),
    Function {
        /// The name of a named function expression, bound to the function inside its body.
        name: Option<String>,
        params: Vec<String>,
        body: std::sync::Arc<[Stmt]>,
        is_async: bool,
        /// Byte offset of the body in its script, for error messages.
        offset: usize,
    },
    Class {
        name: Option<String>,
        super_class: Option<Box<Expr>>,
        constructor: Option<ClassMethod>,
        methods: Vec<ClassMethod>,
    },
    Await(Box<Expr>),
    Sequence(Vec<Expr>),
    OptionalMember {
        object: Box<Expr>,
        property: String,
    },
    OptionalIndex {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    OptionalCall {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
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
