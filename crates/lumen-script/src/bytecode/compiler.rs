//! Compiles a function body to `Code`, resolving its variables to registers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{Code, Key, Location, ObjectEntry, Op, Reg, Site, TryHandler, THIS};
use super::{MAX_CODE_OPS, MAX_COMPILE_DEPTH, MAX_FRAME_REGISTERS};
use crate::ast::{
    ArrayItem, AssignOp, AssignTarget, BinaryOp, BindingPattern, CallArg, Expr, FnNode, LogicalOp,
    ObjectPatternProp, ObjectProp, Stmt, SwitchCase, UnaryOp, UpdateOp,
};
use crate::bigint::BigInt;
use crate::ident::Ident;
use crate::vm::describe_source;
use crate::JsStr;

/// Whether a body has a loop, so that compiling it pays off in its first call.
pub(super) fn has_loop(stmts: &[Stmt]) -> bool {
    let mut pending: Vec<&Stmt> = stmts.iter().collect();
    while let Some(stmt) = pending.pop() {
        match stmt {
            Stmt::While { .. } | Stmt::DoWhile { .. } | Stmt::For { .. } | Stmt::ForIn { .. } => {
                return true
            }
            Stmt::Block(list) => pending.extend(list),
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                pending.push(then_branch);
                pending.extend(else_branch.as_deref());
            }
            Stmt::Try {
                try_block,
                catch_block,
                finally_block: None,
                ..
            } => {
                pending.extend(try_block);
                if let Some(catch_block) = catch_block {
                    pending.extend(catch_block);
                }
            }
            _ => {}
        }
    }
    false
}

/// The bytecode of `node`, or `None` when its body needs the tree walker: it makes closures
/// or classes, uses `arguments`, `eval`, `with`, `try`, labels, `for-in`, `for-of`,
/// destructuring or another construct not listed here, or is too large.
pub(super) fn compile(node: &FnNode) -> Option<Code> {
    if node.suspendable.is_some() || node.is_generator || node.uses_arguments {
        return None;
    }
    let mut compiler = Compiler::default();
    compiler.scopes.push(HashMap::new());
    // `this` is always the first register.
    compiler.reserve(1)?;
    let mut params = Vec::with_capacity(node.params.len());
    for param in &node.params {
        let (name, rest) = match param.strip_prefix("...") {
            Some(name) => (JsStr::name(name), true),
            None => (param.clone(), false),
        };
        params.push((compiler.declare(&name)?, rest));
    }
    for name in &node.vars {
        compiler.declare(name)?;
    }
    // `let` and `const` get their registers up front too: variables come before temporaries.
    let mut declarations = 0usize;
    let lexical = &mut compiler.lexical;
    visit_lexical(&node.body, &mut |name| {
        declarations = declarations.saturating_add(1);
        lexical.insert(name.clone());
    });
    compiler.next_lexical = compiler.top;
    compiler.reserve(declarations)?;
    for stmt in node.body.iter() {
        compiler.stmt(stmt)?;
    }
    compiler.emit(Op::ReturnUndefined)?;
    Some(Code {
        ops: compiler.ops.into_boxed_slice(),
        sites: compiler.sites.into_boxed_slice(),
        handlers: compiler.handlers.into_boxed_slice(),
        names: compiler.names.into_boxed_slice(),
        strings: compiler.strings.into_boxed_slice(),
        bigints: compiler.bigints.into_boxed_slice(),
        params: params.into_boxed_slice(),
        registers: u16::try_from(compiler.most).ok()?,
    })
}

/// Visits every identifier bound by `pattern` for lexical register reservation.
fn visit_pattern_idents(pattern: &BindingPattern, visit: &mut impl FnMut(&JsStr)) {
    match pattern {
        BindingPattern::Ident(name) => visit(name),
        BindingPattern::Object(props) => {
            for prop in props {
                if let ObjectPatternProp::Prop { pattern, .. } = prop {
                    visit_pattern_idents(pattern, visit);
                }
            }
        }
        BindingPattern::Array(_) | BindingPattern::Target(_) => {}
    }
}

/// Calls `visit` for every `let` and `const` declaration in the statements the compiler
/// supports.
fn visit_lexical(stmts: &[Stmt], visit: &mut impl FnMut(&JsStr)) {
    let mut pending: Vec<&Stmt> = stmts.iter().collect();
    while let Some(stmt) = pending.pop() {
        match stmt {
            Stmt::VarDecl {
                pattern,
                is_var: false,
                ..
            } => visit_pattern_idents(pattern, visit),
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
            Stmt::ForIn { pattern, body, .. } => {
                visit_pattern_idents(pattern, visit);
                pending.push(body);
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => pending.push(body),
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block: None,
            } => {
                pending.extend(try_block);
                if let Some(param) = catch_param {
                    visit(param);
                }
                if let Some(catch_block) = catch_block {
                    pending.extend(catch_block);
                }
            }
            _ => {}
        }
    }
}

/// The jumps out of one loop or `switch`, patched once its end is known.
#[derive(Default)]
struct Breakable {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    is_loop: bool,
}

