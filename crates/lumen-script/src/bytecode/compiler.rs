//! Compiles a function body to `Code`, resolving its variables to registers.

mod control;
mod destructure;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{Code, Key, Location, ObjectEntry, Op, Reg, Site, TryHandler, THIS};
use super::{MAX_CODE_OPS, MAX_COMPILE_DEPTH, MAX_FRAME_REGISTERS};
use crate::ast::{
    ArrayItem, AssignOp, AssignTarget, BinaryOp, BindingPattern, CallArg, Expr, FnNode, LogicalOp,
    LoopBinding, ObjectPatternProp, ObjectProp, Stmt, SwitchCase, UnaryOp, UpdateOp,
};
use crate::bigint::BigInt;
use crate::ident::Ident;
use crate::vm::{describe_constructor, describe_source};
use crate::JsStr;

/// Whether a body has a loop, so that compiling it pays off in its first call.
pub(super) fn has_loop(stmts: &[Stmt]) -> bool {
    let mut pending: Vec<&Stmt> = stmts.iter().collect();
    while let Some(stmt) = pending.pop() {
        match stmt {
            Stmt::While { .. }
            | Stmt::DoWhile { .. }
            | Stmt::For { .. }
            | Stmt::ForIn { .. }
            | Stmt::ForOf { .. } => return true,
            Stmt::Block(list) => pending.extend(list),
            Stmt::Labeled { body, .. } => pending.push(body),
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
    false
}

/// The bytecode of `node`, or `None` when its body needs the tree walker: it makes closures
/// or classes, uses `arguments`, `eval`, `with`, `try`, labels, `for-in`, `for-of`,
/// destructuring or another construct not listed here, or is too large.
pub(super) fn compile(node: &FnNode) -> Option<Code> {
    let mut needs_closures = false;
    let code = compile_mode(node, false, &mut needs_closures);
    if needs_closures {
        compile_mode(node, true, &mut needs_closures)
    } else {
        code
    }
}

fn compile_mode(node: &FnNode, closure_mode: bool, needs_closures: &mut bool) -> Option<Code> {
    if node.suspendable.is_some() || node.is_generator {
        return None;
    }
    let mut compiler = Compiler {
        closure_mode,
        closure_own_this: !node.is_arrow,
        inherit_arguments: node.is_arrow,
        ..Compiler::default()
    };
    compiler.scopes.push(HashMap::new());
    if closure_mode {
        compiler.scope_ids.push(0);
        compiler.closure_scope_count = 1;
        if !node.is_arrow {
            compiler.record_binding(THIS, &JsStr::from("this"))?;
        }
    }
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
    // Only a function that names arguments gets the object; arrows read the enclosing one.
    let arguments = if node.uses_arguments && !node.is_arrow {
        let name = JsStr::constant("arguments");
        let reg = compiler.temp()?;
        compiler.scopes.first_mut()?.insert(name.clone(), reg);
        compiler.record_binding(reg, &name)?;
        Some(super::ArgumentsBinding {
            reg,
            callee: !node.is_strict,
        })
    } else {
        None
    };
    // `let` and `const` get their registers up front too: variables come before temporaries.
    let mut declarations = 0usize;
    let lexical = &mut compiler.lexical;
    let has_finally = visit_lexical(&node.body, &mut |name| {
        declarations = declarations.saturating_add(1);
        lexical.insert(name.clone());
    });
    if has_finally {
        // A return keeps its value here while finally blocks run.
        compiler.return_save = Some(compiler.temp()?);
    }
    compiler.next_lexical = compiler.top;
    compiler.reserve(declarations)?;
    for stmt in node.body.iter() {
        if compiler.stmt(stmt).is_none() {
            *needs_closures = compiler.found_closure && !closure_mode;
            return None;
        }
    }
    compiler.emit(Op::ReturnUndefined)?;
    let closure_info = closure_mode.then(|| {
        Box::new(super::ClosureInfo {
            bindings: std::mem::take(&mut compiler.closure_bindings).into_boxed_slice(),
            scopes: compiler.closure_scope_count,
            own_this: compiler.closure_own_this,
        })
    });
    Some(Code {
        iterator_count: compiler.iterator_count,
        iterator_ranges: compiler.iterator_ranges.into_boxed_slice(),
        closure_info,
        arguments,
        ops: compiler.ops.into_boxed_slice(),
        read_hints: compiler
            .sites
            .iter()
            .map(|_| std::sync::atomic::AtomicU32::new(u32::MAX))
            .collect(),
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
                match prop {
                    ObjectPatternProp::Prop { pattern, .. } => {
                        visit_pattern_idents(pattern, visit);
                    }
                    ObjectPatternProp::Rest(name) => visit(&JsStr::name(name)),
                    ObjectPatternProp::RestTarget(_) => {}
                }
            }
        }
        BindingPattern::Array(items) => {
            for item in items {
                match item {
                    crate::ast::ArrayPatternElem::Hole => {}
                    crate::ast::ArrayPatternElem::Elem { pattern, .. } => {
                        visit_pattern_idents(pattern, visit);
                    }
                    crate::ast::ArrayPatternElem::Rest(pattern) => {
                        visit_pattern_idents(pattern, visit);
                    }
                }
            }
        }
        BindingPattern::Target(_) => {}
    }
}

/// Calls `visit` for every `let` and `const` declaration in the statements the compiler
/// supports.
fn visit_lexical(stmts: &[Stmt], visit: &mut impl FnMut(&JsStr)) -> bool {
    let mut has_finally = false;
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
            Stmt::ForIn {
                pattern,
                binding,
                body,
                ..
            }
            | Stmt::ForOf {
                pattern,
                binding,
                body,
                ..
            } => {
                if matches!(binding, LoopBinding::Let | LoopBinding::Const) {
                    visit_pattern_idents(pattern, visit);
                }
                pending.push(body);
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::Labeled { body, .. } => {
                pending.push(body)
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                pending.extend(try_block);
                if let Some(param) = catch_param {
                    visit(param);
                }
                if let Some(catch_block) = catch_block {
                    pending.extend(catch_block);
                }
                if let Some(finally_block) = finally_block {
                    has_finally = true;
                    pending.extend(finally_block);
                }
            }
            _ => {}
        }
    }
    has_finally
}

