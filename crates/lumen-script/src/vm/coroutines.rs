//! Generators and async functions: bodies that stop at a `yield` or `await` and go on later.
//!
//! `crate::suspend` turned each body into statements among which every suspension stands on
//! its own. This module runs them with the position kept in explicit [`Frame`]s instead of the
//! native stack: suspending moves the frames and the scopes into the [`Coroutine`], resuming
//! puts them back. Statements that cannot suspend run through `exec_stmt` as usual.

use std::collections::VecDeque;
use std::sync::Arc;

use lumen_dom::Document;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::BudgetCounter;

use super::iteration::ScriptIterator;
use super::modules::RunningModule;
use super::{
    host_object_tag, host_usize_field, make_arena_promise_object, CodeOrigin, ControlFlow,
    EvalAbort, EventRuntimeState, PromiseReaction, PromiseStatus, ReceiverKey, Scope,
    ScriptContext, ScriptValue,
};
use crate::ast::{CoEach, CoList, CoLoop, CoStmt, CoTry, Expr, FnNode, SuspendKind};

/// What a suspended body goes on with.
#[derive(Debug, Clone)]
pub(super) enum Resume {
    /// `next(value)`, or an awaited promise that was fulfilled with `value`.
    Next(ScriptValue),
    /// `throw(value)`, or an awaited promise that was rejected with `value`.
    Throw(ScriptValue),
    /// `return(value)`.
    Return(ScriptValue),
}

/// A call of a generator or async function.
#[derive(Debug, Clone)]
pub(super) struct Coroutine {
    function: Arc<FnNode>,
    /// The scopes of the body, without the global one.
    scopes: Vec<Scope>,
    frames: Vec<Frame>,
    super_class: Option<usize>,
    origin: CodeOrigin,
    /// Set when the body is the one of a module.
    module: Option<RunningModule>,
    /// The promise an async function returned.
    promise: Option<usize>,
    started: bool,
    /// The hidden variable that receives the value of the next resumption.
    into: Option<String>,
    /// Calls of an async generator's methods not answered yet, with their promises. The first
    /// one is running when `awaiting` is set.
    requests: VecDeque<(Resume, usize)>,
    awaiting: bool,
}

/// An entry of `ScriptContext::coroutines`.
#[derive(Debug, Clone)]
pub(super) enum CoroutineSlot {
    Suspended(Box<Coroutine>),
    Running,
    Finished,
}

#[derive(Debug, Clone)]
struct Frame {
    /// Scopes on the stack when the frame was entered.
    base: usize,
    kind: FrameKind,
}

#[derive(Debug, Clone)]
enum FrameKind {
    List {
        list: Arc<CoList>,
        index: usize,
    },
    Loop {
        node: Arc<CoLoop>,
        phase: LoopPhase,
    },
    Each {
        node: Arc<CoEach>,
        iterator: ScriptIterator,
        phase: EachPhase,
    },
    Switch,
    Labeled(String),
    Try {
        node: Arc<CoTry>,
        stage: TryStage,
    },
    Delegate {
        iterator: ScriptIterator,
        into: Option<String>,
        phase: DelegatePhase,
    },
}

#[derive(Debug, Clone, Copy)]
enum LoopPhase {
    BeforeTest,
    Test,
    Body,
    Update,
}

#[derive(Debug, Clone)]
enum EachPhase {
    Next,
    /// `for await` waits for the promise of the next `{ value, done }`.
    AwaitingStep,
    /// `for await` waits for a value of an ordinary iterator.
    AwaitingValue,
    /// What an awaited promise was fulfilled with: a `{ value, done }` when the flag is set,
    /// otherwise the value itself.
    Awaited(ScriptValue, bool),
}

#[derive(Debug, Clone)]
enum TryStage {
    Block,
    Catch,
    /// Holds how the statement goes on after `finally`.
    Finally(Pending),
}

/// A [`ControlFlow`] kept while `finally` runs.
#[derive(Debug, Clone)]
enum Pending {
    None,
    Return(ScriptValue),
    Break(Option<String>),
    Continue(Option<String>),
    Throw(ScriptValue),
}

#[derive(Debug, Clone)]
enum DelegatePhase {
    /// Passes what the body was resumed with to the inner iterator.
    Call(Resume),
    /// An async generator waits for the promise of the inner `{ value, done }`; the flag tells
    /// a call of `return()`.
    AwaitingStep(bool),
    /// The inner `{ value, done }`.
    Step(ScriptValue, bool),
    /// The value is out; the next resumption is passed on.
    Yielded,
}

impl From<ControlFlow> for Pending {
    fn from(flow: ControlFlow) -> Self {
        match flow {
            ControlFlow::None => Self::None,
            ControlFlow::Return(value) => Self::Return(value),
            ControlFlow::Break(label) => Self::Break(label),
            ControlFlow::Continue(label) => Self::Continue(label),
            ControlFlow::Throw(value) => Self::Throw(value),
        }
    }
}

impl From<Pending> for ControlFlow {
    fn from(flow: Pending) -> Self {
        match flow {
            Pending::None => Self::None,
            Pending::Return(value) => Self::Return(value),
            Pending::Break(label) => Self::Break(label),
            Pending::Continue(label) => Self::Continue(label),
            Pending::Throw(value) => Self::Throw(value),
        }
    }
}