#[derive(Default)]
struct Compiler {
    ops: Vec<Op>,
    sites: Vec<Site>,
    handlers: Vec<TryHandler>,
    names: Vec<Ident>,
    name_ids: HashMap<JsStr, u16>,
    strings: Vec<JsStr>,
    bigints: Vec<Arc<BigInt>>,
    /// The variables in scope, innermost block last.
    scopes: Vec<HashMap<JsStr, Reg>>,
    lexical: HashSet<JsStr>,
    next_lexical: usize,
    /// The next free register, and the most ever in use.
    top: usize,
    most: usize,
    depth: usize,
    breakables: Vec<Breakable>,
}

impl Compiler {
    fn reserve(&mut self, count: usize) -> Option<()> {
        self.top = self.top.checked_add(count)?;
        self.most = self.most.max(self.top);
        (self.top <= MAX_FRAME_REGISTERS).then_some(())
    }

    fn temp(&mut self) -> Option<Reg> {
        let reg = Reg::try_from(self.top).ok()?;
        self.reserve(1)?;
        Some(reg)
    }

    /// Declares a parameter or `var` of the function.
    fn declare(&mut self, name: &JsStr) -> Option<Reg> {
        if is_reserved(name) {
            return None;
        }
        if let Some(&reg) = self.scopes.first()?.get(name) {
            return Some(reg);
        }
        let reg = self.temp()?;
        self.scopes.first_mut()?.insert(name.clone(), reg);
        Some(reg)
    }

    /// The register of `name`, or `None` for a name the body does not declare.
    fn local(&self, name: &str) -> Option<Reg> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    /// The table entry of a name looked up in the environments. A `let` used outside its
    /// block or before it is declared is left to the tree walker.
    fn name(&mut self, name: &JsStr) -> Option<u16> {
        if self.lexical.contains(name) || is_reserved(name) {
            return None;
        }
        if let Some(&id) = self.name_ids.get(name) {
            return Some(id);
        }
        let id = u16::try_from(self.names.len()).ok()?;
        self.names.push(Ident::new(name.clone()));
        self.name_ids.insert(name.clone(), id);
        Some(id)
    }

    fn site(&mut self, site: Site) -> Option<u16> {
        let id = u16::try_from(self.sites.len()).ok()?;
        self.sites.push(site);
        Some(id)
    }

    fn emit(&mut self, op: Op) -> Option<usize> {
        if self.ops.len() >= MAX_CODE_OPS {
            return None;
        }
        self.ops.push(op);
        Some(self.ops.len() - 1)
    }

    fn here(&self) -> Option<u32> {
        u32::try_from(self.ops.len()).ok()
    }

    /// Points the jump at `at` to `to`.
    fn patch(&mut self, at: usize, to: u32) {
        if let Some(
            Op::Jump { to: target }
            | Op::Loop { to: target }
            | Op::JumpIfFalse { to: target, .. }
            | Op::JumpIfTrue { to: target, .. }
            | Op::JumpIfNullish { to: target, .. }
            | Op::JumpIfNotNullish { to: target, .. }
            | Op::JumpIfStrictEq { to: target, .. },
        ) = self.ops.get_mut(at)
        {
            *target = to;
        }
    }

    fn patch_here(&mut self, at: usize) -> Option<()> {
        let to = self.here()?;
        self.patch(at, to);
        Some(())
    }

    /// Runs `compile` one level deeper and frees the temporaries it took.
    fn nested<T>(&mut self, compile: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        if self.depth >= MAX_COMPILE_DEPTH {
            return None;
        }
        self.depth += 1;
        let result = compile(self);
        self.depth -= 1;
        result
    }

    fn stmt(&mut self, stmt: &Stmt) -> Option<()> {
        let mark = self.top;
        self.nested(|compiler| compiler.stmt_node(stmt))?;
        self.top = mark;
        Some(())
    }

