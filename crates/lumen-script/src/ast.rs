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
    Ident(crate::JsStr),
    Array(Vec<ArrayPatternElem>),
    Object(Vec<ObjectPatternProp>),
    /// A leaf of a destructuring assignment (`[a, obj.b] = pair`): assigns to an existing
    /// variable or property instead of declaring a binding.
    Target(Box<AssignTarget>),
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
    /// `...target` in a destructuring assignment: assigns the remaining properties.
    RestTarget(Box<AssignTarget>),
    Prop {
        key: String,
        /// A computed key (`{ [k]: v } = obj`), evaluated when binding; `key` is empty then.
        computed: Option<Box<Expr>>,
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

/// Code of one function, shared by every closure made from it.
/// Byte range inside a script's shared source text, used by `Function.prototype.toString()`.
#[derive(Debug, Clone)]
pub(crate) struct SourceSlice {
    pub(crate) source: std::sync::Arc<str>,
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl SourceSlice {
    pub(crate) fn as_str(&self) -> Option<&str> {
        self.source.get(self.start as usize..self.end as usize)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct FnNode {
    /// Declared name, or the one its position gives it (`const f = () => {}`).
    pub(crate) name: String,
    /// Whether `name` is also a variable inside the body (`(function f() {})`).
    pub(crate) binds_name: bool,
    /// Parameter names; a rest parameter is written `...name`.
    pub(crate) params: Vec<crate::JsStr>,
    /// Parameters before the first default or rest one: `Function.prototype.length`.
    pub(crate) length: u32,
    pub(crate) body: std::sync::Arc<[Stmt]>,
    /// Names the body declares with `var`, at any block depth.
    pub(crate) vars: Vec<crate::JsStr>,
    /// The body in the form that can suspend: set for generators, and for async functions
    /// that contain an `await`.
    pub(crate) suspendable: Option<std::sync::Arc<CoList>>,
    pub(crate) is_async: bool,
    pub(crate) is_generator: bool,
    /// Arrow functions use the `this` and `arguments` around them.
    pub(crate) is_arrow: bool,
    /// A method, getter or setter of an object literal or a class: it is not a constructor.
    pub(crate) is_method: bool,
    pub(crate) is_strict: bool,
    pub(crate) uses_arguments: bool,
    /// Byte offset of the body in its script, for error messages.
    pub(crate) offset: u32,
    /// The bytecode of the body, when it was worth compiling.
    pub(crate) compiled: crate::bytecode::Compiled,
    /// Calls made before the body was compiled.
    pub(crate) calls: crate::bytecode::CallCount,
    /// Original source slice for `Function.prototype.toString()`, when parsed from a script.
    pub(crate) source_slice: Option<Box<SourceSlice>>,
}

/// Statements of a body that can suspend, with what they declare.
#[derive(Debug, Clone)]
pub(crate) struct CoList {
    /// Declarations to make when the list is entered (functions, `let` names).
    pub(crate) declarations: Vec<Stmt>,
    pub(crate) statements: Vec<CoStmt>,
}

/// A statement of a body that can suspend. Every `await` and `yield` is a
/// [`CoStmt::Suspend`] of its own: the parser moves them out of expressions, keeping the
/// values computed before them in hidden variables.
#[derive(Debug, Clone)]
pub(crate) enum CoStmt {
    /// Runs without suspending.
    Plain(Stmt),
    Suspend {
        kind: SuspendKind,
        value: Expr,
        /// The hidden variable that receives the result.
        into: Option<String>,
    },
    Block(std::sync::Arc<CoList>),
    If {
        cond: Expr,
        then_branch: std::sync::Arc<CoList>,
        else_branch: Option<std::sync::Arc<CoList>>,
    },
    Loop(std::sync::Arc<CoLoop>),
    Each(std::sync::Arc<CoEach>),
    Switch(std::sync::Arc<CoSwitch>),
    Try(std::sync::Arc<CoTry>),
    Labeled(String, std::sync::Arc<CoList>),
}

/// Why a body suspends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SuspendKind {
    Await,
    Yield,
    /// `yield*`.
    Delegate,
}

/// `while`, `do...while` and `for`.
#[derive(Debug, Clone)]
pub(crate) struct CoLoop {
    pub(crate) labels: Vec<String>,
    /// Computes what `test` reads.
    pub(crate) before_test: std::sync::Arc<CoList>,
    pub(crate) test: Option<Expr>,
    /// `do...while` runs its body before the first test.
    pub(crate) body_first: bool,
    pub(crate) body: std::sync::Arc<CoList>,
    pub(crate) update: std::sync::Arc<CoList>,
    /// Whether each iteration gets its own copy of the variables of the `for` head.
    pub(crate) fresh_scope: bool,
}

/// How the head of `for...in` or `for...of` takes each value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoopBinding {
    /// `let`: a new binding of its own in each iteration.
    Let,
    /// `const`: a new binding of its own in each iteration.
    Const,
    /// `var`: the function-scoped variable.
    Var,
    /// No declaration: assigns to existing variables or properties, so every leaf of the
    /// pattern is a [`BindingPattern::Target`] or an [`ObjectPatternProp::RestTarget`].
    Assign,
}

/// `for...of`, `for await...of` and `for...in`.
#[derive(Debug, Clone)]
pub(crate) struct CoEach {
    pub(crate) labels: Vec<String>,
    pub(crate) pattern: BindingPattern,
    pub(crate) binding: LoopBinding,
    pub(crate) iterable: Expr,
    pub(crate) body: std::sync::Arc<CoList>,
    pub(crate) is_await: bool,
    /// `for...in`: goes over the keys of the object.
    pub(crate) over_keys: bool,
}

/// `switch`: the statements of all cases in one list, and where each case starts in it.
#[derive(Debug, Clone)]
pub(crate) struct CoSwitch {
    pub(crate) discriminant: Expr,
    pub(crate) cases: Vec<(Option<Expr>, usize)>,
    pub(crate) body: std::sync::Arc<CoList>,
}

#[derive(Debug, Clone)]
pub(crate) struct CoTry {
    pub(crate) block: std::sync::Arc<CoList>,
    pub(crate) catch_param: Option<crate::JsStr>,
    pub(crate) catch_block: Option<std::sync::Arc<CoList>>,
    pub(crate) finally_block: Option<std::sync::Arc<CoList>>,
}

/// Method definition inside a `class` declaration or expression.
#[derive(Debug, Clone)]
pub(crate) struct ClassMethod {
    pub(crate) name: String,
    pub(crate) function: std::sync::Arc<FnNode>,
    /// `static` members belong to the class itself instead of its prototype.
    pub(crate) is_static: bool,
    pub(crate) kind: ClassMethodKind,
    /// Key of a computed member (`[Symbol.iterator]() {}`); `name` is empty then.
    pub(crate) computed_key: Option<Box<Expr>>,
}

/// Whether a class member is a plain method or an accessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClassMethodKind {
    Method,
    Getter,
    Setter,
}

/// Members of a class body besides its constructor and methods.
///
/// Field declarations are lowered to assignments on `this`: `field_init` runs on each new
/// instance (before the constructor body of a base class, right after `super()` in a derived
/// class), and `static_init` runs once with the class as `this`, together with `static {}`
/// blocks in source order.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClassInitializers {
    pub(crate) field_init: Option<ClassMethod>,
    pub(crate) static_init: Option<ClassMethod>,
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
    Computed(Box<Expr>, Expr),
    Spread(Expr),
    /// `get name() {}` (`is_setter` false) or `set name(v) {}`; the key is computed when
    /// written as `get [expr]() {}`.
    Accessor {
        key: AccessorKey,
        is_setter: bool,
        function: Box<Expr>,
    },
}

