#![forbid(unsafe_code)]

//! Rewrites the bodies of generators and async functions so they can suspend.
//!
//! The interpreter walks the syntax tree on the native stack, so it cannot stop in the middle
//! of an expression and come back later. This pass moves every `await` and `yield` out of the
//! expression holding it: `f(a(), await b())` becomes `%0 = a(); %1 = await b(); f(%0, %1)`.
//! The values computed before the suspension go to hidden variables, so the order of
//! evaluation stays the one the source has. What cannot suspend stays an ordinary statement.
//!
//! `vm::coroutines` runs the result.

use std::sync::Arc;

use crate::ast::{
    ArrayItem, AssignOp, AssignTarget, BinaryOp, BindingPattern, CallArg, CoEach, CoList, CoLoop,
    CoStmt, CoSwitch, CoTry, Expr, LogicalOp, ObjectProp, Stmt, SuspendKind, UnaryOp,
};

/// The suspendable form of a function body: `None` for an async function that never awaits,
/// which runs like any other function.
pub(crate) fn lower_body(body: &[Stmt], is_async: bool, is_generator: bool) -> Option<Arc<CoList>> {
    if !is_generator && !body.iter().any(stmt_suspends) {
        return None;
    }
    let mut lowering = Lowering {
        is_async_generator: is_async && is_generator,
        next_temp: 0,
        labels: Vec::new(),
    };
    Some(lowering.list(body))
}

struct Lowering {
    is_async_generator: bool,
    next_temp: usize,
    /// Labels written directly before the statement being lowered.
    labels: Vec<String>,
}

/// Whether running `stmt` can suspend the function it belongs to.
fn stmt_suspends(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::VarDecl { init, .. } => init.as_deref().is_some_and(suspends),
        Stmt::VarDeclList(list) | Stmt::Block(list) => list.iter().any(stmt_suspends),
        Stmt::If {
            cond,
            then_branch,
            else_branch,
        } => {
            suspends(cond)
                || stmt_suspends(then_branch)
                || else_branch.as_deref().is_some_and(stmt_suspends)
        }
        Stmt::Switch {
            discriminant,
            cases,
        } => {
            suspends(discriminant)
                || cases.iter().any(|case| {
                    case.test.as_ref().is_some_and(suspends) || case.body.iter().any(stmt_suspends)
                })
        }
        Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
            suspends(cond) || stmt_suspends(body)
        }
        Stmt::For {
            init,
            cond,
            update,
            body,
            ..
        } => {
            init.as_deref().is_some_and(stmt_suspends)
                || cond.as_deref().is_some_and(suspends)
                || update.as_deref().is_some_and(suspends)
                || stmt_suspends(body)
        }
        Stmt::ForOf {
            iterable,
            body,
            is_await,
            ..
        } => *is_await || suspends(iterable) || stmt_suspends(body),
        Stmt::ForIn { iterable, body, .. } => suspends(iterable) || stmt_suspends(body),
        Stmt::Return(Some(expr)) | Stmt::Throw(expr) | Stmt::Expr(expr) => suspends(expr),
        Stmt::Try {
            try_block,
            catch_block,
            finally_block,
            ..
        } => {
            try_block.iter().any(stmt_suspends)
                || catch_block.iter().flatten().any(stmt_suspends)
                || finally_block.iter().flatten().any(stmt_suspends)
        }
        Stmt::Labeled { body, .. } => stmt_suspends(body),
        _ => false,
    }
}

const fn arg_expr(arg: &CallArg) -> &Expr {
    let (CallArg::Expr(expr) | CallArg::Spread(expr)) = arg;
    expr
}

fn args_suspend(args: &[CallArg]) -> bool {
    args.iter().any(|arg| suspends(arg_expr(arg)))
}

fn target_suspends(target: &AssignTarget) -> bool {
    match target {
        AssignTarget::Ident(_) | AssignTarget::Pattern(_) | AssignTarget::SuperMember { .. } => {
            false
        }
        AssignTarget::SuperIndex(index) => suspends(index),
        AssignTarget::Member { object, .. } => suspends(object),
        AssignTarget::Index { object, index } => suspends(object) || suspends(index),
    }
}