    fn stmt_node(&mut self, stmt: &Stmt) -> Option<()> {
        match stmt {
            Stmt::Empty => {}
            Stmt::Expr(expr) => self.effect(expr)?,
            Stmt::VarDecl {
                pattern,
                init,
                is_var,
            } => self.var_decl_pattern(pattern, init.as_deref(), *is_var)?,
            Stmt::VarDeclList(list) => {
                for decl in list {
                    self.nested(|compiler| compiler.stmt_node(decl))?;
                }
            }
            Stmt::Block(list) => {
                self.scopes.push(HashMap::new());
                for stmt in list {
                    self.stmt(stmt)?;
                }
                self.scopes.pop();
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let cond = self.operand(cond)?;
                let skip = self.emit(Op::JumpIfFalse { cond, to: 0 })?;
                self.stmt(then_branch)?;
                if let Some(else_branch) = else_branch {
                    let end = self.emit(Op::Jump { to: 0 })?;
                    self.patch_here(skip)?;
                    self.stmt(else_branch)?;
                    self.patch_here(end)?;
                } else {
                    self.patch_here(skip)?;
                }
            }
            Stmt::While { cond, body } => self.loop_stmt(Some(cond), None, body, false)?,
            Stmt::DoWhile { body, cond } => self.loop_stmt(Some(cond), None, body, true)?,
            Stmt::For {
                init,
                cond,
                update,
                body,
                ..
            } => {
                self.scopes.push(HashMap::new());
                if let Some(init) = init {
                    self.stmt(init)?;
                }
                self.loop_stmt(cond.as_deref(), update.as_deref(), body, false)?;
                self.scopes.pop();
            }
            Stmt::ForIn {
                pattern,
                iterable,
                body,
            } => self.for_in_stmt(pattern, iterable, body)?,
            Stmt::Switch {
                discriminant,
                cases,
            } => self.switch(discriminant, cases)?,
            Stmt::Break(None) => {
                let jump = self.emit(Op::Jump { to: 0 })?;
                self.breakables.last_mut()?.breaks.push(jump);
            }
            Stmt::Continue(None) => {
                let jump = self.emit(Op::Jump { to: 0 })?;
                self.breakables
                    .iter_mut()
                    .rev()
                    .find(|breakable| breakable.is_loop)?
                    .continues
                    .push(jump);
            }
            Stmt::Return(None) => {
                self.emit(Op::ReturnUndefined)?;
            }
            Stmt::Return(Some(expr)) => {
                let src = self.operand(expr)?;
                self.emit(Op::Return { src })?;
            }
            Stmt::Throw(expr) => {
                let src = self.operand(expr)?;
                self.emit(Op::Throw { src })?;
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block: Some(catch_block),
                finally_block: None,
            } => {
                let start = self.here()?;
                self.scopes.push(HashMap::new());
                for stmt in try_block {
                    self.stmt(stmt)?;
                }
                self.scopes.pop();
                let end = self.here()?;
                let skip_catch = self.emit(Op::Jump { to: 0 })?;
                let catch_pc = self.here()?;
                self.scopes.push(HashMap::new());
                let catch_reg = match catch_param {
                    Some(name) => {
                        if is_reserved(name) {
                            self.scopes.pop();
                            return None;
                        }
                        let reg = Reg::try_from(self.next_lexical).ok()?;
                        self.next_lexical += 1;
                        self.scopes.last_mut()?.insert(name.clone(), reg);
                        Some(reg)
                    }
                    None => None,
                };
                self.handlers.push(TryHandler {
                    start,
                    end,
                    catch_pc,
                    catch_reg,
                });
                for stmt in catch_block {
                    self.stmt(stmt)?;
                }
                self.scopes.pop();
                self.patch_here(skip_catch)?;
            }
            _ => return None,
        }
        Some(())
    }

    fn var_decl_pattern(
        &mut self,
        pattern: &BindingPattern,
        init: Option<&Expr>,
        is_var: bool,
    ) -> Option<()> {
        match pattern {
            BindingPattern::Ident(name) => self.var_decl(name, init, is_var),
            BindingPattern::Object(_) => {
                let src = self.value(init?)?;
                self.bind_pattern(pattern, src, is_var)
            }
            BindingPattern::Array(_) | BindingPattern::Target(_) => None,
        }
    }

    fn bind_ident(&mut self, name: &JsStr, src: Reg, is_var: bool) -> Option<()> {
        let dst = if is_var {
            self.local(name)?
        } else {
            if is_reserved(name) {
                return None;
            }
            match self.scopes.last()?.get(name) {
                Some(&reg) => reg,
                None => {
                    let reg = Reg::try_from(self.next_lexical).ok()?;
                    self.next_lexical += 1;
                    self.scopes.last_mut()?.insert(name.clone(), reg);
                    reg
                }
            }
        };
        self.emit(Op::SetLocal { dst, src }).map(drop)
    }

    fn bind_pattern(&mut self, pattern: &BindingPattern, src: Reg, is_var: bool) -> Option<()> {
        match pattern {
            BindingPattern::Ident(name) => self.bind_ident(name, src, is_var),
            BindingPattern::Object(props) if !props.is_empty() => {
                for prop in props {
                    let ObjectPatternProp::Prop {
                        key,
                        computed,
                        pattern,
                        default,
                    } = prop
                    else {
                        return None;
                    };
                    let prop_key = match computed {
                        Some(expr) => Key::Register(self.key(expr)?),
                        None => Key::Named(key.as_str().into()),
                    };
                    let val = self.temp()?;
                    let site = self.read_site(prop_key, None)?;
                    self.emit(Op::Member {
                        dst: val,
                        object: src,
                        site,
                    })?;
                    if let Some(def) = default {
                        let undef = self.temp()?;
                        self.emit(Op::Undefined { dst: undef })?;
                        let use_default = self.emit(Op::JumpIfStrictEq {
                            left: val,
                            right: undef,
                            to: 0,
                        })?;
                        let done = self.emit(Op::Jump { to: 0 })?;
                        self.patch_here(use_default)?;
                        self.expr_into(def, val)?;
                        self.patch_here(done)?;
                    }
                    self.bind_pattern(pattern, val, is_var)?;
                }
                Some(())
            }
            BindingPattern::Target(target) => {
                let (_, store) = self.place(target, src, src, false)?;
                self.emit(store).map(drop)
            }
            _ => None,
        }
    }

