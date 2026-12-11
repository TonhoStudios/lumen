//! Live lexical environments shared by function declarations and their closures.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use lumen_error::{record, ErrorTier, Subsystem};

use crate::ScriptValue;

type Bindings = HashMap<String, ScriptValue>;

// Script values contain function IDs, so an environment cannot strongly own itself
// through a function that captures it. The lock keeps a movable VM Send.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scope(Arc<Mutex<Bindings>>);

impl Scope {
    pub(crate) fn new(bindings: Bindings) -> Self {
        Self(Arc::new(Mutex::new(bindings)))
    }

    pub(crate) fn get(&self, name: &str) -> Option<ScriptValue> {
        self.bindings().get(name).cloned()
    }

    pub(crate) fn insert(&self, name: String, value: ScriptValue) {
        self.bindings().insert(name, value);
    }

    pub(crate) fn declare_undefined(&self, name: &str) {
        self.bindings()
            .entry(name.to_owned())
            .or_insert(ScriptValue::Undefined);
    }

    pub(crate) fn assign(&self, name: &str, value: ScriptValue) -> Result<(), ScriptValue> {
        if let Some(binding) = self.bindings().get_mut(name) {
            *binding = value;
            Ok(())
        } else {
            Err(value)
        }
    }

    fn bindings(&self) -> MutexGuard<'_, Bindings> {
        self.0.lock().unwrap_or_else(|error| {
            let _diagnostic = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SCOPE_POISONED",
                "lexical environment mutex was poisoned",
            );
            self.0.clear_poison();
            error.into_inner()
        })
    }
}