/// How far a body ran.
enum Outcome {
    Await(ScriptValue),
    Yield(ScriptValue),
    Returned(ScriptValue),
    Threw(ScriptValue),
}

/// What one step of a body did.
enum Step {
    Flow(ControlFlow),
    Suspend(Outcome),
}

/// How a loop reacts to the way its body ended.
pub(super) enum LoopFlow {
    NextIteration,
    Stop,
    /// Leaves the loop and goes on outside it.
    Exit(ControlFlow),
}

/// Reads `flow` for a loop written after `labels`.
pub(super) fn loop_flow(flow: ControlFlow, labels: &[String]) -> LoopFlow {
    match flow {
        ControlFlow::None | ControlFlow::Continue(None) => LoopFlow::NextIteration,
        ControlFlow::Continue(Some(label)) if labels.contains(&label) => LoopFlow::NextIteration,
        ControlFlow::Break(None) => LoopFlow::Stop,
        other => LoopFlow::Exit(other),
    }
}

impl Coroutine {
    /// Calls `visit` with every value the coroutine keeps, for the garbage collector.
    pub(super) fn visit_values(&self, mut visit: impl FnMut(&ScriptValue)) {
        if let Some(module) = &self.module {
            visit(&ScriptValue::ObjectRef(module.exports));
        }
        let mut resume = |resume: &Resume| {
            let (Resume::Next(value) | Resume::Throw(value) | Resume::Return(value)) = resume;
            visit(value);
        };
        for (request, _) in &self.requests {
            resume(request);
        }
        for frame in &self.frames {
            if let FrameKind::Delegate {
                phase: DelegatePhase::Call(request),
                ..
            } = &frame.kind
            {
                resume(request);
            }
        }
        for frame in &self.frames {
            match &frame.kind {
                FrameKind::Each {
                    iterator, phase, ..
                } => {
                    visit_iterator(iterator, &mut visit);
                    if let EachPhase::Awaited(value, _) = phase {
                        visit(value);
                    }
                }
                FrameKind::Delegate {
                    iterator, phase, ..
                } => {
                    visit_iterator(iterator, &mut visit);
                    if let DelegatePhase::Step(value, _) = phase {
                        visit(value);
                    }
                }
                FrameKind::Try {
                    stage: TryStage::Finally(Pending::Return(value) | Pending::Throw(value)),
                    ..
                } => visit(value),
                _ => {}
            }
        }
    }

    pub(super) fn scopes(&self) -> &[Scope] {
        &self.scopes
    }

    pub(super) const fn super_class(&self) -> Option<usize> {
        self.super_class
    }

    /// Arena entries its iterators use: built-in iterators, then generators.
    pub(super) fn iterator_ids(&self) -> impl Iterator<Item = (Option<usize>, Option<usize>)> + '_ {
        self.frames.iter().filter_map(|frame| match &frame.kind {
            FrameKind::Each { iterator, .. } | FrameKind::Delegate { iterator, .. } => {
                match iterator {
                    ScriptIterator::Builtin(id) => Some((Some(*id), None)),
                    ScriptIterator::Generator(id) => Some((None, Some(*id))),
                    _ => None,
                }
            }
            _ => None,
        })
    }
}

fn visit_iterator(iterator: &ScriptIterator, visit: &mut impl FnMut(&ScriptValue)) {
    match iterator {
        ScriptIterator::Array(array, _) => visit(&ScriptValue::Array(array.clone())),
        ScriptIterator::Values(values) => values.as_slice().iter().for_each(visit),
        ScriptIterator::Script(object) => visit(object),
        ScriptIterator::Builtin(_) | ScriptIterator::Generator(_) => {}
    }
}

