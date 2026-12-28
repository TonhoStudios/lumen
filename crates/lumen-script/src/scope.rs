//! Live lexical environments shared by function declarations and their closures.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use lumen_error::{record, ErrorTier, Subsystem};

use crate::ScriptValue;

/// The variables of one environment, by name.
pub(crate) type Bindings = crate::binding_map::BindingMap;

/// An empty set of bindings with room for `capacity` names.
pub(crate) fn bindings_with_capacity(capacity: usize) -> Bindings {
    Bindings::with_capacity(capacity)
}

/// Heap bytes returned by environments that no frame or closure can reach any more. The
/// owning `ScriptContext` drains it so its heap budget follows the bindings that are still
/// alive instead of every binding ever created.
pub(crate) type HeapReleaseSink = Arc<AtomicUsize>;

#[derive(Debug, Default)]
struct Environment {
    bindings: Mutex<Bindings>,
    /// The [`name_bit`]s of every name bound here, so that looking a name up through the
    /// enclosing environments passes over most of those without it, lock and all. A removed
    /// name may leave its bit behind.
    names: AtomicU64,
    live_links: Mutex<HashMap<String, (Scope, String)>>,
    /// Whether `live_links` holds anything; most environments never link, and reading this
    /// spares looking up a missing name twice.
    has_live_links: AtomicBool,
    /// Heap bytes charged for the bindings stored here.
    charged: AtomicUsize,
    /// Where `charged` goes back when the environment is dropped; set on the first charge.
    sink: OnceLock<HeapReleaseSink>,
}

/// One of 64 bits for `name`, from its length and first and last bytes.
#[inline]
fn name_bit(name: &str) -> u64 {
    let bytes = name.as_bytes();
    let (Some(first), Some(last)) = (bytes.first(), bytes.last()) else {
        return 1;
    };
    let mixed = usize::from(*first)
        .wrapping_add(usize::from(*last).wrapping_mul(7))
        .wrapping_add(bytes.len().wrapping_mul(31));
    1 << (mixed & 63)
}

fn name_bits(bindings: &Bindings) -> u64 {
    bindings
        .iter()
        .fold(0, |bits, (name, _)| bits | name_bit(name))
}

impl Drop for Environment {
    fn drop(&mut self) {
        let charged = *self.charged.get_mut();
        if charged > 0 {
            if let Some(sink) = self.sink.get() {
                sink.fetch_add(charged, Ordering::Relaxed);
            }
        }
    }
}

// Script values contain function IDs, so an environment cannot strongly own itself
// through a function that captures it. The lock keeps a movable VM Send.
#[derive(Clone, Debug)]
pub(crate) struct Scope {
    env: Arc<Environment>,
    is_block: bool,
    /// Whether this is the object environment of a `with` statement: the object is held
    /// as the binding [`WITH_OBJECT_BINDING`], which no script can name, so ordinary lookups
    /// pass over it and the collector traces it like any binding.
    is_with: bool,
}

/// The binding under which a `with` environment holds its object.
const WITH_OBJECT_BINDING: &str = "%with";

impl Default for Scope {
    fn default() -> Self {
        Self {
            env: Arc::new(Environment::default()),
            is_block: true,
            is_with: false,
        }
    }
}

impl Scope {
    pub(crate) fn new(bindings: Bindings) -> Self {
        Self {
            env: Arc::new(Environment {
                names: AtomicU64::new(name_bits(&bindings)),
                bindings: Mutex::new(bindings),
                live_links: Mutex::new(HashMap::new()),
                has_live_links: AtomicBool::new(false),
                charged: AtomicUsize::new(0),
                sink: OnceLock::new(),
            }),
            is_block: false,
            is_with: false,
        }
    }

    /// The environment `with (object)` puts around its body. It declares nothing, so `var`
    /// and functions declared in the body belong to the enclosing environments.
    pub(crate) fn with_object(object: ScriptValue) -> Self {
        let scope = Self {
            is_with: true,
            ..Self::default()
        };
        scope.insert(crate::JsStr::name(WITH_OBJECT_BINDING), object);
        scope
    }