/// The jumps out of one loop or `switch`, patched once its end is known.
#[derive(Default)]
struct Breakable {
    break_cleanups: usize,
    continue_cleanups: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
    is_loop: bool,
    labels: Vec<String>,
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
    pending_labels: Vec<String>,
    closure_mode: bool,
    found_closure: bool,
    closure_own_this: bool,
    scope_ids: Vec<u16>,
    closure_scope_count: u16,
    closure_bindings: Vec<Option<super::ClosureBinding>>,
    refresh_scope: Option<u16>,
    active_iterators: Vec<u16>,
    cleanups: Vec<control::Cleanup>,
    guards: Vec<control::Guard>,
    finalizers: Vec<control::Finalizer>,
    return_save: Option<Reg>,
    inherit_arguments: bool,
    iterator_count: u16,
    iterator_ranges: Vec<super::IteratorRange>,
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
        if self.closure_mode {
            self.record_binding(reg, name)?;
        }
        Some(reg)
    }

    /// The register of `name`, or `None` for a name the body does not declare.
    fn enter_scope(&mut self) -> Option<()> {
        self.scopes.push(HashMap::new());
        if self.closure_mode {
            let id = self.closure_scope_count;
            self.closure_scope_count = id.checked_add(1)?;
            self.scope_ids.push(id);
            self.emit(Op::ResetClosureScope { scope: id })?;
        }
        Some(())
    }

    fn leave_scope(&mut self) {
        self.scopes.pop();
        if self.closure_mode {
            self.scope_ids.pop();
        }
    }

    fn record_binding(&mut self, reg: Reg, name: &JsStr) -> Option<()> {
        if !self.closure_mode {
            return Some(());
        }
        let scope = *self.scope_ids.last()?;
        let index = usize::from(reg);
        if self.closure_bindings.len() <= index {
            self.closure_bindings.resize_with(index + 1, || None);
        }
        self.closure_bindings[index] = Some(super::ClosureBinding {
            name: name.clone(),
            scope,
        });
        Some(())
    }

    fn declare_scope_binding(&mut self, name: &JsStr, reg: Reg) -> Option<()> {
        self.record_binding(reg, name)?;
        self.scopes.last_mut()?.insert(name.clone(), reg);
        Some(())
    }

    fn read_local(&self, dst: Reg, src: Reg) -> Op {
        if self.closure_mode {
            Op::LoadLocal { dst, src }
        } else {
            Op::Move { dst, src }
        }
    }

    fn local(&self, name: &str) -> Option<Reg> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    /// The table entry of a name looked up in the environments. A `let` used outside its
    /// block or before it is declared is left to the tree walker.
    fn name(&mut self, name: &JsStr) -> Option<u16> {
        let inherited = self.inherit_arguments && name.as_ref() == "arguments";
        if self.lexical.contains(name) || (is_reserved(name) && !inherited) {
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
            | Op::JumpIfStrictEq { to: target, .. }
            | Op::IterNext { done: target, .. },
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
                self.enter_scope()?;
                for stmt in list {
                    self.stmt(stmt)?;
                }
                self.leave_scope();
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
                fresh_scope,
            } => {
                self.enter_scope()?;
                let labels = std::mem::take(&mut self.pending_labels);
                if let Some(init) = init {
                    self.stmt(init)?;
                }
                self.pending_labels = labels;
                if self.closure_mode && *fresh_scope {
                    self.refresh_scope = self.scope_ids.last().copied();
                }
                self.loop_stmt(cond.as_deref(), update.as_deref(), body, false)?;
                self.leave_scope();
            }
            Stmt::ForIn {
                pattern,
                binding,
                iterable,
                body,
            } => self.for_in_stmt((pattern, *binding), iterable, body)?,
            Stmt::ForOf {
                pattern,
                binding,
                iterable,
                body,
                is_await: false,
            } => self.for_of_stmt((pattern, *binding), iterable, body)?,
            Stmt::Switch {
                discriminant,
                cases,
            } => self.switch(discriminant, cases)?,
            Stmt::Labeled { label, body } => {
                let mut target: &Stmt = body;
                let mut depth = 0;
                while let Stmt::Labeled { body, .. } = target {
                    depth += 1;
                    if depth > MAX_COMPILE_DEPTH {
                        return None;
                    }
                    target = body;
                }
                if matches!(
                    target,
                    Stmt::While { .. }
                        | Stmt::DoWhile { .. }
                        | Stmt::For { .. }
                        | Stmt::ForIn { .. }
                        | Stmt::ForOf { .. }
                ) {
                    self.pending_labels.push(label.clone());
                    self.stmt(body)?;
                } else {
                    self.breakables.push(Breakable {
                        break_cleanups: self.cleanups.len(),
                        continue_cleanups: self.cleanups.len(),
                        labels: vec![label.clone()],
                        ..Breakable::default()
                    });
                    self.stmt(body)?;
                    for jump in self.breakables.pop()?.breaks {
                        self.patch_here(jump)?;
                    }
                }
            }
            Stmt::Break(label) => {
                let index = match label {
                    Some(label) => self
                        .breakables
                        .iter()
                        .rposition(|b| b.labels.iter().any(|l| l == label))?,
                    None => self.breakables.len().checked_sub(1)?,
                };
                let keep = self.breakables[index].break_cleanups;
                self.unwind(keep)?;
                let jump = self.emit(Op::Jump { to: 0 })?;
                self.breakables[index].breaks.push(jump);
            }
            Stmt::Continue(label) => {
                let index = match label {
                    Some(label) => self
                        .breakables
                        .iter()
                        .rposition(|b| b.is_loop && b.labels.iter().any(|l| l == label))?,
                    None => self.breakables.iter().rposition(|b| b.is_loop)?,
                };
                let keep = self.breakables[index].continue_cleanups;
                self.unwind(keep)?;
                let jump = self.emit(Op::Jump { to: 0 })?;
                self.breakables[index].continues.push(jump);
            }
            Stmt::Return(None) if self.has_active_finally() => {
                let saved = self.return_save?;
                self.emit(Op::Undefined { dst: saved })?;
                self.unwind(0)?;
                self.emit(Op::Return { src: saved })?;
            }
            Stmt::Return(Some(expr)) if self.has_active_finally() => {
                let saved = self.return_save?;
                let value = self.value(expr)?;
                self.emit(Op::Move {
                    dst: saved,
                    src: value,
                })?;
                self.unwind(0)?;
                self.emit(Op::Return { src: saved })?;
            }
            Stmt::Return(None) => {
                self.close_iterators(0)?;
                self.emit(Op::ReturnUndefined)?;
            }
            Stmt::Return(Some(expr)) => {
                let src = if self.active_iterators.is_empty() {
                    self.operand(expr)?
                } else {
                    self.value(expr)?
                };
                self.close_iterators(0)?;
                self.emit(Op::Return { src })?;
            }
            Stmt::Throw(expr) => {
                let src = self.operand(expr)?;
                self.emit(Op::Throw { src })?;
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => self.try_stmt(
                try_block,
                catch_param.as_ref(),
                catch_block.as_deref(),
                finally_block.as_deref(),
            )?,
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
            BindingPattern::Object(_) | BindingPattern::Array(_) => {
                let src = self.value(init?)?;
                self.bind_pattern(pattern, src, is_var)
            }
            BindingPattern::Target(_) => None,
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
                    self.declare_scope_binding(name, reg)?;
                    reg
                }
            }
        };
        self.emit(Op::SetLocal { dst, src }).map(drop)
    }

    fn for_in_stmt(
        &mut self,
        head: (&BindingPattern, LoopBinding),
        iterable: &Expr,
        body: &Stmt,
    ) -> Option<()> {
        let labels = std::mem::take(&mut self.pending_labels);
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

        self.enter_scope()?;
        self.bind_loop_head(head, item)?;
        self.breakables.push(Breakable {
            break_cleanups: self.cleanups.len(),
            continue_cleanups: self.cleanups.len(),
            is_loop: true,
            labels,
            ..Breakable::default()
        });
        self.stmt(body)?;
        self.leave_scope();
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

    fn close_iterators(&mut self, keep: usize) -> Option<()> {
        self.unwind(keep)
    }

    fn for_of_stmt(
        &mut self,
        head: (&BindingPattern, LoopBinding),
        iterable: &Expr,
        body: &Stmt,
    ) -> Option<()> {
        let labels = std::mem::take(&mut self.pending_labels);
        let object = self.value(iterable)?;
        let item = self.temp()?;
        let iterator = self.iterator_count;
        self.iterator_count = iterator.checked_add(1)?;
        self.emit(Op::IterOpen {
            iterator,
            src: object,
        })?;
        let start = self.here()?;
        let exit = self.emit(Op::IterNext {
            iterator,
            dst: item,
            done: 0,
        })?;
        let body_start = self.here()?;
        let outer = self.cleanups.len();
        self.active_iterators.push(iterator);
        self.cleanups.push(control::Cleanup::Iterator(iterator));
        self.enter_scope()?;
        self.bind_loop_head(head, item)?;
        self.breakables.push(Breakable {
            is_loop: true,
            labels,
            break_cleanups: outer,
            continue_cleanups: outer + 1,
            ..Breakable::default()
        });
        self.stmt(body)?;
        self.leave_scope();
        let body_end = self.here()?;
        self.iterator_ranges.push(super::IteratorRange {
            iterator,
            start: body_start,
            end: body_end,
            discard: false,
        });
        self.active_iterators.pop();
        self.cleanups.pop();
        let breakable = self.breakables.pop()?;
        for jump in breakable.continues {
            self.patch(jump, body_end);
        }
        self.emit(Op::Loop { to: start })?;
        self.patch_here(exit)?;
        for jump in breakable.breaks {
            self.patch_here(jump)?;
        }
        Some(())
    }

    /// Takes the value of one iteration of `for...in` or `for...of` into the head. `let` and
    /// `const` bind it in the fresh scope of the iteration, shadowing a parameter or variable
    /// of the same name outside the loop (`for (let o in a)` leaves the outer `o` alone);
    /// `var` sets the variable of the function and a bare head assigns its targets.
    fn bind_loop_head(
        &mut self,
        (pattern, binding): (&BindingPattern, LoopBinding),
        item: Reg,
    ) -> Option<()> {
        match (pattern, binding) {
            (BindingPattern::Ident(name), LoopBinding::Let | LoopBinding::Const) => {
                self.declare_loop_item(name, item)
            }
            (_, LoopBinding::Let | LoopBinding::Const | LoopBinding::Assign) => {
                self.bind_pattern(pattern, item, false)
            }
            (_, LoopBinding::Var) => self.bind_pattern(pattern, item, true),
        }
    }

    fn declare_loop_item(&mut self, name: &JsStr, item: Reg) -> Option<()> {
        if is_reserved(name) {
            return None;
        }
        let reg = Reg::try_from(self.next_lexical).ok()?;
        self.next_lexical += 1;
        self.declare_scope_binding(name, reg)?;
        self.emit(Op::SetLocal {
            dst: reg,
            src: item,
        })
        .map(drop)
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
                    self.declare_scope_binding(name, reg)?;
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
        let refresh = self.refresh_scope.take();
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
            break_cleanups: self.cleanups.len(),
            continue_cleanups: self.cleanups.len(),
            is_loop: true,
            labels: std::mem::take(&mut self.pending_labels),
            ..Breakable::default()
        });
        self.stmt(body)?;
        let breakable = self.breakables.pop()?;
        let next = self.here()?;
        for jump in breakable.continues {
            self.patch(jump, next);
        }
        if let Some(scope) = refresh {
            self.emit(Op::RefreshClosureScope { scope })?;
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
        self.enter_scope()?;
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
        self.breakables.push(Breakable {
            break_cleanups: self.cleanups.len(),
            continue_cleanups: self.cleanups.len(),
            ..Breakable::default()
        });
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
        self.leave_scope();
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
                self.emit(self.read_local(value, reg))?;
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
                if !self.closure_mode {
                    return Some(reg);
                }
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
            Expr::This => self.read_local(dst, THIS),
            Expr::Function(function) => {
                if !self.closure_mode {
                    self.found_closure = true;
                    return None;
                }
                Op::Closure {
                    dst,
                    site: self.site(Site::Closure {
                        function: Arc::clone(function),
                        scopes: self.scope_ids.clone().into_boxed_slice(),
                    })?,
                }
            }
            Expr::Ident(ident) => match self.local(ident.name()) {
                Some(src) => self.read_local(dst, src),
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
                    let key = self.index_key(index)?;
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
                let key = self.index_key(index)?;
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
                let label = describe_constructor(callee);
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

    /// Compiles a bracket key: constant non-numeric string keys fold directly into
    /// `Key::Named` so reads, writes and method calls hit inline caches and built-in fast paths.
    fn index_key(&mut self, index: &Expr) -> Option<Key> {
        if let Expr::Str(text) = index {
            if !text.is_empty() && !text.bytes().all(|b| b.is_ascii_digit()) {
                return Some(Key::Named(text.as_str().into()));
            }
        }
        Some(Key::Register(self.key(index)?))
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
            (None, Expr::Index { index, .. }) => self.index_key(index)?,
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
        if let AssignTarget::Pattern(pattern) = target {
            if op != AssignOp::Assign {
                return None;
            }
            self.expr_into(value, dst)?;
            return self.bind_pattern(pattern, dst, false);
        }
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
                        reads.then_some(self.read_local(into, reg)),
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
                (object, location, self.index_key(index)?)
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
                    Expr::Index { index, .. } => self.index_key(index)?,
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
                    Some(src) => self.read_local(reg, src),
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
                    Expr::OptionalIndex { index, .. } => self.index_key(index)?,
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