impl ScriptContext {
    /// Calls a function whose body can suspend, with its scopes ready. An async function runs
    /// up to its first `await` and returns its promise; a generator returns its object without
    /// running.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_coroutine(
        &mut self,
        doc: &mut Document,
        function: Arc<FnNode>,
        scopes: Vec<Scope>,
        super_class: Option<usize>,
        origin: CodeOrigin,
        module: Option<RunningModule>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        self.alloc_heap(std::mem::size_of::<Coroutine>())?;
        let promise = if function.is_async && !function.is_generator {
            Some(self.alloc_promise(PromiseStatus::Pending)?)
        } else {
            None
        };
        let kind = if function.is_async {
            "async_generator"
        } else {
            "generator"
        };
        let id = self.coroutines.len();
        self.coroutines
            .push(CoroutineSlot::Suspended(Box::new(Coroutine {
                function,
                scopes,
                frames: Vec::new(),
                super_class,
                origin,
                module,
                promise,
                started: false,
                into: None,
                requests: VecDeque::new(),
                awaiting: false,
            })));
        if let Some(promise) = promise {
            let resume = Resume::Next(ScriptValue::Undefined);
            self.run_coroutine(doc, id, resume, fuel, depth, event)?;
            return Ok(make_arena_promise_object(promise));
        }
        Ok(ScriptValue::Object(
            vec![
                (
                    "__lumen_kind".to_string(),
                    ScriptValue::String(kind.to_string().into()),
                ),
                (
                    "__lumen_coroutine_id".to_string(),
                    ScriptValue::Number(id as f64),
                ),
            ]
            .into(),
        ))
    }

    /// Goes on with the coroutine `id` once the promise it awaits is settled.
    pub(super) fn resume_awaiting(
        &mut self,
        doc: &mut Document,
        id: usize,
        fulfilled: bool,
        value: ScriptValue,
        fuel: &mut BudgetCounter,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(), LumenError> {
        let resume = if fulfilled {
            Resume::Next(value)
        } else {
            Resume::Throw(value)
        };
        self.run_coroutine(doc, id, resume, fuel, 0, event)
    }

    /// Runs an async function or async generator until it awaits, yields or ends.
    fn run_coroutine(
        &mut self,
        doc: &mut Document,
        id: usize,
        mut resume: Resume,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<(), LumenError> {
        loop {
            let Some(mut coroutine) = self.take_coroutine(id) else {
                return Ok(());
            };
            coroutine.awaiting = false;
            let outcome = self.drive(
                doc,
                &mut coroutine,
                resume,
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            let is_generator = coroutine.function.is_generator;
            match outcome {
                Outcome::Await(value) => {
                    coroutine.awaiting = true;
                    self.put_coroutine(id, coroutine);
                    let promise = self.promise_for_value(value)?;
                    return self.attach_promise_reaction(
                        promise,
                        PromiseReaction {
                            coroutine: Some(id),
                            ..PromiseReaction::default()
                        },
                    );
                }
                Outcome::Yield(value) => {
                    let request = coroutine.requests.pop_front();
                    let next = coroutine.requests.front().map(|(resume, _)| resume.clone());
                    self.put_coroutine(id, coroutine);
                    if let Some((_, promise)) = request {
                        let result = self.iterator_result(value, false)?;
                        self.settle_promise(promise, true, result)?;
                    }
                    match next {
                        Some(next) => resume = next,
                        None => return Ok(()),
                    }
                }
                Outcome::Returned(value) if is_generator => {
                    let mut requests = coroutine.requests;
                    if let Some((_, promise)) = requests.pop_front() {
                        let result = self.iterator_result(value, true)?;
                        self.settle_promise(promise, true, result)?;
                    }
                    return self.finish_requests(requests);
                }
                Outcome::Threw(value) if is_generator => {
                    let mut requests = coroutine.requests;
                    if let Some((_, promise)) = requests.pop_front() {
                        self.settle_promise(promise, false, value)?;
                    }
                    return self.finish_requests(requests);
                }
                Outcome::Returned(value) => {
                    return match coroutine.promise {
                        Some(promise) => self.resolve_promise_with(promise, value),
                        None => Ok(()),
                    }
                }
                Outcome::Threw(value) => {
                    return match coroutine.promise {
                        Some(promise) => self.settle_promise(promise, false, value),
                        None => Ok(()),
                    }
                }
            }
        }
    }

    /// Answers calls of the methods of an async generator that has ended.
    fn finish_requests(&mut self, requests: VecDeque<(Resume, usize)>) -> Result<(), LumenError> {
        for (request, promise) in requests {
            match request {
                Resume::Next(_) => {
                    let result = self.iterator_result(ScriptValue::Undefined, true)?;
                    self.settle_promise(promise, true, result)?;
                }
                Resume::Return(value) => {
                    let result = self.iterator_result(value, true)?;
                    self.settle_promise(promise, true, result)?;
                }
                Resume::Throw(value) => self.settle_promise(promise, false, value)?,
            }
        }
        Ok(())
    }

    /// Takes coroutine `id` to run it; `None` when it is running or has ended. It stays ended
    /// unless [`Self::put_coroutine`] gives it back.
    fn take_coroutine(&mut self, id: usize) -> Option<Box<Coroutine>> {
        let slot = self.coroutines.get_mut(id)?;
        if !matches!(slot, CoroutineSlot::Suspended(_)) {
            return None;
        }
        match std::mem::replace(slot, CoroutineSlot::Running) {
            CoroutineSlot::Suspended(coroutine) => Some(coroutine),
            _ => None,
        }
    }

    fn put_coroutine(&mut self, id: usize, coroutine: Box<Coroutine>) {
        if let Some(slot) = self.coroutines.get_mut(id) {
            *slot = CoroutineSlot::Suspended(coroutine);
        }
    }

    /// The coroutine behind a generator object, and whether the generator is async.
    fn generator_id(value: &ScriptValue) -> Option<(usize, bool)> {
        let ScriptValue::Object(pairs) = value else {
            return None;
        };
        let is_async = match host_object_tag(pairs) {
            Some("generator") => false,
            Some("async_generator") => true,
            _ => return None,
        };
        host_usize_field(pairs, "__lumen_coroutine_id").map(|id| (id, is_async))
    }

    /// The coroutine behind `value` when it is the object of an ordinary generator.
    pub(super) fn sync_generator_id(value: &ScriptValue) -> Option<usize> {
        match Self::generator_id(value) {
            Some((id, false)) => Some(id),
            _ => None,
        }
    }

    /// Runs a generator until it yields or ends: the value, and whether it ended.
    pub(super) fn resume_generator(
        &mut self,
        doc: &mut Document,
        id: usize,
        resume: Resume,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(ScriptValue, bool), EvalAbort> {
        if matches!(self.coroutines.get(id), Some(CoroutineSlot::Running)) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!("generator is already running {}", self.describe_origin()),
            )));
        }
        let depth = depth.saturating_add(1);
        self.check_call_depth(depth)?;
        let Some(mut coroutine) = self.take_coroutine(id) else {
            return match resume {
                Resume::Next(_) => Ok((ScriptValue::Undefined, true)),
                Resume::Return(value) => Ok((value, true)),
                Resume::Throw(value) => Err(EvalAbort::JsThrow(value)),
            };
        };
        let result = self.drive(doc, &mut coroutine, resume, fuel, depth, event);
        match result {
            Ok(Outcome::Yield(value)) => {
                self.put_coroutine(id, coroutine);
                Ok((value, false))
            }
            Ok(Outcome::Returned(value)) => {
                self.finish_coroutine(id);
                Ok((value, true))
            }
            Ok(Outcome::Threw(value)) => {
                self.finish_coroutine(id);
                Err(EvalAbort::JsThrow(value))
            }
            // The parser allows `await` only in async functions.
            Ok(Outcome::Await(_)) => {
                self.finish_coroutine(id);
                Ok((ScriptValue::Undefined, true))
            }
            Err(err) => {
                self.finish_coroutine(id);
                Err(EvalAbort::Lumen(err))
            }
        }
    }

    fn finish_coroutine(&mut self, id: usize) {
        if let Some(slot) = self.coroutines.get_mut(id) {
            *slot = CoroutineSlot::Finished;
        }
    }

    /// `next`, `return` and `throw` of a generator object. `None` for other methods.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn generator_method(
        &mut self,
        doc: &mut Document,
        generator: &ScriptValue,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        let Some((id, is_async)) = Self::generator_id(generator) else {
            return Ok(None);
        };
        let value = args.into_iter().next().unwrap_or(ScriptValue::Undefined);
        let resume = match method {
            "next" => Resume::Next(value),
            "return" => Resume::Return(value),
            "throw" => Resume::Throw(value),
            "@@iterator" if !is_async => return Ok(Some(generator.clone())),
            "@@asyncIterator" if is_async => return Ok(Some(generator.clone())),
            _ => return Ok(None),
        };
        if !is_async {
            let (value, done) = self.resume_generator(doc, id, resume, fuel, depth, event)?;
            return Ok(Some(self.iterator_result(value, done)?));
        }
        let promise = self.alloc_promise(PromiseStatus::Pending)?;
        match self.coroutines.get_mut(id) {
            Some(CoroutineSlot::Suspended(coroutine)) => {
                let idle = !coroutine.awaiting && coroutine.requests.is_empty();
                coroutine.requests.push_back((resume.clone(), promise));
                if idle {
                    self.run_coroutine(doc, id, resume, fuel, depth.saturating_add(1), event)?;
                }
            }
            _ => self.finish_requests(VecDeque::from([(resume, promise)]))?,
        }
        Ok(Some(make_arena_promise_object(promise)))
    }

    /// Runs `coroutine` from where it stopped until it suspends again or ends.
    fn drive(
        &mut self,
        doc: &mut Document,
        coroutine: &mut Coroutine,
        resume: Resume,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<Outcome, LumenError> {
        let caller_scopes = self.scopes.split_off(1);
        self.parked_scopes.push(caller_scopes);
        self.scopes.append(&mut coroutine.scopes);
        let caller_super = std::mem::replace(&mut self.active_super_class, coroutine.super_class);
        let active = self.active_origins.len();
        self.active_origins.push(coroutine.origin);
        let caller_url = self.current_script_url.clone();
        if let Some(module) = &coroutine.module {
            self.module_exports_stack.push(module.exports);
            self.current_script_url = Some(module.url.clone());
        }
        let result = self.drive_frames(doc, coroutine, resume, fuel, depth, event);
        if coroutine.module.is_some() {
            self.module_exports_stack.pop();
            self.current_script_url = caller_url;
        }
        self.active_origins.truncate(active);
        if active == 0 && matches!(result, Ok(Outcome::Threw(_))) {
            self.failed_script = Some(coroutine.origin.script);
        }
        self.active_super_class = caller_super;
        coroutine.scopes = self.scopes.split_off(1);
        let caller_scopes = self.parked_scopes.pop().unwrap_or_default();
        self.scopes.extend(caller_scopes);
        result
    }

    fn drive_frames(
        &mut self,
        doc: &mut Document,
        coroutine: &mut Coroutine,
        resume: Resume,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Outcome, LumenError> {
        let mut flow = if coroutine.started {
            self.receive(coroutine, resume)
        } else {
            coroutine.started = true;
            match resume {
                Resume::Next(_) => {
                    if let Some(body) = coroutine.function.suspendable.clone() {
                        self.enter_list(coroutine, &body, false)?;
                    }
                    ControlFlow::None
                }
                Resume::Throw(value) => return Ok(Outcome::Threw(value)),
                Resume::Return(value) => return Ok(Outcome::Returned(value)),
            }
        };
        loop {
            self.step_fuel(fuel)?;
            if coroutine.frames.is_empty() {
                return Ok(match flow {
                    ControlFlow::Return(value) => Outcome::Returned(value),
                    ControlFlow::Throw(value) => Outcome::Threw(value),
                    _ => Outcome::Returned(ScriptValue::Undefined),
                });
            }
            flow = if matches!(flow, ControlFlow::None) {
                match self.advance(doc, coroutine, fuel, depth, event.as_deref_mut()) {
                    Ok(Step::Flow(flow)) => flow,
                    Ok(Step::Suspend(outcome)) => return Ok(outcome),
                    Err(abort) => self.thrown_flow(abort)?,
                }
            } else {
                match self.unwind(doc, coroutine, flow, fuel, depth, event.as_deref_mut()) {
                    Ok(flow) => flow,
                    Err(abort) => self.thrown_flow(abort)?,
                }
            };
        }
    }

    /// The `throw` that an aborted evaluation amounts to; an error scripts cannot catch is
    /// passed on.
    pub(super) fn thrown_flow(&mut self, abort: EvalAbort) -> Result<ControlFlow, LumenError> {
        match abort {
            EvalAbort::JsThrow(value) => Ok(ControlFlow::Throw(value)),
            EvalAbort::Lumen(err) => match self.caught_error(&err) {
                Some(value) => Ok(ControlFlow::Throw(value)),
                None => Err(err),
            },
        }
    }

    /// Gives the body what it was resumed with.
    fn receive(&mut self, coroutine: &mut Coroutine, resume: Resume) -> ControlFlow {
        match coroutine.frames.last_mut().map(|frame| &mut frame.kind) {
            Some(FrameKind::Each { phase, .. }) => {
                let is_step = matches!(phase, EachPhase::AwaitingStep);
                match resume {
                    Resume::Next(value) => {
                        *phase = EachPhase::Awaited(value, is_step);
                        return ControlFlow::None;
                    }
                    Resume::Throw(value) => {
                        // The iterator failed, so it is not told to stop.
                        self.pop_frame(coroutine);
                        return ControlFlow::Throw(value);
                    }
                    Resume::Return(value) => return ControlFlow::Return(value),
                }
            }
            Some(FrameKind::Delegate { phase, .. }) => {
                match (&*phase, resume) {
                    (DelegatePhase::AwaitingStep(is_return), Resume::Next(step)) => {
                        *phase = DelegatePhase::Step(step, *is_return);
                    }
                    (DelegatePhase::AwaitingStep(_), Resume::Throw(value)) => {
                        self.pop_frame(coroutine);
                        return ControlFlow::Throw(value);
                    }
                    (_, resume) => *phase = DelegatePhase::Call(resume),
                }
                return ControlFlow::None;
            }
            _ => {}
        }
        let into = coroutine.into.take();
        match resume {
            Resume::Next(value) => {
                if let Some(name) = into {
                    self.insert_binding_for_kind(name.into(), value, true, 0);
                }
                ControlFlow::None
            }
            Resume::Throw(value) => ControlFlow::Throw(value),
            Resume::Return(value) => ControlFlow::Return(value),
        }
    }

    fn push_frame(&self, coroutine: &mut Coroutine, kind: FrameKind) {
        coroutine.frames.push(Frame {
            base: self.scopes.len(),
            kind,
        });
    }

    /// Leaves the innermost frame and the scopes it added.
    fn pop_frame(&mut self, coroutine: &mut Coroutine) {
        if let Some(frame) = coroutine.frames.pop() {
            self.scopes.truncate(frame.base);
        }
    }

    fn enter_list(
        &mut self,
        coroutine: &mut Coroutine,
        list: &Arc<CoList>,
        own_scope: bool,
    ) -> Result<(), LumenError> {
        if list.statements.is_empty() {
            return Ok(());
        }
        self.push_frame(
            coroutine,
            FrameKind::List {
                list: Arc::clone(list),
                index: 0,
            },
        );
        if own_scope {
            self.scopes.push(Scope::default());
        }
        self.hoist_fn_decls(&list.declarations)
    }

    /// Runs the next piece of the innermost frame.
    #[allow(clippy::too_many_lines)]
    fn advance(
        &mut self,
        doc: &mut Document,
        coroutine: &mut Coroutine,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Step, EvalAbort> {
        let Some(frame) = coroutine.frames.last_mut() else {
            return Ok(Step::Flow(ControlFlow::None));
        };
        let base = frame.base;
        match &mut frame.kind {
            FrameKind::List { list, index } => {
                if *index >= list.statements.len() {
                    self.pop_frame(coroutine);
                    return Ok(Step::Flow(ControlFlow::None));
                }
                let list = Arc::clone(list);
                let at = *index;
                *index += 1;
                self.run_statement(doc, coroutine, &list.statements[at], fuel, depth, event)
            }
            FrameKind::Loop { node, phase } => {
                let node = Arc::clone(node);
                match *phase {
                    LoopPhase::BeforeTest => {
                        *phase = LoopPhase::Test;
                        self.enter_list(coroutine, &node.before_test, false)?;
                    }
                    LoopPhase::Test => {
                        *phase = LoopPhase::Body;
                        if let Some(test) = &node.test {
                            if !self.eval_expr(doc, test, fuel, depth, event)?.is_truthy() {
                                self.pop_frame(coroutine);
                            }
                        }
                    }
                    LoopPhase::Body => {
                        *phase = LoopPhase::Update;
                        self.enter_list(coroutine, &node.body, true)?;
                    }
                    LoopPhase::Update => {
                        *phase = LoopPhase::BeforeTest;
                        if node.fresh_scope {
                            self.refresh_loop_scope();
                        }
                        self.enter_list(coroutine, &node.update, false)?;
                    }
                }
                Ok(Step::Flow(ControlFlow::None))
            }
            FrameKind::Each {
                node,
                iterator,
                phase,
            } => {
                let node = Arc::clone(node);
                self.scopes.truncate(base);
                let value = match std::mem::replace(phase, EachPhase::Next) {
                    EachPhase::Awaited(step, true) => {
                        let (value, done) =
                            self.read_step(doc, &step, fuel, depth, event.as_deref_mut())?;
                        (!done).then_some(value)
                    }
                    EachPhase::Awaited(value, false) => Some(value),
                    _ => match (node.is_await, &mut *iterator) {
                        (true, ScriptIterator::Script(object)) => {
                            let object = object.clone();
                            *phase = EachPhase::AwaitingStep;
                            let (promise, _) = self.call_method(
                                doc,
                                object,
                                "next",
                                Vec::new(),
                                fuel,
                                depth,
                                event,
                            )?;
                            return Ok(Step::Suspend(Outcome::Await(promise)));
                        }
                        (is_await, iterator) => {
                            let value = self.iterator_step(
                                doc,
                                iterator,
                                fuel,
                                depth,
                                event.as_deref_mut(),
                            )?;
                            if let (true, Some(value)) = (is_await, &value) {
                                *phase = EachPhase::AwaitingValue;
                                return Ok(Step::Suspend(Outcome::Await(value.clone())));
                            }
                            value
                        }
                    },
                };
                let Some(value) = value else {
                    self.pop_frame(coroutine);
                    return Ok(Step::Flow(ControlFlow::None));
                };
                self.scopes.push(Scope::default());
                self.bind_pattern_in_scope(
                    doc,
                    &node.pattern,
                    value,
                    node.binding == crate::ast::LoopBinding::Var,
                    fuel,
                    depth,
                    event,
                    0,
                )?;
                self.enter_list(coroutine, &node.body, true)?;
                Ok(Step::Flow(ControlFlow::None))
            }
            FrameKind::Switch | FrameKind::Labeled(_) => {
                self.pop_frame(coroutine);
                Ok(Step::Flow(ControlFlow::None))
            }
            FrameKind::Try { node, stage } => {
                self.scopes.truncate(base);
                let node = Arc::clone(node);
                if let TryStage::Finally(pending) = stage {
                    let flow = std::mem::replace(pending, Pending::None).into();
                    self.pop_frame(coroutine);
                    return Ok(Step::Flow(flow));
                }
                match &node.finally_block {
                    Some(block) => {
                        *stage = TryStage::Finally(Pending::None);
                        self.enter_list(coroutine, block, true)?;
                    }
                    None => self.pop_frame(coroutine),
                }
                Ok(Step::Flow(ControlFlow::None))
            }
            FrameKind::Delegate { .. } => self.delegate(doc, coroutine, fuel, depth, event),
        }
    }

    fn run_statement(
        &mut self,
        doc: &mut Document,
        coroutine: &mut Coroutine,
        stmt: &CoStmt,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Step, EvalAbort> {
        match stmt {
            CoStmt::Plain(stmt) => {
                let scopes = self.scopes.len();
                let result = self.exec_stmt(doc, stmt, fuel, depth, event, true);
                // An error can leave scopes of the blocks it left behind on the stack.
                self.scopes.truncate(scopes);
                return Ok(Step::Flow(result?.0));
            }
            CoStmt::Suspend { kind, value, into } => {
                let value = self.eval_expr(doc, value, fuel, depth, event.as_deref_mut())?;
                let outcome = match kind {
                    SuspendKind::Await => Outcome::Await(value),
                    SuspendKind::Yield => Outcome::Yield(value),
                    SuspendKind::Delegate => {
                        let is_async = coroutine.function.is_async;
                        let iterator = self.open_each(doc, &value, is_async, fuel, depth, event)?;
                        self.push_frame(
                            coroutine,
                            FrameKind::Delegate {
                                iterator,
                                into: into.clone(),
                                phase: DelegatePhase::Call(Resume::Next(ScriptValue::Undefined)),
                            },
                        );
                        return Ok(Step::Flow(ControlFlow::None));
                    }
                };
                coroutine.into.clone_from(into);
                return Ok(Step::Suspend(outcome));
            }
            CoStmt::Block(list) => self.enter_list(coroutine, list, true)?,
            CoStmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if self.eval_expr(doc, cond, fuel, depth, event)?.is_truthy() {
                    self.enter_list(coroutine, then_branch, true)?;
                } else if let Some(list) = else_branch {
                    self.enter_list(coroutine, list, true)?;
                }
            }
            CoStmt::Loop(node) => self.push_frame(
                coroutine,
                FrameKind::Loop {
                    node: Arc::clone(node),
                    phase: if node.body_first {
                        LoopPhase::Body
                    } else {
                        LoopPhase::BeforeTest
                    },
                },
            ),
            CoStmt::Each(node) => {
                let value =
                    self.eval_expr(doc, &node.iterable, fuel, depth, event.as_deref_mut())?;
                let iterator = if node.over_keys {
                    let keys: Vec<ScriptValue> = self
                        .enumerable_keys(&value)
                        .into_iter()
                        .map(|s| ScriptValue::String(s.into()))
                        .collect();
                    ScriptIterator::Values(keys.into_iter())
                } else {
                    self.open_each(doc, &value, node.is_await, fuel, depth, event)?
                };
                self.push_frame(
                    coroutine,
                    FrameKind::Each {
                        node: Arc::clone(node),
                        iterator,
                        phase: EachPhase::Next,
                    },
                );
            }
            CoStmt::Switch(node) => {
                let value =
                    self.eval_expr(doc, &node.discriminant, fuel, depth, event.as_deref_mut())?;
                let tests: Vec<&Option<Expr>> = node.cases.iter().map(|(test, _)| test).collect();
                let matched = self.matching_case(doc, &value, &tests, fuel, depth, event)?;
                if let Some(case) = matched {
                    self.push_frame(coroutine, FrameKind::Switch);
                    self.enter_list(coroutine, &node.body, true)?;
                    if let Some(Frame {
                        kind: FrameKind::List { index, .. },
                        ..
                    }) = coroutine.frames.last_mut()
                    {
                        *index = node.cases[case].1;
                    }
                }
            }
            CoStmt::Try(node) => {
                self.push_frame(
                    coroutine,
                    FrameKind::Try {
                        node: Arc::clone(node),
                        stage: TryStage::Block,
                    },
                );
                self.enter_list(coroutine, &node.block, true)?;
            }
            CoStmt::Labeled(label, list) => {
                self.push_frame(coroutine, FrameKind::Labeled(label.clone()));
                self.enter_list(coroutine, list, false)?;
            }
        }
        Ok(Step::Flow(ControlFlow::None))
    }

    /// Starts the iteration of a loop or `yield*`; with `is_await`, through the object's
    /// `[Symbol.asyncIterator]` when it has one.
    fn open_each(
        &mut self,
        doc: &mut Document,
        value: &ScriptValue,
        is_await: bool,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptIterator, EvalAbort> {
        if is_await && matches!(value, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
            if matches!(Self::generator_id(value), Some((_, true))) {
                return Ok(ScriptIterator::Script(value.clone()));
            }
            let method = self.read_script_property(
                doc,
                value,
                &ReceiverKey::Named("@@asyncIterator"),
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            if let ScriptValue::Function(fn_id) = method {
                let this = Some(value.clone());
                let iterator =
                    self.call_fn_with_this(doc, fn_id, Vec::new(), this, fuel, depth, event)?;
                return Ok(ScriptIterator::Script(iterator));
            }
        }
        self.open_iterator(doc, value, fuel, depth, event)
    }

    /// Passes a resumption of `yield*` to the inner iterator.
    fn delegate(
        &mut self,
        doc: &mut Document,
        coroutine: &mut Coroutine,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<Step, EvalAbort> {
        let is_async = coroutine.function.is_async;
        let Some(Frame {
            kind:
                FrameKind::Delegate {
                    iterator,
                    into,
                    phase,
                },
            ..
        }) = coroutine.frames.last_mut()
        else {
            return Ok(Step::Flow(ControlFlow::None));
        };
        let into = into.clone();
        let (value, done, is_return) = match std::mem::replace(phase, DelegatePhase::Yielded) {
            DelegatePhase::Step(step, is_return) => {
                let (value, done) =
                    self.read_step(doc, &step, fuel, depth, event.as_deref_mut())?;
                (value, done, is_return)
            }
            DelegatePhase::Call(resume) => {
                let is_return = matches!(resume, Resume::Return(_));
                match iterator {
                    ScriptIterator::Generator(id) => {
                        let id = *id;
                        let (value, done) = self.resume_generator(
                            doc,
                            id,
                            resume,
                            fuel,
                            depth,
                            event.as_deref_mut(),
                        )?;
                        (value, done, is_return)
                    }
                    ScriptIterator::Script(object) => {
                        let object = object.clone();
                        let (method, value) = match resume {
                            Resume::Next(value) => ("next", value),
                            Resume::Return(value) => ("return", value),
                            Resume::Throw(value) => ("throw", value),
                        };
                        let function = self.read_script_property(
                            doc,
                            &object,
                            &ReceiverKey::Named(method),
                            fuel,
                            depth,
                            event.as_deref_mut(),
                        )?;
                        if method != "next" && !matches!(function, ScriptValue::Function(_)) {
                            self.pop_frame(coroutine);
                            return Ok(Step::Flow(if method == "return" {
                                ControlFlow::Return(value)
                            } else {
                                ControlFlow::Throw(value)
                            }));
                        }
                        let (step, _) = self.call_method(
                            doc,
                            object,
                            method,
                            vec![value],
                            fuel,
                            depth,
                            event.as_deref_mut(),
                        )?;
                        if is_async {
                            if let Some(Frame {
                                kind: FrameKind::Delegate { phase, .. },
                                ..
                            }) = coroutine.frames.last_mut()
                            {
                                *phase = DelegatePhase::AwaitingStep(is_return);
                            }
                            return Ok(Step::Suspend(Outcome::Await(step)));
                        }
                        let (value, done) =
                            self.read_step(doc, &step, fuel, depth, event.as_deref_mut())?;
                        (value, done, is_return)
                    }
                    iterator => match resume {
                        Resume::Next(_) => {
                            let value = self.iterator_step(doc, iterator, fuel, depth, event)?;
                            let done = value.is_none();
                            (value.unwrap_or(ScriptValue::Undefined), done, false)
                        }
                        Resume::Return(value) => (value, true, true),
                        Resume::Throw(value) => return Err(EvalAbort::JsThrow(value)),
                    },
                }
            }
            DelegatePhase::AwaitingStep(_) | DelegatePhase::Yielded => {
                (ScriptValue::Undefined, true, false)
            }
        };
        if !done {
            return Ok(Step::Suspend(Outcome::Yield(value)));
        }
        self.pop_frame(coroutine);
        if is_return {
            return Ok(Step::Flow(ControlFlow::Return(value)));
        }
        if let Some(name) = into {
            self.insert_binding_for_kind(name.into(), value, true, 0);
        }
        Ok(Step::Flow(ControlFlow::None))
    }

    /// Takes `flow` (a `return`, `break`, `continue` or `throw`) out of the innermost frame,
    /// which may stop it.
    fn unwind(
        &mut self,
        doc: &mut Document,
        coroutine: &mut Coroutine,
        flow: ControlFlow,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ControlFlow, EvalAbort> {
        let Some(frame) = coroutine.frames.last_mut() else {
            return Ok(flow);
        };
        self.scopes.truncate(frame.base);
        match &mut frame.kind {
            FrameKind::List { .. } | FrameKind::Delegate { .. } => {
                self.pop_frame(coroutine);
                Ok(flow)
            }
            FrameKind::Loop { node, phase } => match loop_flow(flow, &node.labels) {
                LoopFlow::NextIteration => {
                    *phase = LoopPhase::Update;
                    Ok(ControlFlow::None)
                }
                LoopFlow::Stop => {
                    self.pop_frame(coroutine);
                    Ok(ControlFlow::None)
                }
                LoopFlow::Exit(flow) => {
                    self.pop_frame(coroutine);
                    Ok(flow)
                }
            },
            FrameKind::Each {
                node,
                iterator,
                phase,
            } => {
                let after = match loop_flow(flow, &node.labels) {
                    LoopFlow::NextIteration => {
                        *phase = EachPhase::Next;
                        return Ok(ControlFlow::None);
                    }
                    LoopFlow::Stop => ControlFlow::None,
                    LoopFlow::Exit(flow) => flow,
                };
                let iterator = iterator.clone();
                self.pop_frame(coroutine);
                let closed = self.close_iterator(doc, &iterator, fuel, depth, event);
                // An error thrown by the body wins over one thrown while closing.
                if !matches!(after, ControlFlow::Throw(_)) {
                    closed?;
                }
                Ok(after)
            }
            FrameKind::Switch => {
                self.pop_frame(coroutine);
                Ok(match flow {
                    ControlFlow::Break(None) => ControlFlow::None,
                    other => other,
                })
            }
            FrameKind::Labeled(label) => {
                let stops = matches!(&flow, ControlFlow::Break(Some(target)) if target == label);
                self.pop_frame(coroutine);
                Ok(if stops { ControlFlow::None } else { flow })
            }
            FrameKind::Try { node, stage } => {
                let node = Arc::clone(node);
                let flow = match (flow, &node.catch_block, &*stage) {
                    (ControlFlow::Throw(value), Some(block), TryStage::Block) => {
                        *stage = TryStage::Catch;
                        self.scopes.push(Scope::default());
                        if let Some(name) = &node.catch_param {
                            self.insert_binding_for_kind(name.clone(), value, false, 0);
                        }
                        self.enter_list(coroutine, block, true)?;
                        return Ok(ControlFlow::None);
                    }
                    (flow, ..) => flow,
                };
                match &node.finally_block {
                    Some(block) if !matches!(stage, TryStage::Finally(_)) => {
                        *stage = TryStage::Finally(flow.into());
                        self.enter_list(coroutine, block, true)?;
                        Ok(ControlFlow::None)
                    }
                    _ => {
                        self.pop_frame(coroutine);
                        Ok(flow)
                    }
                }
            }
        }
    }
}
