//! Live lexical environments shared by function declarations and their closures.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use lumen_error::{record, ErrorTier, Subsystem};

use crate::ScriptValue;

type Bindings = HashMap<String, ScriptValue>;

// Script values contain function IDs, so an environment cannot strongly own itself
// through a function that captures it. The lock keeps a movable VM Send.
#[derive(Clone, Debug)]
pub(crate) struct Scope {
    bindings: Arc<Mutex<Bindings>>,
    is_block: bool,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            bindings: Arc::new(Mutex::new(HashMap::new())),
            is_block: true,
        }
    }
}

impl Scope {
    pub(crate) fn new(bindings: Bindings) -> Self {
        Self {
            bindings: Arc::new(Mutex::new(bindings)),
            is_block: false,
        }
    }

    pub(crate) const fn is_block(&self) -> bool {
        self.is_block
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
        self.bindings.lock().unwrap_or_else(|error| {
            let _diagnostic = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_SCOPE_POISONED",
                "lexical environment mutex was poisoned",
            );
            self.bindings.clear_poison();
            error.into_inner()
        })
    }
}