/// Whether evaluating `expr` can suspend; functions inside it suspend on their own.
fn suspends(expr: &Expr) -> bool {
    match expr {
        Expr::Await(_) | Expr::Yield { .. } => true,
        Expr::Template { exprs, .. } => exprs.iter().any(suspends),
        Expr::Sequence(exprs) => exprs.iter().any(suspends),
        Expr::Array(items) => items.iter().any(|item| match item {
            ArrayItem::Hole => false,
            ArrayItem::Expr(expr) | ArrayItem::Spread(expr) => suspends(expr),
        }),
        Expr::Object(props) => props.iter().any(|prop| match prop {
            ObjectProp::KeyValue(_, value) | ObjectProp::Spread(value) => suspends(value),
            ObjectProp::Computed(key, value) => suspends(key) || suspends(value),
            ObjectProp::Accessor { .. } => false,
        }),
        Expr::OptionalMember { object, .. } | Expr::Member { object, .. } => suspends(object),
        Expr::OptionalIndex { object, index } | Expr::Index { object, index } => {
            suspends(object) || suspends(index)
        }
        Expr::OptionalCall { callee, args }
        | Expr::Call { callee, args }
        | Expr::New { callee, args } => suspends(callee) || args_suspend(args),
        Expr::SuperCall(args) => args_suspend(args),
        Expr::ImportCall(expr, options) => {
            suspends(expr) || options.as_deref().is_some_and(suspends)
        }
        Expr::SuperIndex(expr) | Expr::Unary { expr, .. } => suspends(expr),
        Expr::Update { target, .. } => target_suspends(target),
        Expr::Binary { left, right, .. } | Expr::Logical { left, right, .. } => {
            suspends(left) || suspends(right)
        }
        Expr::Ternary {
            cond,
            then_expr,
            else_expr,
        } => suspends(cond) || suspends(then_expr) || suspends(else_expr),
        Expr::Assign { target, value, .. } => target_suspends(target) || suspends(value),
        _ => false,
    }
}

/// Whether `expr` can be evaluated after a suspension instead of before it, as the receiver of
/// a call: it has no effects of its own. Keeping it in place keeps writes to it visible.
fn is_stable(expr: &Expr) -> bool {
    match expr {
        Expr::Ident(_) => true,
        Expr::Member { object, .. } => is_stable(object),
        _ => is_constant(expr),
    }
}

/// Whether `expr` has the same value at any time.
const fn is_constant(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Undefined
            | Expr::Null
            | Expr::Bool(_)
            | Expr::Number(_)
            | Expr::BigInt(_)
            | Expr::Str(_)
            | Expr::This
            | Expr::Function(_)
            | Expr::TemplateObject(_)
    )
}

fn assign(name: &str, value: Expr) -> CoStmt {
    CoStmt::Plain(Stmt::VarDecl {
        pattern: BindingPattern::Ident(name.to_string().into()),
        init: Some(Box::new(value)),
        is_var: true,
    })
}

fn target_expr(target: &AssignTarget) -> Expr {
    match target.clone() {
        AssignTarget::Ident(name) => Expr::Ident(name),
        AssignTarget::Member { object, property } => Expr::Member { object, property },
        AssignTarget::Index { object, index } => Expr::Index { object, index },
        AssignTarget::SuperMember { property } => Expr::SuperMember { property },
        AssignTarget::SuperIndex(index) => Expr::SuperIndex(index),
        AssignTarget::Pattern(_) => Expr::Undefined,
    }
}

/// The operator a compound assignment applies, for those that always assign.
const fn compound_operator(op: AssignOp) -> Option<BinaryOp> {
    Some(match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::PowAssign => BinaryOp::Pow,
        AssignOp::DivAssign => BinaryOp::Div,
        AssignOp::ModAssign => BinaryOp::Mod,
        AssignOp::BitAndAssign => BinaryOp::BitAnd,
        AssignOp::BitXorAssign => BinaryOp::BitXor,
        AssignOp::BitOrAssign => BinaryOp::BitOr,
        AssignOp::ShlAssign => BinaryOp::Shl,
        AssignOp::ShrAssign => BinaryOp::Shr,
        AssignOp::UShrAssign => BinaryOp::UShr,
        AssignOp::Assign | AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => {
            return None
        }
    })
}

/// The condition under which a short-circuiting operator evaluates its right operand.
fn continues(op: LogicalOp, left: Expr) -> Expr {
    match op {
        LogicalOp::And => left,
        LogicalOp::Or => Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(left),
        },
        LogicalOp::Nullish => Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(left),
            right: Box::new(Expr::Null),
        },
    }
}