    /// The object of a `with` environment; `None` for every other environment.
    pub(crate) fn with_target(&self) -> Option<ScriptValue> {
        if self.is_with {
            self.get_direct(WITH_OBJECT_BINDING)
        } else {
            None
        }
    }

    pub(crate) const fn is_with(&self) -> bool {
        self.is_with
    }

    /// Gives this environment's allocation back for another frame if nothing else (no
    /// closure, no other frame) holds it: its bindings and links are dropped and its heap
    /// charge is released exactly as dropping it would.
    pub(crate) fn into_reusable(mut self) -> Option<Self> {
        if self.is_block {
            return None;
        }
        let env = Arc::get_mut(&mut self.env)?;
        let charged = std::mem::take(env.charged.get_mut());
        if charged > 0 {
            if let Some(sink) = env.sink.get() {
                sink.fetch_add(charged, Ordering::Relaxed);
            }
        }
        *env.bindings.get_mut().unwrap_or_else(|e| e.into_inner()) = Bindings::default();
        env.live_links
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *env.names.get_mut() = 0;
        *env.has_live_links.get_mut() = false;
        Some(self)
    }

    /// A frame environment holding `bindings`, in the allocation of `spare` when it is an
    /// emptied one from [`into_reusable`](Self::into_reusable).
    pub(crate) fn reuse_or_new(spare: Option<Self>, bindings: Bindings) -> Self {
        if let Some(mut scope) = spare {
            if let Some(env) = Arc::get_mut(&mut scope.env) {
                *env.names.get_mut() = name_bits(&bindings);
                *env.bindings.get_mut().unwrap_or_else(|e| e.into_inner()) = bindings;
                return scope;
            }
        }
        Self::new(bindings)
    }