/// Key of an accessor in an object literal.
#[derive(Debug, Clone)]
pub(crate) enum AccessorKey {
    Named(String),
    Computed(Box<Expr>),
}

/// A `class` declaration. Kept behind a pointer: statements are stored by value in every
/// body, and classes are rare next to them.
#[derive(Debug, Clone)]
pub(crate) struct ClassDecl {
    pub(crate) name: String,
    pub(crate) super_class: Option<Expr>,
    pub(crate) constructor: Option<ClassMethod>,
    pub(crate) methods: Vec<ClassMethod>,
    pub(crate) initializers: ClassInitializers,
}

/// A `class` expression, behind a pointer for the same reason as [`ClassDecl`].
#[derive(Debug, Clone)]
pub(crate) struct ClassExpr {
    pub(crate) name: Option<String>,
    /// The name its position gives an anonymous class; not a variable inside it.
    pub(crate) inferred_name: String,
    pub(crate) super_class: Option<Box<Expr>>,
    pub(crate) constructor: Option<ClassMethod>,
    pub(crate) methods: Vec<ClassMethod>,
    pub(crate) initializers: ClassInitializers,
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
        init: Option<Box<Expr>>,
        is_var: bool,
    },
    VarDeclList(Vec<Stmt>),
    FnDecl(std::sync::Arc<FnNode>),
    ClassDecl(Box<ClassDecl>),
    Block(Vec<Stmt>),
    If {
        cond: Expr,
        then_branch: Box<Stmt>,
        else_branch: Option<Box<Stmt>>,
    },
    Switch {
        discriminant: Expr,
        cases: Box<[SwitchCase]>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    /// `with (object) body`: names in `body` are looked up on `object` first.
    With {
        object: Expr,
        body: Box<Stmt>,
    },
    DoWhile {
        body: Box<Stmt>,
        cond: Expr,
    },
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Box<Expr>>,
        update: Option<Box<Expr>>,
        body: Box<Stmt>,
        /// Whether the head declares `let` variables that functions in the loop may capture:
        /// each iteration then gets its own copy of them.
        fresh_scope: bool,
    },
    ForOf {
        pattern: BindingPattern,
        binding: LoopBinding,
        iterable: Box<Expr>,
        body: Box<Stmt>,
        is_await: bool,
    },
    ForIn {
        pattern: BindingPattern,
        binding: LoopBinding,
        iterable: Box<Expr>,
        body: Box<Stmt>,
    },
    Return(Option<Expr>),
    Throw(Expr),
    Try {
        try_block: Box<[Stmt]>,
        catch_param: Option<crate::JsStr>,
        catch_block: Option<Box<[Stmt]>>,
        finally_block: Option<Box<[Stmt]>>,
    },
    Labeled {
        label: String,
        body: Box<Stmt>,
    },
    Break(Option<String>),
    Continue(Option<String>),
    Expr(Expr),
    Empty,
    ImportDecl {
        specifiers: Vec<ImportSpecifier>,
        source: String,
        /// The `type` of the import attributes (`with { type: "json" }`).
        module_type: Option<Box<str>>,
    },
    ExportDecl {
        stmt: Box<Stmt>,
        names: Vec<ExportSpecifier>,
    },
    ExportDefault(Box<Expr>),
    ExportNamed {
        specifiers: Vec<ExportSpecifier>,
        source: Option<String>,
        module_type: Option<Box<str>>,
    },
    ExportAll {
        source: String,
        alias: Option<String>,
        module_type: Option<Box<str>>,
    },
}

