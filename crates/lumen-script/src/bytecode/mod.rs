//! Register bytecode for the function bodies that run most.
//!
//! The tree walker looks every variable up by name in an environment behind a lock. A body
//! that makes no closure and uses neither `eval`, `with` nor `arguments` cannot be observed
//! from outside, so it keeps its parameters and variables in numbered registers instead: the
//! compiler resolves each name once, and the interpreter loop (`vm::bytecode_run`) reads them
//! by index. Names the body does not declare are still looked up through the environments the
//! function captured, so they stay live.
//!
//! Everything else (operators, property access, calls) goes through the same code as the
//! tree walker. A body with any construct the compiler does not know is left to the tree
//! walker as a whole, so compiling never changes what a script means.

mod compiler;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use crate::ast::{BinaryOp, FnNode, UnaryOp};
use crate::bigint::BigInt;
use crate::ident::Ident;
use crate::JsStr;

/// A register of the running frame.
pub(crate) type Reg = u16;

/// The register of `this` in every frame.
pub(crate) const THIS: Reg = 0;
/// Instructions one function may compile to.
pub(crate) const MAX_CODE_OPS: usize = 32 * 1024;
/// Registers one frame may use.
pub(crate) const MAX_FRAME_REGISTERS: usize = 1024;
/// Registers of all the frames that run at one time. A call that would exceed it runs in the
/// tree walker, under the call depth limit like any other.
pub(crate) const MAX_STACK_REGISTERS: usize = 64 * 1024;
/// How deeply statements and expressions may nest in a compiled body.
const MAX_COMPILE_DEPTH: usize = 64;
/// Calls of a function without a loop before it is compiled. Code that runs a few times is
/// not worth the time of compiling it or the memory of a second form of it.
pub(crate) const CALLS_BEFORE_COMPILING: u8 = 32;

/// One instruction. Operands are registers; `u16` names and sites index the tables of `Code`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Op {
    Number {
        dst: Reg,
        value: f64,
    },
    Str {
        dst: Reg,
        text: u16,
    },
    RegExp {
        dst: Reg,
        pattern: u16,
        flags: u16,
    },
    ForInKeys {
        dst: Reg,
        object: Reg,
    },
    BigInt {
        dst: Reg,
        value: u16,
    },
    Bool {
        dst: Reg,
        value: bool,
    },
    Null {
        dst: Reg,
    },
    Undefined {
        dst: Reg,
    },
    Move {
        dst: Reg,
        src: Reg,
    },
    /// Stores into a variable of the frame, charging the script heap for it.
    SetLocal {
        dst: Reg,
        src: Reg,
    },
    LoadName {
        dst: Reg,
        name: u16,
    },
    StoreName {
        name: u16,
        src: Reg,
    },
    TypeofName {
        dst: Reg,
        name: u16,
    },
    /// Reads the function a call names, before its arguments are evaluated.
    LoadCallee {
        dst: Reg,
        name: u16,
    },
    Binary {
        op: BinaryOp,
        dst: Reg,
        left: Reg,
        right: Reg,
    },
    Unary {
        op: UnaryOp,
        dst: Reg,
        src: Reg,
    },
    /// `++` or `--`: converts `value` to a number in place and puts the stepped one in `dst`.
    Step {
        dst: Reg,
        value: Reg,
        decrement: bool,
    },
    Jump {
        to: u32,
    },
    /// The backward jump of a loop.
    Loop {
        to: u32,
    },
    JumpIfFalse {
        cond: Reg,
        to: u32,
    },
    JumpIfTrue {
        cond: Reg,
        to: u32,
    },
    JumpIfNullish {
        cond: Reg,
        to: u32,
    },
    JumpIfNotNullish {
        cond: Reg,
        to: u32,
    },
    JumpIfStrictEq {
        left: Reg,
        right: Reg,
        to: u32,
    },
    /// Turns a value into a property key.
    Key {
        reg: Reg,
    },
    Member {
        dst: Reg,
        object: Reg,
        site: u16,
    },
    SetMember {
        object: Reg,
        value: Reg,
        site: u16,
    },
    DeleteMember {
        dst: Reg,
        object: Reg,
        site: u16,
    },
    Spread {
        reg: Reg,
    },
    CallNamed {
        dst: Reg,
        callee: Reg,
        site: u16,
    },
    CallValue {
        dst: Reg,
        callee: Reg,
        site: u16,
    },
    CallMethod {
        dst: Reg,
        receiver: Reg,
        site: u16,
    },
    Construct {
        dst: Reg,
        callee: Reg,
        site: u16,
    },
    Array {
        dst: Reg,
        site: u16,
    },
    Object {
        dst: Reg,
        site: u16,
    },
    ToText {
        reg: Reg,
    },
    Template {
        dst: Reg,
        site: u16,
    },
    Return {
        src: Reg,
    },
    ReturnUndefined,
    Throw {
        src: Reg,
    },
}