fn not_nullish(expr: &Expr) -> Expr {
    Expr::Binary {
        op: BinaryOp::Ne,
        left: Box::new(expr.clone()),
        right: Box::new(Expr::Null),
    }
}

fn plain_list(statements: Vec<CoStmt>) -> Arc<CoList> {
    Arc::new(CoList {
        declarations: Vec::new(),
        statements,
    })
}

/// Adds what `stmt` declares in its own block to `out`, without initial values.
fn declarations(stmt: &Stmt, out: &mut Vec<Stmt>) {
    match stmt {
        Stmt::FnDecl(_) => out.push(stmt.clone()),
        Stmt::VarDecl {
            pattern: pattern @ BindingPattern::Ident(_),
            is_var,
            ..
        } => out.push(Stmt::VarDecl {
            pattern: pattern.clone(),
            init: None,
            is_var: *is_var,
        }),
        Stmt::VarDeclList(list) => {
            for decl in list {
                declarations(decl, out);
            }
        }
        _ => {}
    }
}

type Out = Vec<CoStmt>;

impl Lowering {
    fn temp(&mut self) -> String {
        let name = format!("%{}", self.next_temp);
        self.next_temp += 1;
        name
    }

    fn list(&mut self, stmts: &[Stmt]) -> Arc<CoList> {
        let mut declared = Vec::new();
        let mut statements = Vec::new();
        for stmt in stmts {
            declarations(stmt, &mut declared);
            if !matches!(stmt, Stmt::FnDecl(_)) {
                self.stmt(stmt, &mut statements);
            }
        }
        Arc::new(CoList {
            declarations: declared,
            statements,
        })
    }