    fn for_in_stmt(
        &mut self,
        pattern: &BindingPattern,
        iterable: &Expr,
        body: &Stmt,
    ) -> Option<()> {
        let obj = self.operand(iterable)?;
        let keys = self.temp()?;
        self.emit(Op::ForInKeys {
            dst: keys,
            object: obj,
        })?;
        let len = self.temp()?;
        let len_site = self.read_site(Key::Named("length".into()), None)?;
        self.emit(Op::Member {
            dst: len,
            object: keys,
            site: len_site,
        })?;
        let idx = self.temp()?;
        self.emit(Op::Number {
            dst: idx,
            value: 0.0,
        })?;
        let cond = self.temp()?;
        let item = self.temp()?;
        let one = self.temp()?;
        self.emit(Op::Number {
            dst: one,
            value: 1.0,
        })?;

        let start = self.here()?;
        self.emit(Op::Binary {
            op: BinaryOp::Lt,
            dst: cond,
            left: idx,
            right: len,
        })?;
        let exit = self.emit(Op::JumpIfFalse { cond, to: 0 })?;

        let item_site = self.read_site(Key::Register(idx), None)?;
        self.emit(Op::Member {
            dst: item,
            object: keys,
            site: item_site,
        })?;

        self.scopes.push(HashMap::new());
        match pattern {
            BindingPattern::Ident(name) => {
                let is_var = self.local(name).is_some();
                self.bind_ident(name, item, is_var)?;
            }
            BindingPattern::Target(_) => self.bind_pattern(pattern, item, false)?,
            _ => {
                self.scopes.pop();
                return None;
            }
        }
        self.breakables.push(Breakable {
            is_loop: true,
            ..Breakable::default()
        });
        self.stmt(body)?;
        self.scopes.pop();
        let breakable = self.breakables.pop()?;
        for jump in breakable.continues {
            self.patch_here(jump)?;
        }
        self.emit(Op::Binary {
            op: BinaryOp::Add,
            dst: idx,
            left: idx,
            right: one,
        })?;
        self.emit(Op::Loop { to: start })?;
        self.patch_here(exit)?;
        for jump in breakable.breaks {
            self.patch_here(jump)?;
        }
        Some(())
    }

    fn var_decl(&mut self, name: &JsStr, init: Option<&Expr>, is_var: bool) -> Option<()> {
        let src = match init {
            Some(init) => self.operand(init)?,
            None if is_var => return Some(()),
            None => {
                let dst = self.temp()?;
                self.emit(Op::Undefined { dst })?;
                dst
            }
        };
        let dst = if is_var {
            self.local(name)?
        } else {
            if is_reserved(name) {
                return None;
            }
            match self.scopes.last()?.get(name) {
                Some(&reg) => reg,
                None => {
                    let reg = Reg::try_from(self.next_lexical).ok()?;
                    self.next_lexical += 1;
                    self.scopes.last_mut()?.insert(name.clone(), reg);
                    reg
                }
            }
        };
        self.emit(Op::SetLocal { dst, src }).map(drop)
    }

    fn loop_stmt(
        &mut self,
        cond: Option<&Expr>,
        update: Option<&Expr>,
        body: &Stmt,
        body_first: bool,
    ) -> Option<()> {
        // `do ... while` jumps over its first test.
        let enter = if body_first {
            Some(self.emit(Op::Jump { to: 0 })?)
        } else {
            None
        };
        let start = self.here()?;
        let exit = match cond {
            Some(cond) => {
                let mark = self.top;
                let cond = self.operand(cond)?;
                self.top = mark;
                Some(self.emit(Op::JumpIfFalse { cond, to: 0 })?)
            }
            None => None,
        };
        if let Some(enter) = enter {
            self.patch_here(enter)?;
        }
        self.breakables.push(Breakable {
            is_loop: true,
            ..Breakable::default()
        });
        self.stmt(body)?;
        let breakable = self.breakables.pop()?;
        let next = self.here()?;
        for jump in breakable.continues {
            self.patch(jump, next);
        }
        if let Some(update) = update {
            let mark = self.top;
            self.effect(update)?;
            self.top = mark;
        }
        self.emit(Op::Loop { to: start })?;
        if let Some(exit) = exit {
            self.patch_here(exit)?;
        }
        for jump in breakable.breaks {
            self.patch_here(jump)?;
        }
        Some(())
    }

    fn switch(&mut self, discriminant: &Expr, cases: &[SwitchCase]) -> Option<()> {
        let value = self.value(discriminant)?;
        self.scopes.push(HashMap::new());
        let mut tests = Vec::with_capacity(cases.len());
        for case in cases {
            tests.push(match &case.test {
                Some(test) => {
                    let mark = self.top;
                    let right = self.operand(test)?;
                    self.top = mark;
                    Some(self.emit(Op::JumpIfStrictEq {
                        left: value,
                        right,
                        to: 0,
                    })?)
                }
                None => None,
            });
        }
        let otherwise = self.emit(Op::Jump { to: 0 })?;
        self.breakables.push(Breakable::default());
        let mut has_default = false;
        for (case, test) in cases.iter().zip(tests) {
            match test {
                Some(jump) => self.patch_here(jump)?,
                None => {
                    has_default = true;
                    self.patch_here(otherwise)?;
                }
            }
            for stmt in &case.body {
                self.stmt(stmt)?;
            }
        }
        if !has_default {
            self.patch_here(otherwise)?;
        }
        for jump in self.breakables.pop()?.breaks {
            self.patch_here(jump)?;
        }
        self.scopes.pop();
        Some(())
    }