/// A single ES module import specifier.
#[derive(Debug, Clone)]
pub(crate) enum ImportSpecifier {
    Default(String),
    Namespace(String),
    Named { imported: String, local: String },
}

/// A single ES module export specifier (`local as exported`).
#[derive(Debug, Clone)]
pub(crate) struct ExportSpecifier {
    pub(crate) local: String,
    pub(crate) exported: String,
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
            Stmt::ExportDecl { stmt, .. } => pending.push(stmt),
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
            | Stmt::With { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::Labeled { body, .. } => pending.push(body),
            Stmt::ForOf {
                pattern,
                binding,
                body,
                ..
            }
            | Stmt::ForIn {
                pattern,
                binding,
                body,
                ..
            } => {
                if *binding == LoopBinding::Var {
                    pattern.visit_names(&mut visit);
                }
                pending.push(body);
            }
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
    pub(crate) fn visit_names(&self, visit: &mut impl FnMut(&str)) {
        match self {
            Self::Ident(name) => visit(name),
            // Assignment targets name existing bindings; they declare nothing.
            Self::Target(_) => {}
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
                        ObjectPatternProp::RestTarget(_) => {}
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
    Ident(crate::ident::Ident),
    Member {
        object: Box<Expr>,
        property: String,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    /// `super.prop = value`.
    SuperMember {
        property: String,
    },
    /// `super[expr] = value`.
    SuperIndex(Box<Expr>),
    /// `[a, b] = value` or `({ a, b: c } = value)`.
    Pattern(Box<BindingPattern>),
}

/// The texts of one tagged template in the source.
#[derive(Debug, Clone)]
pub(crate) struct TemplateStrings {
    cooked: Vec<String>,
    raw: Vec<String>,
    /// The array passed to the tag: every evaluation of the same template passes the same one,
    /// which libraries rely on to cache what they compile from it.
    object: std::sync::OnceLock<crate::ScriptValue>,
}

impl TemplateStrings {
    pub(crate) const fn new(cooked: Vec<String>, raw: Vec<String>) -> Self {
        Self {
            cooked,
            raw,
            object: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn into_cooked(self) -> Vec<String> {
        self.cooked
    }

    /// The strings array of this template, with its `raw` property.
    pub(crate) fn object(&self) -> crate::ScriptValue {
        let array = |texts: &[String]| {
            crate::JsArray::from(
                texts
                    .iter()
                    .cloned()
                    .map(|s| crate::ScriptValue::String(s.into()))
                    .collect::<Vec<_>>(),
            )
        };
        self.object
            .get_or_init(|| {
                let strings = array(&self.cooked);
                strings.set_named_property("raw", crate::ScriptValue::Array(array(&self.raw)));
                crate::ScriptValue::Array(strings)
            })
            .clone()
    }
}

/// Expression node in the script AST.
#[derive(Debug, Clone)]
pub(crate) enum Expr {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    BigInt(std::sync::Arc<crate::bigint::BigInt>),
    Str(crate::JsStr),
    Regex {
        pattern: Box<str>,
        flags: Box<str>,
    },
    Ident(crate::ident::Ident),
    This,
    /// `` `a${b}c` ``: one more string than expressions.
    Template {
        strings: Box<[String]>,
        exprs: Box<[Expr]>,
    },
    /// The first argument of a tagged template call.
    TemplateObject(std::sync::Arc<TemplateStrings>),
    Array(Vec<ArrayItem>),
    Object(Vec<ObjectProp>),
    Function(std::sync::Arc<FnNode>),
    Class(Box<ClassExpr>),
    Await(Box<Expr>),
    /// `yield value`, or `yield* iterable` when `delegate` is set.
    Yield {
        value: Box<Expr>,
        delegate: bool,
    },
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
    /// `new.target`: the constructor `new` was applied to, or `undefined` in a plain call.
    NewTarget,
    ImportMeta,
    /// `import(specifier, options)`.
    ImportCall(Box<Expr>, Option<Box<Expr>>),
    SuperMember {
        property: String,
    },
    /// `super[key]`.
    SuperIndex(Box<Expr>),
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

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    /// The tree keeps every node of every script for as long as its code can run, and lists
    /// of nodes hold them by value: a node that grows makes every script page take more memory.
    /// Rare, large variants are kept behind a pointer instead.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn syntax_tree_nodes_stay_small() {
        assert!(
            size_of::<super::Expr>() <= 48,
            "Expr is {} bytes",
            size_of::<super::Expr>()
        );
        assert!(
            size_of::<super::Stmt>() <= 72,
            "Stmt is {} bytes",
            size_of::<super::Stmt>()
        );
        assert!(size_of::<super::CallArg>() <= 56);
        assert!(size_of::<super::ObjectProp>() <= 72);
        assert!(size_of::<super::ArrayItem>() <= 56);
        assert!(size_of::<super::CoStmt>() <= 80);
    }
}