/// One property entry in an object literal compiled to bytecode.
#[derive(Debug, Clone)]
pub(crate) enum ObjectEntry {
    Named(Box<str>, Reg),
    Computed(Reg, Reg),
    Spread(Reg),
}

/// A property key written in the code or computed in a register.
#[derive(Debug, Clone)]
pub(crate) enum Key {
    Named(Box<str>),
    Register(Reg),
}

/// Where a receiver came from, so that a new version of a host object held by value can be
/// stored back there.
#[derive(Debug, Clone)]
pub(crate) enum Location {
    Nowhere,
    Local(Reg),
    Name(u16),
    Property {
        owner: Reg,
        key: Key,
        outer: Box<Location>,
    },
}

/// What an instruction needs besides its registers.
#[derive(Debug, Clone)]
pub(crate) enum Site {
    /// A property read: its key, and how the source wrote the object when a read of
    /// `null` or `undefined` is reported here.
    Read {
        key: Key,
        object: Option<Box<str>>,
    },
    Write {
        key: Key,
        location: Location,
    },
    Call {
        /// Argument registers, each with whether it was spread.
        args: Box<[(Reg, bool)]>,
        /// The method name of a method call.
        method: Option<Key>,
        location: Location,
        /// Where the first argument came from (`Array.prototype.push.call(list, x)`).
        first_location: Location,
        /// The callee or receiver as written, for errors.
        label: Box<str>,
    },
    Array {
        items: Box<[Option<(Reg, bool)>]>,
    },
    Object {
        entries: Box<[ObjectEntry]>,
    },
    Template {
        strings: Box<[String]>,
        parts: Box<[Reg]>,
    },
}

/// An exception handler covering `[start, end)` in `Code::ops`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TryHandler {
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) catch_pc: u32,
    pub(crate) catch_reg: Option<Reg>,
}

/// A compiled function body.
#[derive(Debug)]
pub(crate) struct Code {
    pub(crate) ops: Box<[Op]>,
    pub(crate) sites: Box<[Site]>,
    pub(crate) handlers: Box<[TryHandler]>,
    pub(crate) names: Box<[Ident]>,
    pub(crate) strings: Box<[JsStr]>,
    pub(crate) bigints: Box<[Arc<BigInt>]>,
    /// The register of each parameter, in order; the flag marks a rest parameter.
    pub(crate) params: Box<[(Reg, bool)]>,
    pub(crate) registers: u16,
}

/// How often a function was called while it had no bytecode. A field of its own so that it
/// shares the padding of the flags in [`FnNode`].
#[derive(Debug, Default)]
pub(crate) struct CallCount(AtomicU8);

impl Clone for CallCount {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// The compiled form of a function, made on demand and kept with its syntax tree.
#[derive(Debug, Default)]
pub(crate) struct Compiled(OnceLock<Option<Box<Code>>>);

impl Clone for Compiled {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// The bytecode to run `node` with, or `None` to walk its tree. A body with a loop is compiled
/// on its first call, any other on call `after`.
pub(crate) fn code_of(node: &FnNode, after: u8) -> Option<&Code> {
    if let Some(code) = node.compiled.0.get() {
        return code.as_deref();
    }
    let calls = node.calls.0.load(Ordering::Relaxed).saturating_add(1);
    node.calls.0.store(calls, Ordering::Relaxed);
    // A loop is only looked for on the first call, which compiles the body when it has one.
    if calls < after && !(calls == 1 && compiler::has_loop(&node.body)) {
        return None;
    }
    node.compiled
        .0
        .get_or_init(|| compiler::compile(node).map(Box::new))
        .as_deref()
}