    /// Records `bytes` already charged to the context heap as owned by this environment, so
    /// they are released through `sink` once no frame or closure holds the environment.
    pub(crate) fn charge(&self, bytes: usize, sink: &HeapReleaseSink) {
        if bytes == 0 {
            return;
        }
        self.env.sink.get_or_init(|| Arc::clone(sink));
        self.env.charged.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Forgets up to `bytes` of this environment's charge (the caller releases them from the
    /// context heap itself) and returns how many were forgotten.
    pub(crate) fn uncharge(&self, bytes: usize) -> usize {
        let mut current = self.env.charged.load(Ordering::Relaxed);
        loop {
            let released = current.min(bytes);
            match self.env.charged.compare_exchange_weak(
                current,
                current - released,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return released,
                Err(actual) => current = actual,
            }
        }
    }

    /// Identifies the environment this scope shares with its clones.
    pub(crate) fn identity(&self) -> usize {
        Arc::as_ptr(&self.env) as usize
    }

    /// Calls `visit` with the name and value of every binding.
    pub(crate) fn for_each_binding(&self, mut visit: impl FnMut(&str, &ScriptValue)) {
        for (name, value) in self.bindings().iter() {
            visit(name, value);
        }
    }

    /// Calls `visit` with every live-linked module scope referenced by this environment.
    pub(crate) fn for_each_live_link(&self, mut visit: impl FnMut(&Scope)) {
        if !self.env.has_live_links.load(Ordering::Acquire) {
            return;
        }
        for (target_scope, _) in self.live_links().values() {
            visit(target_scope);
        }
    }

    /// Replaces this environment's charge after the garbage collector measured its bindings.
    pub(crate) fn set_charge(&self, bytes: usize, sink: &HeapReleaseSink) {
        self.env.sink.get_or_init(|| Arc::clone(sink));
        self.env.charged.store(bytes, Ordering::Relaxed);
    }

    pub(crate) const fn is_block(&self) -> bool {
        self.is_block
    }

    pub(crate) fn get(&self, name: &str) -> Option<ScriptValue> {
        if self.lacks(name) {
            return None;
        }
        if let Some(val) = self.bindings().get(name).cloned() {
            return Some(val);
        }
        if !self.env.has_live_links.load(Ordering::Acquire) {
            return None;
        }
        self.get_live_link(name)
    }

    /// Whether `name` is certainly neither bound nor linked here.
    #[inline]
    pub(crate) fn lacks(&self, name: &str) -> bool {
        self.env.names.load(Ordering::Acquire) & name_bit(name) == 0
            && !self.env.has_live_links.load(Ordering::Acquire)
    }

    /// The value at `slot` if the binding there is `name` itself (the same text allocation):
    /// the check a remembered position needs.
    pub(crate) fn get_at(&self, slot: usize, name: &str) -> Option<ScriptValue> {
        self.bindings().value_at(slot, name).cloned()
    }

    /// Like [`get`](Self::get), also giving the binding's position (`None` for a name found
    /// through a live link).
    pub(crate) fn get_slotted(&self, name: &str) -> Option<(Option<usize>, ScriptValue)> {
        if self.lacks(name) {
            return None;
        }
        if let Some((slot, value)) = self.bindings().get_slotted(name) {
            return Some((Some(slot), value.clone()));
        }
        if !self.env.has_live_links.load(Ordering::Acquire) {
            return None;
        }
        self.get_live_link(name).map(|value| (None, value))
    }

    /// [`assign`](Self::assign) to the binding at `slot`, if it is `name` itself.
    pub(crate) fn assign_at(
        &self,
        slot: usize,
        name: &str,
        value: ScriptValue,
    ) -> Result<ScriptValue, ScriptValue> {
        match self.bindings().value_at_mut(slot, name) {
            Some(binding) => Ok(std::mem::replace(binding, value)),
            None => Err(value),
        }
    }

    /// Removes a binding (`delete window.name`).
    pub(crate) fn remove(&self, name: &str) -> Option<ScriptValue> {
        self.bindings().remove(name)
    }

    fn get_direct(&self, name: &str) -> Option<ScriptValue> {
        self.bindings().get(name).cloned()
    }

    fn get_live_link(&self, name: &str) -> Option<ScriptValue> {
        const MAX_LIVE_LINK_HOPS: usize = 16;
        let (mut target_scope, mut target_name) = self.live_links().get(name).cloned()?;
        for _ in 0..MAX_LIVE_LINK_HOPS {
            if let Some(val) = target_scope.get_direct(&target_name) {
                return Some(val);
            }
            if !target_scope.env.has_live_links.load(Ordering::Acquire) {
                return None;
            }
            let (next_scope, next_name) = target_scope.live_links().get(&target_name).cloned()?;
            target_scope = next_scope;
            target_name = next_name;
        }
        None
    }

    pub(crate) fn insert_live_link(&self, local: String, target_scope: Scope, target_name: String) {
        self.live_links().insert(local, (target_scope, target_name));
        self.env.has_live_links.store(true, Ordering::Release);
    }

    /// Stores `value` under `name` and returns the value it replaced, if any.
    pub(crate) fn insert(&self, name: crate::JsStr, value: ScriptValue) -> Option<ScriptValue> {
        self.note_name(&name);
        self.bindings().insert(name, value)
    }

    /// Records that `name` is about to be bound here.
    fn note_name(&self, name: &str) {
        self.env.names.fetch_or(name_bit(name), Ordering::AcqRel);
    }

    pub(crate) fn declare_undefined(&self, name: &crate::JsStr) {
        let mut bindings = self.bindings();
        if !bindings.contains_key(name.as_str()) {
            self.note_name(name);
            bindings.insert(name.clone(), ScriptValue::Undefined);
        }
    }

    /// Replaces an existing binding and returns its previous value; gives `value` back when
    /// this scope has no binding called `name`.
    pub(crate) fn assign(
        &self,
        name: &str,
        value: ScriptValue,
    ) -> Result<ScriptValue, ScriptValue> {
        if self.lacks(name) {
            return Err(value);
        }
        if let Some(binding) = self.bindings().get_mut(name) {
            Ok(std::mem::replace(binding, value))
        } else {
            Err(value)
        }
    }

    fn live_links(&self) -> MutexGuard<'_, HashMap<String, (Scope, String)>> {
        self.env.live_links.lock().unwrap_or_else(|error| {
            self.env.live_links.clear_poison();
            error.into_inner()
        })
    }

    fn bindings(&self) -> MutexGuard<'_, Bindings> {
        self.env.bindings.lock().unwrap_or_else(|error| {
            let _diagnostic = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SCOPE_POISONED",
                "lexical environment mutex was poisoned",
            );
            self.env.bindings.clear_poison();
            error.into_inner()
        })
    }
}