    /// Compiles an expression whose value is not used.
    fn effect(&mut self, expr: &Expr) -> Option<()> {
        match expr {
            Expr::Sequence(items) => {
                for item in items {
                    self.nested(|compiler| compiler.effect(item))?;
                }
            }
            // `i++` as a statement needs no copy of the old value.
            Expr::Update {
                target: AssignTarget::Ident(ident),
                op,
                ..
            } if self.local(ident.name()).is_some() => {
                let reg = self.local(ident.name())?;
                let value = self.temp()?;
                self.emit(Op::Move {
                    dst: value,
                    src: reg,
                })?;
                let dst = self.temp()?;
                self.emit(Op::Step {
                    dst,
                    value,
                    decrement: *op == UpdateOp::Dec,
                })?;
                self.emit(Op::SetLocal { dst: reg, src: dst })?;
            }
            _ => {
                self.value(expr)?;
            }
        }
        Some(())
    }

    /// A register that holds the value of `expr`: the variable itself where that is safe,
    /// otherwise a new temporary. The caller must use it before anything can assign a variable.
    fn operand(&mut self, expr: &Expr) -> Option<Reg> {
        if let Expr::Ident(ident) = expr {
            if let Some(reg) = self.local(ident.name()) {
                return Some(reg);
            }
        }
        self.value(expr)
    }

    /// A new temporary holding the value of `expr`, which later code cannot change.
    fn value(&mut self, expr: &Expr) -> Option<Reg> {
        let dst = self.temp()?;
        self.expr_into(expr, dst)?;
        Some(dst)
    }

    /// Emits the code that leaves the value of `expr` in `dst`, a temporary.
    fn expr_into(&mut self, expr: &Expr, dst: Reg) -> Option<()> {
        let mark = self.top;
        self.nested(|compiler| compiler.expr_node(expr, dst))?;
        self.top = mark;
        Some(())
    }