    /// The body of a branch or loop. A block keeps its own scope through the list it becomes.
    fn branch(&mut self, stmt: &Stmt) -> Arc<CoList> {
        match stmt {
            Stmt::Block(stmts) => self.list(stmts),
            other => self.list(std::slice::from_ref(other)),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn stmt(&mut self, stmt: &Stmt, out: &mut Out) {
        let labels = std::mem::take(&mut self.labels);
        if !stmt_suspends(stmt) {
            // `return x` in an async generator awaits `x`.
            if let (true, Stmt::Return(Some(value))) = (self.is_async_generator, stmt) {
                let value = self.suspend(SuspendKind::Await, value.clone(), out);
                out.push(CoStmt::Plain(Stmt::Return(Some(value))));
                return;
            }
            // Labels around it were read by the caller, which keeps them.
            out.push(CoStmt::Plain(stmt.clone()));
            return;
        }
        match stmt {
            Stmt::VarDecl {
                pattern,
                init: Some(init),
                is_var,
            } => {
                let init = self.expr(init, out);
                out.push(CoStmt::Plain(Stmt::VarDecl {
                    pattern: pattern.clone(),
                    init: Some(Box::new(init)),
                    is_var: *is_var,
                }));
            }
            Stmt::VarDeclList(decls) => {
                for decl in decls {
                    self.stmt(decl, out);
                }
            }
            Stmt::Expr(Expr::Await(value)) => {
                let value = self.expr(value, out);
                out.push(CoStmt::Suspend {
                    kind: SuspendKind::Await,
                    value,
                    into: None,
                });
            }
            Stmt::Expr(expr) => {
                let expr = self.expr(expr, out);
                if !matches!(expr, Expr::Ident(_)) {
                    out.push(CoStmt::Plain(Stmt::Expr(expr)));
                }
            }
            Stmt::Return(Some(expr)) => {
                let mut expr = self.expr(expr, out);
                if self.is_async_generator {
                    expr = self.suspend(SuspendKind::Await, expr, out);
                }
                out.push(CoStmt::Plain(Stmt::Return(Some(expr))));
            }
            Stmt::Throw(expr) => {
                let expr = self.expr(expr, out);
                out.push(CoStmt::Plain(Stmt::Throw(expr)));
            }
            Stmt::Block(stmts) => {
                let list = self.list(stmts);
                out.push(CoStmt::Block(list));
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let cond = self.expr(cond, out);
                let then_branch = self.branch(then_branch);
                let else_branch = else_branch.as_deref().map(|stmt| self.branch(stmt));
                out.push(CoStmt::If {
                    cond,
                    then_branch,
                    else_branch,
                });
            }
            Stmt::While { cond, body } => self.looped(labels, cond, false, body, out),
            Stmt::DoWhile { body, cond } => self.looped(labels, cond, true, body, out),
            Stmt::For {
                init,
                cond,
                update,
                body,
                fresh_scope,
            } => {
                // The variables of the head live in a scope around the loop.
                let mut statements = Vec::new();
                if let Some(init) = init {
                    self.stmt(init, &mut statements);
                }
                let (before_test, test) = self.condition(cond.as_deref());
                let body = self.branch(body);
                let mut steps = Vec::new();
                if let Some(update) = update {
                    let update = self.expr(update, &mut steps);
                    steps.push(CoStmt::Plain(Stmt::Expr(update)));
                }
                statements.push(CoStmt::Loop(Arc::new(CoLoop {
                    labels,
                    before_test,
                    test,
                    body_first: false,
                    body,
                    update: plain_list(steps),
                    fresh_scope: *fresh_scope,
                })));
                out.push(CoStmt::Block(plain_list(statements)));
            }
            Stmt::ForOf {
                pattern,
                binding,
                iterable,
                body,
                is_await,
            } => {
                let iterable = self.expr(iterable, out);
                let body = self.branch(body);
                out.push(CoStmt::Each(Arc::new(CoEach {
                    labels,
                    pattern: pattern.clone(),
                    binding: *binding,
                    iterable,
                    body,
                    is_await: *is_await,
                    over_keys: false,
                })));
            }
            Stmt::ForIn {
                pattern,
                binding,
                iterable,
                body,
            } => {
                let iterable = self.expr(iterable, out);
                let body = self.branch(body);
                out.push(CoStmt::Each(Arc::new(CoEach {
                    labels,
                    pattern: pattern.clone(),
                    binding: *binding,
                    iterable,
                    body,
                    is_await: false,
                    over_keys: true,
                })));
            }
            Stmt::Switch {
                discriminant,
                cases,
            } => {
                let discriminant = self.expr(discriminant, out);
                let mut body = CoList {
                    declarations: Vec::new(),
                    statements: Vec::new(),
                };
                let mut lowered = Vec::with_capacity(cases.len());
                for case in cases {
                    let test = case.test.as_ref().map(|test| self.expr(test, out));
                    lowered.push((test, body.statements.len()));
                    for stmt in &case.body {
                        declarations(stmt, &mut body.declarations);
                        if !matches!(stmt, Stmt::FnDecl(_)) {
                            self.stmt(stmt, &mut body.statements);
                        }
                    }
                }
                out.push(CoStmt::Switch(Arc::new(CoSwitch {
                    discriminant,
                    cases: lowered,
                    body: Arc::new(body),
                })));
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                let node = CoTry {
                    block: self.list(try_block),
                    catch_param: catch_param.clone(),
                    catch_block: catch_block.as_ref().map(|list| self.list(list)),
                    finally_block: finally_block.as_ref().map(|list| self.list(list)),
                };
                out.push(CoStmt::Try(Arc::new(node)));
            }
            Stmt::Labeled { label, body } => {
                self.labels = labels;
                self.labels.push(label.clone());
                let mut statements = Vec::new();
                self.stmt(body, &mut statements);
                out.push(CoStmt::Labeled(label.clone(), plain_list(statements)));
            }
            other => out.push(CoStmt::Plain(other.clone())),
        }
    }

    /// The statements that compute what the test of a loop reads, and the test.
    fn condition(&mut self, cond: Option<&Expr>) -> (Arc<CoList>, Option<Expr>) {
        let mut before = Vec::new();
        let test = cond.map(|cond| self.expr(cond, &mut before));
        (plain_list(before), test)
    }

    fn looped(
        &mut self,
        labels: Vec<String>,
        cond: &Expr,
        body_first: bool,
        body: &Stmt,
        out: &mut Out,
    ) {
        let (before_test, test) = self.condition(Some(cond));
        let body = self.branch(body);
        out.push(CoStmt::Loop(Arc::new(CoLoop {
            labels,
            before_test,
            test,
            body_first,
            body,
            update: plain_list(Vec::new()),
            fresh_scope: false,
        })));
    }

    /// Suspends with `value` and returns the expression that reads the result.
    fn suspend(&mut self, kind: SuspendKind, value: Expr, out: &mut Out) -> Expr {
        let into = self.temp();
        out.push(CoStmt::Suspend {
            kind,
            value,
            into: Some(into.clone()),
        });
        Expr::Ident(into.into())
    }

    /// Computes `value` now, so that a later suspension cannot change it.
    fn save(&mut self, value: Expr, out: &mut Out) -> Expr {
        if is_constant(&value) || matches!(&value, Expr::Ident(name) if name.starts_with('%')) {
            return value;
        }
        let name = self.temp();
        out.push(assign(&name, value));
        Expr::Ident(name.into())
    }

    /// Lowers operands evaluated in order: those before the last one that suspends are saved.
    fn operands(&mut self, exprs: &[&Expr], out: &mut Out) -> Vec<Expr> {
        let last = exprs.iter().rposition(|expr| suspends(expr));
        exprs
            .iter()
            .enumerate()
            .map(|(index, expr)| match last {
                Some(last) if index < last => {
                    let value = self.expr(expr, out);
                    self.save(value, out)
                }
                Some(last) if index == last => self.expr(expr, out),
                _ => (*expr).clone(),
            })
            .collect()
    }

    fn args(&mut self, args: &[CallArg], out: &mut Out) -> Vec<CallArg> {
        let exprs: Vec<&Expr> = args.iter().map(arg_expr).collect();
        self.operands(&exprs, out)
            .into_iter()
            .zip(args)
            .map(|(expr, arg)| match arg {
                CallArg::Expr(_) => CallArg::Expr(expr),
                CallArg::Spread(_) => CallArg::Spread(expr),
            })
            .collect()
    }

    /// The object of a member access, kept as written when it can be read after a suspension.
    fn receiver(&mut self, object: &Expr, later_suspends: bool, out: &mut Out) -> Expr {
        let object = self.expr(object, out);
        if later_suspends && !is_stable(&object) {
            return self.save(object, out);
        }
        object
    }

    /// The callee of a call whose arguments suspend when `later_suspends` is set.
    fn callee(&mut self, callee: &Expr, later_suspends: bool, out: &mut Out) -> Expr {
        match callee {
            Expr::Member { object, property } => Expr::Member {
                object: Box::new(self.receiver(object, later_suspends, out)),
                property: property.clone(),
            },
            Expr::OptionalMember { object, property } => Expr::OptionalMember {
                object: Box::new(self.receiver(object, later_suspends, out)),
                property: property.clone(),
            },
            Expr::Index { object, index } => {
                let later = later_suspends || suspends(index);
                let object = Box::new(self.receiver(object, later, out));
                let mut index = self.expr(index, out);
                if later_suspends {
                    index = self.save(index, out);
                }
                Expr::Index {
                    object,
                    index: Box::new(index),
                }
            }
            Expr::SuperMember { .. } => callee.clone(),
            other => {
                let value = self.expr(other, out);
                if later_suspends && !is_stable(&value) {
                    return self.save(value, out);
                }
                value
            }
        }
    }

    /// Runs `then` only when `cond` holds, and keeps its value in the variable `result`.
    fn when(
        &mut self,
        cond: Expr,
        result: &str,
        out: &mut Out,
        then: impl FnOnce(&mut Self, &mut Out) -> Expr,
    ) {
        let mut statements = Vec::new();
        let value = then(self, &mut statements);
        statements.push(assign(result, value));
        out.push(CoStmt::If {
            cond,
            then_branch: plain_list(statements),
            else_branch: None,
        });
    }

    /// Lowers `expr`: what suspends in it goes to `out`, and the result only reads values.
    #[allow(clippy::too_many_lines)]
    fn expr(&mut self, expr: &Expr, out: &mut Out) -> Expr {
        if !suspends(expr) {
            return expr.clone();
        }
        match expr {
            Expr::Await(value) => {
                let value = self.expr(value, out);
                self.suspend(SuspendKind::Await, value, out)
            }
            Expr::Yield { value, delegate } => {
                let mut value = self.expr(value, out);
                if *delegate {
                    return self.suspend(SuspendKind::Delegate, value, out);
                }
                if self.is_async_generator {
                    value = self.suspend(SuspendKind::Await, value, out);
                }
                self.suspend(SuspendKind::Yield, value, out)
            }
            Expr::Template { strings, exprs } => Expr::Template {
                strings: strings.clone(),
                exprs: self
                    .operands(&exprs.iter().collect::<Vec<_>>(), out)
                    .into_boxed_slice(),
            },
            Expr::Sequence(items) => {
                let mut last = Expr::Undefined;
                for (index, item) in items.iter().enumerate() {
                    last = self.expr(item, out);
                    if index + 1 < items.len() && !matches!(last, Expr::Ident(_)) {
                        out.push(CoStmt::Plain(Stmt::Expr(last.clone())));
                    }
                }
                last
            }
            Expr::Array(items) => {
                let exprs: Vec<&Expr> = items
                    .iter()
                    .map(|item| match item {
                        ArrayItem::Hole => &Expr::Undefined,
                        ArrayItem::Expr(expr) | ArrayItem::Spread(expr) => expr,
                    })
                    .collect();
                let exprs = self.operands(&exprs, out);
                Expr::Array(
                    exprs
                        .into_iter()
                        .zip(items)
                        .map(|(expr, item)| match item {
                            ArrayItem::Hole => ArrayItem::Hole,
                            ArrayItem::Expr(_) => ArrayItem::Expr(expr),
                            ArrayItem::Spread(_) => ArrayItem::Spread(expr),
                        })
                        .collect(),
                )
            }
            Expr::Object(props) => self.object(props, out),
            Expr::Member { .. } | Expr::OptionalMember { .. } | Expr::Index { .. } => {
                self.callee(expr, false, out)
            }
            Expr::OptionalIndex { object, index } => {
                let object = self.expr(object, out);
                let object = self.save(object, out);
                let result = self.temp();
                out.push(assign(&result, Expr::Undefined));
                self.when(not_nullish(&object), &result, out, |this, out| {
                    Expr::Index {
                        object: Box::new(object.clone()),
                        index: Box::new(this.expr(index, out)),
                    }
                });
                Expr::Ident(result.into())
            }
            Expr::Call { callee, args } => {
                let callee = Box::new(self.callee(callee, args_suspend(args), out));
                let args = self.args(args, out);
                Expr::Call { callee, args }
            }
            Expr::OptionalCall { callee, args } => {
                let callee = self.callee(callee, args_suspend(args), out);
                if !args_suspend(args) {
                    return Expr::OptionalCall {
                        callee: Box::new(callee),
                        args: args.clone(),
                    };
                }
                let result = self.temp();
                out.push(assign(&result, Expr::Undefined));
                self.when(not_nullish(&callee), &result, out, |this, out| {
                    Expr::OptionalCall {
                        callee: Box::new(callee.clone()),
                        args: this.args(args, out),
                    }
                });
                Expr::Ident(result.into())
            }
            Expr::New { callee, args } => {
                let mut target = self.expr(callee, out);
                if args_suspend(args) && !is_stable(&target) {
                    target = self.save(target, out);
                }
                Expr::New {
                    callee: Box::new(target),
                    args: self.args(args, out),
                }
            }
            Expr::SuperCall(args) => Expr::SuperCall(self.args(args, out)),
            Expr::ImportCall(expr, options) => {
                let mut specifier = self.expr(expr, out);
                if options.as_deref().is_some_and(suspends) && !is_stable(&specifier) {
                    specifier = self.save(specifier, out);
                }
                let options = options
                    .as_deref()
                    .map(|options| Box::new(self.expr(options, out)));
                Expr::ImportCall(Box::new(specifier), options)
            }
            Expr::SuperIndex(expr) => Expr::SuperIndex(Box::new(self.expr(expr, out))),
            Expr::Unary { op, expr } => Expr::Unary {
                op: *op,
                expr: Box::new(self.expr(expr, out)),
            },
            Expr::Update { target, op, prefix } => Expr::Update {
                target: self.target(target, false, out),
                op: *op,
                prefix: *prefix,
            },
            Expr::Binary { op, left, right } => {
                let mut operands = self.operands(&[left, right], out);
                let right = operands.pop().unwrap_or(Expr::Undefined);
                let left = operands.pop().unwrap_or(Expr::Undefined);
                Expr::Binary {
                    op: *op,
                    left: Box::new(left),
                    right: Box::new(right),
                }
            }
            Expr::Logical { op, left, right } => {
                let result = self.temp();
                let left = self.expr(left, out);
                out.push(assign(&result, left));
                let cond = continues(*op, Expr::Ident(result.clone().into()));
                self.when(cond, &result, out, |this, out| this.expr(right, out));
                Expr::Ident(result.into())
            }
            Expr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let result = self.temp();
                let cond = self.expr(cond, out);
                let mut branch = |expr: &Expr| {
                    let mut statements = Vec::new();
                    let value = self.expr(expr, &mut statements);
                    statements.push(assign(&result, value));
                    plain_list(statements)
                };
                let then_branch = branch(then_expr);
                let else_branch = Some(branch(else_expr));
                out.push(CoStmt::If {
                    cond,
                    then_branch,
                    else_branch,
                });
                Expr::Ident(result.into())
            }
            Expr::Assign { target, op, value } => self.assignment(target, *op, value, out),
            other => other.clone(),
        }
    }

    fn object(&mut self, props: &[ObjectProp], out: &mut Out) -> Expr {
        let mut exprs = Vec::new();
        for prop in props {
            match prop {
                ObjectProp::KeyValue(_, value) | ObjectProp::Spread(value) => exprs.push(value),
                ObjectProp::Computed(key, value) => exprs.extend([key, value]),
                ObjectProp::Accessor { .. } => {}
            }
        }
        let mut values = self.operands(&exprs, out).into_iter();
        let mut next = || values.next().unwrap_or(Expr::Undefined);
        let mut lowered = Vec::with_capacity(props.len());
        for prop in props {
            lowered.push(match prop {
                ObjectProp::KeyValue(key, _) => ObjectProp::KeyValue(key.clone(), next()),
                ObjectProp::Computed(..) => {
                    let key = next();
                    ObjectProp::Computed(Box::new(key), next())
                }
                ObjectProp::Spread(_) => ObjectProp::Spread(next()),
                ObjectProp::Accessor { .. } => prop.clone(),
            });
        }
        Expr::Object(lowered)
    }

    /// Lowers an assignment target; `later` tells whether the assigned value suspends.
    fn target(&mut self, target: &AssignTarget, later: bool, out: &mut Out) -> AssignTarget {
        match target {
            AssignTarget::Ident(_)
            | AssignTarget::Pattern(_)
            | AssignTarget::SuperMember { .. } => target.clone(),
            AssignTarget::SuperIndex(index) => {
                let mut index = self.expr(index, out);
                if later {
                    index = self.save(index, out);
                }
                AssignTarget::SuperIndex(Box::new(index))
            }
            AssignTarget::Member { object, property } => AssignTarget::Member {
                object: Box::new(self.receiver(object, later, out)),
                property: property.clone(),
            },
            AssignTarget::Index { object, index } => {
                let object = Box::new(self.receiver(object, later || suspends(index), out));
                let mut index = self.expr(index, out);
                if later {
                    index = self.save(index, out);
                }
                AssignTarget::Index {
                    object,
                    index: Box::new(index),
                }
            }
        }
    }

    fn assignment(
        &mut self,
        target: &AssignTarget,
        op: AssignOp,
        value: &Expr,
        out: &mut Out,
    ) -> Expr {
        let target = self.target(target, suspends(value), out);
        let logical = match op {
            AssignOp::AndAssign => Some(LogicalOp::And),
            AssignOp::OrAssign => Some(LogicalOp::Or),
            AssignOp::NullishAssign => Some(LogicalOp::Nullish),
            _ => None,
        };
        if let Some(logical) = logical {
            let result = self.temp();
            out.push(assign(&result, target_expr(&target)));
            let cond = continues(logical, Expr::Ident(result.clone().into()));
            self.when(cond, &result, out, |this, out| Expr::Assign {
                target,
                op: AssignOp::Assign,
                value: Box::new(this.expr(value, out)),
            });
            return Expr::Ident(result.into());
        }
        let Some(operator) = compound_operator(op) else {
            return Expr::Assign {
                target,
                op,
                value: Box::new(self.expr(value, out)),
            };
        };
        // `x += await y` adds to the value `x` had before the suspension.
        let current = self.save(target_expr(&target), out);
        let right = self.expr(value, out);
        Expr::Assign {
            target,
            op: AssignOp::Assign,
            value: Box::new(Expr::Binary {
                op: operator,
                left: Box::new(current),
                right: Box::new(right),
            }),
        }
    }
}