    #[allow(clippy::too_many_lines)]
    fn expr_node(&mut self, expr: &Expr, dst: Reg) -> Option<()> {
        let op = match expr {
            Expr::Undefined => Op::Undefined { dst },
            Expr::Null => Op::Null { dst },
            Expr::Bool(value) => Op::Bool { dst, value: *value },
            Expr::Number(value) => Op::Number { dst, value: *value },
            Expr::Str(text) => {
                let id = u16::try_from(self.strings.len()).ok()?;
                self.strings.push(text.clone());
                Op::Str { dst, text: id }
            }
            Expr::Regex { pattern, flags } => {
                let pat_id = u16::try_from(self.strings.len()).ok()?;
                self.strings.push(JsStr::from(pattern.as_ref()));
                let flags_id = u16::try_from(self.strings.len()).ok()?;
                self.strings.push(JsStr::from(flags.as_ref()));
                Op::RegExp {
                    dst,
                    pattern: pat_id,
                    flags: flags_id,
                }
            }
            Expr::BigInt(value) => {
                let id = u16::try_from(self.bigints.len()).ok()?;
                self.bigints.push(Arc::clone(value));
                Op::BigInt { dst, value: id }
            }
            Expr::This => Op::Move { dst, src: THIS },
            Expr::Ident(ident) => match self.local(ident.name()) {
                Some(src) => Op::Move { dst, src },
                None => Op::LoadName {
                    dst,
                    name: self.name(ident.name())?,
                },
            },
            Expr::Binary { op, left, right } => {
                let left = if may_assign(right) {
                    self.value(left)?
                } else {
                    self.operand(left)?
                };
                let right = self.operand(right)?;
                Op::Binary {
                    op: *op,
                    dst,
                    left,
                    right,
                }
            }
            Expr::Logical { op, left, right } => {
                self.expr_into(left, dst)?;
                let skip = self.logical_jump(*op, dst)?;
                self.expr_into(right, dst)?;
                return self.patch_here(skip);
            }
            Expr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let cond = self.operand(cond)?;
                let other = self.emit(Op::JumpIfFalse { cond, to: 0 })?;
                self.expr_into(then_expr, dst)?;
                let end = self.emit(Op::Jump { to: 0 })?;
                self.patch_here(other)?;
                self.expr_into(else_expr, dst)?;
                return self.patch_here(end);
            }
            Expr::Sequence(items) => {
                let (last, rest) = items.split_last()?;
                for item in rest {
                    self.effect(item)?;
                }
                return self.expr_into(last, dst);
            }
            Expr::Unary { op, expr } => match (op, &**expr) {
                (UnaryOp::Delete, Expr::Member { object, property }) => {
                    let (receiver, location) = self.receiver(object)?;
                    let site = self.site(Site::Write {
                        key: Key::Named(property.as_str().into()),
                        location,
                    })?;
                    Op::DeleteMember {
                        dst,
                        object: receiver,
                        site,
                    }
                }
                (UnaryOp::Delete, Expr::Index { object, index }) => {
                    let (receiver, location) = self.receiver(object)?;
                    let key = Key::Register(self.key(index)?);
                    let site = self.site(Site::Write { key, location })?;
                    Op::DeleteMember {
                        dst,
                        object: receiver,
                        site,
                    }
                }
                (UnaryOp::Delete, _) => return None,
                (UnaryOp::Typeof, Expr::Ident(ident)) if self.local(ident.name()).is_none() => {
                    Op::TypeofName {
                        dst,
                        name: self.name(ident.name())?,
                    }
                }
                _ => Op::Unary {
                    op: *op,
                    dst,
                    src: self.operand(expr)?,
                },
            },
            Expr::Assign { target, op, value } => return self.assign(target, *op, value, dst),
            Expr::Update { target, op, prefix } => {
                return self.update(target, *op == UpdateOp::Dec, *prefix, dst)
            }
            Expr::Member { object, property } => {
                let source = describe_source(object);
                let object = self.operand(object)?;
                let key = Key::Named(property.as_str().into());
                Op::Member {
                    dst,
                    object,
                    site: self.read_site(key, Some(source))?,
                }
            }
            Expr::Index { object, index } => {
                let source = describe_source(object);
                let object = if may_assign(index) {
                    self.value(object)?
                } else {
                    self.operand(object)?
                };
                let key = Key::Register(self.key(index)?);
                Op::Member {
                    dst,
                    object,
                    site: self.read_site(key, Some(source))?,
                }
            }
            Expr::OptionalMember { object, property } => {
                let source = describe_source(object);
                let object = self.value(object)?;
                let missing = self.emit(Op::JumpIfNullish {
                    cond: object,
                    to: 0,
                })?;
                let key = Key::Named(property.as_str().into());
                let site = self.read_site(key, Some(source))?;
                self.emit(Op::Member { dst, object, site })?;
                return self.short_circuit_end(missing, dst);
            }
            Expr::OptionalIndex { object, index } => {
                let source = describe_source(object);
                let object = self.value(object)?;
                let missing = self.emit(Op::JumpIfNullish {
                    cond: object,
                    to: 0,
                })?;
                let key = Key::Register(self.key(index)?);
                let site = self.read_site(key, Some(source))?;
                self.emit(Op::Member { dst, object, site })?;
                return self.short_circuit_end(missing, dst);
            }
            Expr::Call { callee, args } => return self.call(callee, args, dst),
            Expr::New { callee, args } => {
                let label = match &**callee {
                    Expr::Ident(ident) => format!("'{}'", ident.name().as_str()),
                    Expr::Member { property, .. } => format!("'.{property}'"),
                    _ => String::new(),
                };
                let callee = self.value(callee)?;
                let args = self.arguments(args)?;
                let site =
                    self.call_site(args, None, Location::Nowhere, Location::Nowhere, label)?;
                Op::Construct { dst, callee, site }
            }
            Expr::Array(items) => {
                let mut out = Vec::with_capacity(items.len().min(MAX_FRAME_REGISTERS));
                for item in items {
                    out.push(match item {
                        ArrayItem::Hole => None,
                        ArrayItem::Expr(expr) => Some((self.value(expr)?, false)),
                        ArrayItem::Spread(expr) => Some((self.spread(expr)?, true)),
                    });
                }
                Op::Array {
                    dst,
                    site: self.site(Site::Array {
                        items: out.into_boxed_slice(),
                    })?,
                }
            }
            Expr::Object(props) => {
                let mut entries = Vec::with_capacity(props.len().min(MAX_FRAME_REGISTERS));
                for prop in props {
                    match prop {
                        ObjectProp::KeyValue(key, value) if key != "__proto__" => {
                            entries.push(ObjectEntry::Named(
                                Box::from(key.as_str()),
                                self.value(value)?,
                            ));
                        }
                        ObjectProp::Computed(key, value) => {
                            let key_reg = self.key(key)?;
                            let val_reg = self.value(value)?;
                            entries.push(ObjectEntry::Computed(key_reg, val_reg));
                        }
                        ObjectProp::Spread(expr) => {
                            entries.push(ObjectEntry::Spread(self.value(expr)?));
                        }
                        _ => return None,
                    }
                }
                Op::Object {
                    dst,
                    site: self.site(Site::Object {
                        entries: entries.into_boxed_slice(),
                    })?,
                }
            }
            Expr::Template { strings, exprs } => {
                let mut parts = Vec::with_capacity(exprs.len().min(MAX_FRAME_REGISTERS));
                for expr in exprs.iter() {
                    let reg = self.value(expr)?;
                    self.emit(Op::ToText { reg })?;
                    parts.push(reg);
                }
                Op::Template {
                    dst,
                    site: self.site(Site::Template {
                        strings: strings.clone(),
                        parts: parts.into_boxed_slice(),
                    })?,
                }
            }
            _ => return None,
        };
        self.emit(op).map(drop)
    }

    fn short_circuit_end(&mut self, missing: usize, dst: Reg) -> Option<()> {
        let end = self.emit(Op::Jump { to: 0 })?;
        self.patch_here(missing)?;
        self.emit(Op::Undefined { dst })?;
        self.patch_here(end)
    }

    fn logical_jump(&mut self, op: LogicalOp, cond: Reg) -> Option<usize> {
        self.emit(match op {
            LogicalOp::And => Op::JumpIfFalse { cond, to: 0 },
            LogicalOp::Or => Op::JumpIfTrue { cond, to: 0 },
            LogicalOp::Nullish => Op::JumpIfNotNullish { cond, to: 0 },
        })
    }

    fn key(&mut self, index: &Expr) -> Option<Reg> {
        let reg = self.value(index)?;
        self.emit(Op::Key { reg })?;
        Some(reg)
    }

    fn spread(&mut self, expr: &Expr) -> Option<Reg> {
        let reg = self.value(expr)?;
        self.emit(Op::Spread { reg })?;
        Some(reg)
    }

    fn read_site(&mut self, key: Key, object: Option<String>) -> Option<u16> {
        let object = object.map(String::into_boxed_str);
        self.site(Site::Read { key, object })
    }

    /// The object of a property that is written or called, and where it came from.
    fn receiver(&mut self, expr: &Expr) -> Option<(Reg, Location)> {
        let (object, key) = match expr {
            Expr::Member { object, property } => (object, Some(property)),
            Expr::Index { object, .. } => (object, None),
            _ => {
                let location = self.location(expr)?;
                return Some((self.value(expr)?, location));
            }
        };
        let (owner, outer) = self.nested(|compiler| compiler.receiver(object))?;
        let key = match (key, expr) {
            (Some(property), _) => Key::Named(property.as_str().into()),
            (None, Expr::Index { index, .. }) => Key::Register(self.key(index)?),
            _ => return None,
        };
        let dst = self.temp()?;
        let site = self.read_site(key.clone(), Some(describe_source(object)))?;
        self.emit(Op::Member {
            dst,
            object: owner,
            site,
        })?;
        let location = Location::Property {
            owner,
            key,
            outer: Box::new(outer),
        };
        Some((dst, location))
    }

    /// Where a value read from `expr` itself can be stored back.
    fn location(&mut self, expr: &Expr) -> Option<Location> {
        Some(match expr {
            Expr::Ident(ident) => match self.local(ident.name()) {
                Some(reg) => Location::Local(reg),
                None => Location::Name(self.name(ident.name())?),
            },
            Expr::This => Location::Local(THIS),
            _ => Location::Nowhere,
        })
    }

    fn assign(
        &mut self,
        target: &AssignTarget,
        op: AssignOp,
        value: &Expr,
        dst: Reg,
    ) -> Option<()> {
        // How the target is read into `dst`, and how `dst` is stored in it.
        let (read, store) = self.place(target, dst, dst, op != AssignOp::Assign)?;
        if let Some(read) = read {
            self.emit(read)?;
            let logical = match op {
                AssignOp::AndAssign => Some(LogicalOp::And),
                AssignOp::OrAssign => Some(LogicalOp::Or),
                AssignOp::NullishAssign => Some(LogicalOp::Nullish),
                _ => None,
            };
            if let Some(logical) = logical {
                let settled = self.logical_jump(logical, dst)?;
                self.expr_into(value, dst)?;
                self.emit(store)?;
                return self.patch_here(settled);
            }
            let right = self.operand(value)?;
            self.emit(Op::Binary {
                op: binary_of(op)?,
                dst,
                left: dst,
                right,
            })?;
        } else {
            self.expr_into(value, dst)?;
        }
        self.emit(store).map(drop)
    }

    /// Evaluates the object and key of an assignment target and gives the instruction that
    /// reads it into `into` (when asked for) and the one that stores `from` in it.
    fn place(
        &mut self,
        target: &AssignTarget,
        into: Reg,
        from: Reg,
        reads: bool,
    ) -> Option<(Option<Op>, Op)> {
        let (object, location, key) = match target {
            AssignTarget::Ident(ident) => {
                return Some(match self.local(ident.name()) {
                    Some(reg) => (
                        reads.then_some(Op::Move {
                            dst: into,
                            src: reg,
                        }),
                        Op::SetLocal {
                            dst: reg,
                            src: from,
                        },
                    ),
                    None => {
                        let name = self.name(ident.name())?;
                        (
                            reads.then_some(Op::LoadName { dst: into, name }),
                            Op::StoreName { name, src: from },
                        )
                    }
                });
            }
            AssignTarget::Member { object, property } => {
                let (object, location) = self.receiver(object)?;
                (object, location, Key::Named(property.as_str().into()))
            }
            AssignTarget::Index { object, index } => {
                let (object, location) = self.receiver(object)?;
                (object, location, Key::Register(self.key(index)?))
            }
            AssignTarget::Pattern(_)
            | AssignTarget::SuperMember { .. }
            | AssignTarget::SuperIndex(_) => return None,
        };
        let read = if reads {
            Some(Op::Member {
                dst: into,
                object,
                site: self.read_site(key.clone(), None)?,
            })
        } else {
            None
        };
        let site = self.site(Site::Write { key, location })?;
        Some((
            read,
            Op::SetMember {
                object,
                value: from,
                site,
            },
        ))
    }

    fn update(
        &mut self,
        target: &AssignTarget,
        decrement: bool,
        prefix: bool,
        dst: Reg,
    ) -> Option<()> {
        let value = self.temp()?;
        let (read, store) = self.place(target, value, dst, true)?;
        self.emit(read?)?;
        self.emit(Op::Step {
            dst,
            value,
            decrement,
        })?;
        self.emit(store)?;
        if !prefix {
            self.emit(Op::Move { dst, src: value })?;
        }
        Some(())
    }

    fn arguments(&mut self, args: &[CallArg]) -> Option<Box<[(Reg, bool)]>> {
        let mut out = Vec::with_capacity(args.len().min(MAX_FRAME_REGISTERS));
        for arg in args {
            out.push(match arg {
                CallArg::Expr(expr) => (self.value(expr)?, false),
                CallArg::Spread(expr) => (self.spread(expr)?, true),
            });
        }
        Some(out.into_boxed_slice())
    }

    fn call_site(
        &mut self,
        args: Box<[(Reg, bool)]>,
        method: Option<Key>,
        location: Location,
        first_location: Location,
        label: String,
    ) -> Option<u16> {
        self.site(Site::Call {
            args,
            method,
            location,
            first_location,
            label: label.into_boxed_str(),
        })
    }

    fn call(&mut self, callee: &Expr, args: &[CallArg], dst: Reg) -> Option<()> {
        // Direct `eval(...)` needs access to the enclosing lexical scopes, so leave the
        // enclosing function to the AST evaluator.
        if matches!(callee, Expr::Ident(ident) if ident.name().as_str() == "eval") {
            return None;
        }
        let op = match callee {
            Expr::Member { object, .. } | Expr::Index { object, .. } => {
                let label = describe_source(object);
                let first_location = match args.first() {
                    Some(CallArg::Expr(first @ (Expr::Ident(_) | Expr::This))) => {
                        self.location(first)?
                    }
                    _ => Location::Nowhere,
                };
                let (receiver, location) = self.receiver(object)?;
                let key = match callee {
                    Expr::Member { property, .. } => Key::Named(property.as_str().into()),
                    Expr::Index { index, .. } => Key::Register(self.key(index)?),
                    _ => return None,
                };
                let args = self.arguments(args)?;
                let site = self.call_site(args, Some(key), location, first_location, label)?;
                Op::CallMethod {
                    dst,
                    receiver,
                    site,
                }
            }
            Expr::Ident(ident) => {
                let reg = self.temp()?;
                let load = match self.local(ident.name()) {
                    Some(src) => Op::Move { dst: reg, src },
                    None => Op::LoadCallee {
                        dst: reg,
                        name: self.name(ident.name())?,
                    },
                };
                self.emit(load)?;
                let label = ident.name().as_str().to_string();
                let args = self.arguments(args)?;
                let site =
                    self.call_site(args, None, Location::Nowhere, Location::Nowhere, label)?;
                Op::CallNamed {
                    dst,
                    callee: reg,
                    site,
                }
            }
            Expr::OptionalMember { object, .. } | Expr::OptionalIndex { object, .. } => {
                let label = describe_source(object);
                let first_location = match args.first() {
                    Some(CallArg::Expr(first @ (Expr::Ident(_) | Expr::This))) => {
                        self.location(first)?
                    }
                    _ => Location::Nowhere,
                };
                let (receiver, location) = self.receiver(object)?;
                let skip = self.emit(Op::JumpIfNullish {
                    cond: receiver,
                    to: 0,
                })?;
                let key = match callee {
                    Expr::OptionalMember { property, .. } => Key::Named(property.as_str().into()),
                    Expr::OptionalIndex { index, .. } => Key::Register(self.key(index)?),
                    _ => return None,
                };
                let args = self.arguments(args)?;
                let site = self.call_site(args, Some(key), location, first_location, label)?;
                self.emit(Op::CallMethod {
                    dst,
                    receiver,
                    site,
                })?;
                let done = self.emit(Op::Jump { to: 0 })?;
                self.patch_here(skip)?;
                self.emit(Op::Undefined { dst })?;
                self.patch_here(done)?;
                return Some(());
            }
            Expr::SuperMember { .. } | Expr::SuperIndex(_) => return None,
            _ => {
                let label = describe_source(callee);
                let callee = self.value(callee)?;
                let args = self.arguments(args)?;
                let site =
                    self.call_site(args, None, Location::Nowhere, Location::Nowhere, label)?;
                Op::CallValue { dst, callee, site }
            }
        };
        self.emit(op).map(drop)
    }
}

/// Names the tree walker treats specially, which a compiled body may not declare or read.
fn is_reserved(name: &str) -> bool {
    matches!(name, "arguments" | "eval" | "this")
}

/// Whether evaluating `expr` may assign a variable of the function. Only its own code can:
/// a compiled body makes no closure. Answers `true` for what it does not look into.
fn may_assign(expr: &Expr) -> bool {
    match expr {
        Expr::Undefined
        | Expr::Null
        | Expr::Bool(_)
        | Expr::Number(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Ident(_)
        | Expr::This => false,
        Expr::Member { object, .. } => may_assign(object),
        Expr::Index { object, index } => may_assign(object) || may_assign(index),
        Expr::Binary { left, right, .. } | Expr::Logical { left, right, .. } => {
            may_assign(left) || may_assign(right)
        }
        _ => true,
    }
}

const fn binary_of(op: AssignOp) -> Option<BinaryOp> {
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
