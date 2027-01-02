//! Garbage collection of the script arenas.
//!
//! Objects, functions, class instances, maps, sets and iterators live in arenas indexed by
//! the ids script values carry. Nothing ever removed them, so a long-running page kept every
//! object it had created and the script heap filled up. The collector marks everything still
//! reachable from the context (global scope, closures, promises, timers, listeners, element
//! expandos, ...), empties the arena slots nothing reaches and measures the heap again from
//! what is left, which also returns charges of temporary arrays that were never given back.
//!
//! DOM nodes are collected with them. A node is reachable when it is in the document, or a
//! script value, a walker, an event or an observer holds it, or it shares a tree (including
//! shadow trees and template contents) with such a node. Expandos and listeners of a node are
//! traced only when the node is reachable. Unreachable nodes are freed in the document, so they
//! stop counting toward `max_dom_nodes`.
//!
//! It runs only between tasks, when no script code is on the stack: values a running
//! function holds in Rust locals are not visible to it. Ids are never reused: a slot it
//! empties stays a tombstone, and calling a collected function reports
//! `SCRIPT_GC_COLLECTED` instead of running some other function.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use lumen_dom::{Document, NodeId};
use lumen_error::{record, ErrorTier, Subsystem};

use super::coroutines::CoroutineSlot;
use super::CollectionSlot;
use super::KeyedList;
use super::{
    array_heap_bytes, estimate_value_bytes, CallableFn, HostBuiltin, PromiseReaction,
    ScriptContext, ScriptValue,
};
use crate::array::JsArray;
use crate::scope::Scope;

/// Heap use below which collections are not worth their time.
const MIN_COLLECTION_BYTES: usize = 8 * 1024 * 1024;

/// What one collection found and freed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GcStats {
    /// Script heap charge before the collection.
    pub heap_before: usize,
    /// Script heap charge measured from what is still reachable.
    pub heap_after: usize,
    /// Objects emptied.
    pub objects_freed: usize,
    /// Script functions turned into tombstones.
    pub functions_freed: usize,
    /// Class instances, maps, sets and iterators emptied.
    pub others_freed: usize,
    /// DOM nodes freed.
    pub nodes_freed: usize,
}

/// When the next collection runs, and whether one may run now.
#[derive(Debug, Clone, Default)]
pub(super) struct GcState {
    /// Public entry points currently running; collections run only when this is zero.
    pub(super) entries: usize,
    /// Heap charge at which the next collection runs (zero: not set yet).
    next_collection: usize,
    /// Live DOM nodes at which the next collection runs (zero: not set yet).
    next_node_collection: usize,
    /// Heap charge below which no measurement runs in the middle of a task: what the last
    /// one measured plus room for the heap to grow, so a full heap is not measured again
    /// on every statement.
    pressure_floor: usize,
    /// Measurements run in the middle of a task since the context was created.
    pressure_measurements: usize,
    /// Heap charge that measurements in the middle of tasks dropped since the last
    /// collection: garbage that still takes memory until a collection frees it.
    unfreed_bytes: usize,
}

/// Work still to trace.
enum Work {
    Object(usize),
    Function(usize),
    Instance(usize),
    Map(usize),
    Set(usize),
    Iterator(usize),
    Coroutine(usize),
    Env(Scope),
    Array(JsArray),
}

/// Marks of one collection.
struct Marker {
    objects: Vec<bool>,
    functions: Vec<bool>,
    instances: Vec<bool>,
    maps: Vec<bool>,
    sets: Vec<bool>,
    iterators: Vec<bool>,
    coroutines: Vec<bool>,
    envs: HashSet<usize>,
    arrays: HashSet<usize>,
    large_strings: HashSet<usize>,
    work: Vec<Work>,
    nodes: Vec<bool>,
    /// Nodes reached whose trees are still to mark.
    node_work: Vec<NodeId>,
    live_bytes: usize,
}

fn mark(bits: &mut [bool], id: usize) -> bool {
    match bits.get_mut(id) {
        Some(bit) if !*bit => {
            *bit = true;
            true
        }
        _ => false,
    }
}

fn pairs_bytes(pairs: &[(String, ScriptValue)]) -> usize {
    pairs
        .iter()
        .map(|(key, value)| key.len() + estimate_value_bytes(value) + 24)
        .fold(24, usize::saturating_add)
}

impl Marker {
    fn new(ctx: &ScriptContext, doc: &Document) -> Self {
        Self {
            objects: vec![false; ctx.plain_objects.len()],
            functions: vec![false; ctx.functions.len()],
            instances: vec![false; ctx.instances.len()],
            maps: vec![false; ctx.maps.len()],
            sets: vec![false; ctx.sets.len()],
            iterators: vec![false; ctx.iterators.len()],
            coroutines: vec![false; ctx.coroutines.len()],
            envs: HashSet::new(),
            arrays: HashSet::new(),
            large_strings: HashSet::new(),
            work: Vec::new(),
            nodes: vec![false; doc.node_count()],
            node_work: Vec::new(),
            live_bytes: 0,
        }
    }

    fn node(&mut self, id: NodeId) {
        if self.nodes.get(id.0 as usize) == Some(&false) {
            self.node_work.push(id);
        }
    }

    fn add(&mut self, bytes: usize) {
        self.live_bytes = self.live_bytes.saturating_add(bytes);
    }

    fn function(&mut self, id: usize) {
        if mark(&mut self.functions, id) {
            self.work.push(Work::Function(id));
        }
    }

    fn functions(&mut self, ids: impl IntoIterator<Item = usize>) {
        for id in ids {
            self.function(id);
        }
    }

    fn env(&mut self, scope: &Scope) {
        if self.envs.insert(scope.identity()) {
            self.work.push(Work::Env(scope.clone()));
        }
    }

    /// Marks a number a host object keeps under an internal `__lumen_..._id` key. Which arena
    /// it indexes depends on the object, so it keeps the slot alive in every arena: keeping
    /// too much is safe, freeing something reachable is not.
    fn any_arena_id(&mut self, id: usize) {
        if mark(&mut self.objects, id) {
            self.work.push(Work::Object(id));
        }
        self.function(id);
        if mark(&mut self.instances, id) {
            self.work.push(Work::Instance(id));
        }
        if mark(&mut self.maps, id) {
            self.work.push(Work::Map(id));
        }
        if mark(&mut self.sets, id) {
            self.work.push(Work::Set(id));
        }
        self.iterator(id);
        self.coroutine(id);
    }

    fn iterator(&mut self, id: usize) {
        if mark(&mut self.iterators, id) {
            self.work.push(Work::Iterator(id));
        }
    }

    fn map(&mut self, id: usize) {
        if mark(&mut self.maps, id) {
            self.work.push(Work::Map(id));
        }
    }

    fn set(&mut self, id: usize) {
        if mark(&mut self.sets, id) {
            self.work.push(Work::Set(id));
        }
    }

    fn coroutine(&mut self, id: usize) {
        if mark(&mut self.coroutines, id) {
            self.work.push(Work::Coroutine(id));
        }
    }

    fn reaction(&mut self, reaction: &PromiseReaction) {
        self.add(48);
        self.functions(
            [
                reaction.on_fulfilled,
                reaction.on_rejected,
                reaction.on_finally,
                reaction.then_method,
            ]
            .into_iter()
            .flatten(),
        );
        if let Some(id) = reaction.coroutine {
            self.coroutine(id);
        }
    }

    fn value(&mut self, value: &ScriptValue) {
        match value {
            ScriptValue::ObjectRef(id) => {
                if mark(&mut self.objects, *id) {
                    self.work.push(Work::Object(*id));
                }
            }
            ScriptValue::Function(id) => self.function(*id),
            ScriptValue::Element(id) => self.node(*id),
            ScriptValue::String(s) if s.len() >= super::heap::LARGE_STRING_THRESHOLD => {
                if self.large_strings.insert(s.identity()) {
                    self.add(s.len());
                }
            }
            ScriptValue::Array(array) => {
                if self.arrays.insert(array.identity()) {
                    self.work.push(Work::Array(array.clone()));
                }
            }
            ScriptValue::Binary(value) => {
                if self.arrays.insert(value.storage_identity()) {
                    self.add(value.owner().byte_len());
                }
                // Properties scripts added to the view, and to its buffer.
                self.value(&ScriptValue::Array(value.named().clone()));
                self.value(&ScriptValue::Array(value.owner().named().clone()));
            }
            ScriptValue::Object(pairs) => {
                for (key, field) in pairs {
                    if key.starts_with("__lumen_") && key.ends_with("_id") {
                        if let ScriptValue::Number(n) = field {
                            if n.is_finite() && *n >= 0.0 {
                                self.any_arena_id(*n as usize);
                            }
                        }
                    }
                    self.value(field);
                }
            }
            _ => {}
        }
    }

    fn values<'a>(&mut self, values: impl IntoIterator<Item = &'a ScriptValue>) {
        for value in values {
            self.value(value);
        }
    }

    fn pairs(&mut self, pairs: &[(String, ScriptValue)]) {
        self.add(pairs_bytes(pairs));
        for (_, value) in pairs {
            self.value(value);
        }
    }
}

impl ScriptContext {
    /// Counts a public entry point that runs script code, and collects garbage first when the
    /// heap grew enough and no other entry point is running.
    pub(super) fn enter_script_task(&mut self, doc: &mut Document) {
        if self.gc.entries == 0 && self.collection_due(doc) {
            self.run_collection(doc);
        }
        self.gc.entries += 1;
        self.load_prelude(doc);
    }

    /// Collects garbage, when due, between two callbacks of one entry point (timers of one
    /// tick). The caller must hold no script value of its own at that point.
    pub(super) fn collect_between_callbacks(&mut self, doc: &mut Document) {
        if self.gc.entries == 1 && self.collection_due(doc) {
            self.run_collection(doc);
        }
    }

    fn collection_due(&self, doc: &Document) -> bool {
        let due = self.gc.next_collection.max(self.first_collection_bytes());
        let nodes_due = self
            .gc
            .next_node_collection
            .max(self.limits.max_dom_nodes / 2);
        // Garbage a measurement in the middle of a task stopped counting still takes memory:
        // free it at the first chance.
        self.heap_bytes_used >= due
            || self.gc.unfreed_bytes > 0
            || doc.live_node_count() >= nodes_due
    }

    /// Measures the script heap again in the middle of a task, when its charge nears the
    /// limit, so a long task that keeps dropping what it allocates does not run out of a
    /// heap that mostly holds garbage.
    ///
    /// Collections run only between tasks: values a task holds on the native stack are not
    /// visible to the marker, so nothing can be freed now. Measuring is safe, though: what
    /// the context reaches (including callers' scopes) replaces the charge, and storage stays
    /// where it is until the next collection between tasks. The measurement runs again only
    /// after the heap grew by an eighth of the limit, so a heap that really is full fails
    /// at the limit instead of being measured on every statement.
    ///
    /// The garbage a measurement stops counting still takes memory until the task ends, so
    /// measurements drop at most one limit's worth of charge between two collections: the
    /// script heap never holds more than twice its limit, live data and garbage together.
    pub(super) fn relieve_heap_pressure(&mut self, doc: &Document) {
        let limit = self.limits.max_script_heap_bytes;
        let threshold = limit.saturating_sub(limit / 8).max(self.gc.pressure_floor);
        if self.heap_bytes_used < threshold || self.gc.unfreed_bytes >= limit {
            return;
        }
        let mut marker = Marker::new(self, doc);
        self.mark_roots(doc, &mut marker);
        self.trace(doc, &mut marker);
        let live = marker.live_bytes.saturating_sub(self.prelude_bytes);
        // Environments that were dropped returned charges the measurement replaces.
        self.heap_released.swap(0, Ordering::Relaxed);
        let heap_before = self.heap_bytes_used;
        let allowance = limit.saturating_sub(self.gc.unfreed_bytes);
        self.heap_bytes_used = live
            .min(heap_before)
            .max(heap_before.saturating_sub(allowance));
        self.gc.unfreed_bytes = self
            .gc
            .unfreed_bytes
            .saturating_add(heap_before - self.heap_bytes_used);
        self.gc.pressure_floor = self.heap_bytes_used.saturating_add(limit / 8);
        self.gc.pressure_measurements = self.gc.pressure_measurements.saturating_add(1);
        if self.heap_bytes_used.saturating_mul(4) > limit.saturating_mul(3) {
            let _logged = record(
                ErrorTier::Low,
                Subsystem::Script,
                "SCRIPT_HEAP_PRESSURE",
                format!(
                    "measuring the heap during a task left {} of {limit} script heap bytes \
                     in use (was {heap_before})",
                    self.heap_bytes_used
                ),
            );
        }
    }

    /// Mid-task heap measurements run so far (see [`Self::relieve_heap_pressure`]).
    #[must_use]
    pub fn heap_pressure_measurements(&self) -> usize {
        self.gc.pressure_measurements
    }

    /// Ends what [`Self::enter_script_task`] started.
    pub(super) fn leave_script_task(&mut self) {
        self.gc.entries = self.gc.entries.saturating_sub(1);
    }

    fn first_collection_bytes(&self) -> usize {
        MIN_COLLECTION_BYTES.min(self.limits.max_script_heap_bytes / 2)
    }

    /// Frees what scripts can no longer reach and measures the script heap again.
    ///
    /// Collections run on their own between tasks; this runs one now. It does nothing while
    /// script code is running. Script values obtained earlier keep pointing at what they
    /// pointed at only while the context still reaches it.
    pub fn collect_garbage(&mut self, doc: &mut Document) -> Option<GcStats> {
        if self.gc.entries > 0 {
            return None;
        }
        Some(self.run_collection(doc))
    }

    /// Heap bytes of everything reachable, as a collection measures them.
    pub(super) fn reachable_bytes(&self, doc: &Document) -> usize {
        let mut marker = Marker::new(self, doc);
        self.mark_roots(doc, &mut marker);
        self.trace(doc, &mut marker);
        marker.live_bytes
    }

    fn run_collection(&mut self, doc: &mut Document) -> GcStats {
        let heap_before = self.heap_bytes_used;
        let mut marker = Marker::new(self, doc);
        self.mark_roots(doc, &mut marker);
        self.trace(doc, &mut marker);
        // What the prelude holds is not the page's.
        let live = marker.live_bytes.saturating_sub(self.prelude_bytes);
        let mut stats = self.sweep(&marker);
        stats.nodes_freed = self.free_nodes(doc, &marker);
        self.large_strings
            .retain(|_, (weak, _)| weak.strong_count() > 0);
        let live_nodes = doc.live_node_count();
        let node_limit = self.limits.max_dom_nodes;
        self.gc.next_node_collection = live_nodes
            .saturating_mul(2)
            .max(live_nodes.saturating_add(1024))
            .min(live_nodes.saturating_add(node_limit.saturating_sub(live_nodes) / 2));
        // Environments dropped by the sweep returned their old charges; the measurement
        // below replaces them.
        self.heap_released.swap(0, Ordering::Relaxed);
        self.heap_bytes_used = live;
        self.gc.pressure_floor = 0;
        self.gc.unfreed_bytes = 0;
        stats.heap_before = heap_before;
        stats.heap_after = live;
        let limit = self.limits.max_script_heap_bytes;
        let headroom = limit.saturating_sub(live) / 2;
        self.gc.next_collection = live
            .saturating_mul(2)
            .max(live.saturating_add(MIN_COLLECTION_BYTES))
            .min(live.saturating_add(headroom));
        if live.saturating_mul(4) > limit.saturating_mul(3) {
            let _logged = record(
                ErrorTier::Low,
                Subsystem::Script,
                "SCRIPT_HEAP_PRESSURE",
                format!(
                    "garbage collection left {live} of {limit} script heap bytes in use \
                     ({} objects, {} functions freed)",
                    stats.objects_freed, stats.functions_freed
                ),
            );
        }
        stats
    }

    /// Everything the context keeps outside the arenas.
    #[allow(clippy::too_many_lines)]
    fn mark_roots(&self, doc: &Document, marker: &mut Marker) {
        let Self {
            limits: _,
            scopes,
            functions,
            host_fns: _,
            math_methods: _,
            console_methods: _,
            reflect_methods: _,
            computed_styles: _,
            node_methods: _,
            dom_methods: _,
            dom_getters: _,
            dom_setters: _,
            object_methods: _,
            number_methods: _,
            date_statics: _,
            symbol_statics: _,
            array_static_methods: _,
            array_methods: _,
            string_methods: _,
            collection_methods: _,
            host_class_methods: _,
            calling_native: _,
            this_methods: _,
            promise_statics: _,
            date_getters: _,
            regexp_methods: _,
            function_methods: _,
            listeners,
            readiness,
            timers,
            promises,
            combinators,
            promise_capability_captures,
            microtasks,
            fetch_resources,
            fetch_resolver: _,
            page_layout: _,
            parallel_loads: _,
            early_responses: _,
            interactive_fetch: _,
            pending_fetches: _,
            pending_xhrs,
            origin: _,
            location_href: _,
            document_referrer: _,
            module_referrer: _,
            viewport_width: _,
            viewport_height: _,
            intersection_active: _,
            intersection_pending: _,
            intersection_scroll: _,
            history_entries,
            history_index: _,
            urls,
            search_params,
            mutation_observers,
            proxies,
            instances: _,
            maps: _,
            sets: _,
            map_serials: _,
            set_serials: _,
            map_next_serial: _,
            set_next_serial: _,
            collection_props: _,
            walkers,
            iterators: _,
            iterator_props: _,
            abort_signals,
            script_events,
            cookies,
            cookie_bridge: _,
            active_super_class,
            constructing_classes,
            constructed_this,
            joining: _,
            boolean_class: _,
            pending_new_target,
            // Traced from the promises and generator objects that resume them.
            coroutines: _,
            error_constructors,
            page_requests,
            library,
            window_dispatch: _,
            reporting_exception: _,
            failed_script: _,
            telling_rejections: _,
            last_regexp_match: _,
            module_failure: _,
            late_handled: _,
            loop_labels: _,
            local_storage,
            session_storage,
            console_logs,
            total_script_bytes: _,
            heap_bytes_used: _,
            heap_released: _,
            large_strings: _,
            dom_mutated: _,
            next_event_id: _,
            next_timer_id: _,
            timer_nesting: _,
            reported_slow_timer: _,
            next_symbol_id: _,
            plain_objects: _,
            // Expandos and prototypes of nodes are traced with their nodes.
            node_properties: _,
            inline_handlers,
            document_fragments: _,
            node_prototypes: _,
            closed_shadow_roots: _,
            history_methods: _,
            shadow_root_interface: _,
            tag_interfaces: _,
            text_interface: _,
            comment_interface: _,
            stack_guard: _,
            stack_budget: _,
            template_contents: _,
            template_content_roots: _,
            custom_elements,
            // Its keys are constructors `custom_elements` already keeps.
            custom_element_names: _,
            upgraded,
            pending_elements,
            attribute_reactions,
            pending_definitions,
            tag_classes: _,
            binary_classes: _,
            host_fn_names: _,
            fn_prototypes: _,
            prototype_enumerability: _,
            fn_prototype_objects: _,
            native_prototype_owners: _,
            linked_prototypes: _,
            constructed: _,
            // Traced with the objects that own the links.
            object_prototypes: _,
            fn_prototype_parents: _,
            fn_prototype_aliases: _,
            node_interfaces,
            active_origins: _,
            inside_try_catch: _,
            native_receiver_call: _,
            // Weak: the lists are traced through the values that hold them.
            live_lists: _,
            // Frozen lists of objects that hold only text and numbers.
            rule_lists: _,
            script_names: _,
            script_sources: _,
            next_script_source: _,
            next_script_name: _,
            current_script: _,
            current_script_url: _,
            modules,
            import_map: _,
            non_enumerable: _,
            restrictions: _,
            idle_time_remaining,
            module_exports_stack,
            module_live_exports,
            current_script_element: _,
            started_scripts: _,
            pending_scripts,
            running_inserted_scripts: _,
            inserted_script_count: _,
            inserted_script_limit_logged: _,
            inserted_script_errors: _,
            inserted_stylesheets: _,
            function_properties: _,
            function_getters: _,
            function_setters: _,
            function_parents: _,
            function_proto_objects: _,
            accessors_defined: _,
            reported_dom_members: _,
            virtual_time_ms: _,
            prelude_loaded: _,
            built_in_globals: _,
            prelude_bytes: _,
            gc: _,
            string_cache: _,
            profiler: _,
            spare_scope_stacks: _,
            parked_scopes,
            spare_arg_lists: _,
            spare_frames: _,
            bc_stack,
            bc_closures,
            bc_iterators,
            #[cfg(test)]
                tree_walking_only: _,
            #[cfg(test)]
                compiled_calls: _,
            #[cfg(test)]
                compile_after: _,
        } = self;

        marker.values(bc_stack);
        for iterator in bc_iterators.iter().flatten().flatten() {
            match iterator {
                super::iteration::ScriptIterator::Array(array, _) => {
                    marker.value(&ScriptValue::Array(array.clone()));
                }
                super::iteration::ScriptIterator::Values(values) => {
                    for value in values.as_slice() {
                        marker.value(value);
                    }
                }
                super::iteration::ScriptIterator::Script(object) => marker.value(object),
                super::iteration::ScriptIterator::Builtin(id) => marker.iterator(*id),
                super::iteration::ScriptIterator::Generator(id) => marker.coroutine(*id),
            }
        }
        for scope in bc_closures.iter().flatten().flatten() {
            marker.env(scope);
        }
        marker.node(doc.root());
        for scope in scopes.iter().chain(parked_scopes.iter().flatten()) {
            marker.env(scope);
        }
        // Host functions are never collected; their ids may sit in tables of their own.
        for (id, function) in functions.iter().enumerate() {
            if matches!(function, CallableFn::Host(_)) {
                marker.function(id);
            }
        }
        // Listeners are traced with their nodes; their own size counts here.
        marker.add(
            listeners
                .iter()
                .map(|listener| 48 + listener.event_type.len())
                .sum(),
        );
        marker.functions(readiness.function_ids());
        for node in page_requests.nodes() {
            marker.node(node);
        }
        if let Some(library) = library {
            marker.value(library);
        }
        for timer in timers {
            marker.add(64);
            marker.function(timer.fn_id);
            marker.values(&timer.args);
            marker.add(timer.args.iter().map(estimate_value_bytes).sum());
        }
        for (resolve, reject) in promise_capability_captures {
            marker.value(resolve);
            marker.value(reject);
        }
        for combinator in combinators {
            marker.add(48);
            for value in &combinator.values {
                marker.add(estimate_value_bytes(value));
                marker.value(value);
            }
        }
        for promise in promises {
            marker.add(48);
            if let super::PromiseStatus::Fulfilled(value) | super::PromiseStatus::Rejected(value) =
                &promise.status
            {
                marker.add(estimate_value_bytes(value));
                marker.value(value);
            }
            for reaction in &promise.reactions {
                marker.reaction(reaction);
            }
        }
        for task in microtasks {
            marker.add(estimate_value_bytes(&task.settled_value));
            marker.value(&task.settled_value);
            marker.reaction(&task.reaction);
        }
        for (url, (_, body)) in fetch_resources {
            marker.add(url.len() + body.len() + 64);
        }
        for pending in pending_xhrs {
            marker.value(&pending.xhr);
        }
        for (url, state) in history_entries {
            marker.add(url.len() + estimate_value_bytes(state) + 16);
            marker.value(state);
        }
        for (url, ns_val) in modules {
            marker.add(url.len() + estimate_value_bytes(ns_val) + 32);
            marker.value(ns_val);
        }
        for &obj_id in module_exports_stack {
            marker.value(&ScriptValue::ObjectRef(obj_id));
        }
        for (&ns_id, map) in module_live_exports {
            marker.value(&ScriptValue::ObjectRef(ns_id));
            for (scope, _) in map.values() {
                marker.env(scope);
            }
        }
        marker.add(urls.len() * 64 + search_params.len() * 48);
        for (target, handler) in proxies {
            marker.add(48);
            marker.value(target);
            marker.value(handler);
        }
        for observer in mutation_observers {
            marker.add(32 * observer.targets.len() + 64 * observer.records.len() + 48);
            marker.function(observer.callback_fn_id);
            for target in &observer.targets {
                marker.node(target.target);
            }
            for queued in &observer.records {
                marker.node(queued.target);
                if let crate::dom_api::MutationKind::ChildList {
                    added_nodes,
                    removed_nodes,
                } = &queued.kind
                {
                    for node in added_nodes.iter().chain(removed_nodes) {
                        marker.node(*node);
                    }
                }
            }
        }
        for walker in walkers {
            for node in walker.nodes() {
                marker.node(node);
            }
        }
        for (node, _) in pending_elements {
            marker.node(*node);
        }
        for node in attribute_reactions.pending_nodes() {
            marker.node(node);
        }
        for signal in abort_signals {
            marker.add(48);
            marker.value(&signal.reason);
            marker.functions(signal.listeners.iter().copied());
        }
        for event in script_events {
            marker.add(64 + event.event_type.len());
            if let Some(detail) = &event.detail {
                marker.value(detail);
            }
            if let Some(target) = &event.target_object {
                marker.value(target);
            }
            marker.pairs(&event.expandos);
            for node in event.target.iter().chain(&event.current_target) {
                marker.node(*node);
            }
        }
        for store in [cookies, local_storage, session_storage] {
            for entries in store.values() {
                marker.add(
                    entries
                        .iter()
                        .map(|(key, value)| key.len() + value.len() + 24)
                        .sum(),
                );
            }
        }
        marker.function(active_super_class.unwrap_or(usize::MAX));
        marker.functions(constructing_classes.iter().copied());
        for value in constructed_this.iter().flatten() {
            marker.value(value);
        }
        marker.functions(*pending_new_target);
        marker.functions(error_constructors.values().copied());
        for node in pending_scripts {
            marker.node(*node);
        }
        marker.add(console_logs.iter().map(|line| line.len() + 16).sum());
        for (name, constructor) in custom_elements {
            marker.add(name.len() + 64);
            marker.value(constructor);
        }
        marker.functions(upgraded.values().map(|upgrade| upgrade.class));
        marker.functions(attribute_reactions.class_ids());
        marker.functions(pending_definitions.values().copied());
        marker.functions(inline_handlers.values().flatten().copied());
        marker.functions(node_interfaces.iter().copied());
        marker.functions(idle_time_remaining.iter().copied());
    }

    /// Follows marked values and nodes until nothing new is reached.
    fn trace(&self, doc: &Document, marker: &mut Marker) {
        let mut listeners: HashMap<NodeId, Vec<usize>> = HashMap::new();
        // A handler is marked with the property that holds it.
        for listener in self
            .listeners
            .iter()
            .filter(|l| l.fn_id != super::event_handlers::HANDLER_SLOT)
        {
            listeners
                .entry(listener.node_id)
                .or_default()
                .push(listener.fn_id);
        }
        let content_owners: HashMap<NodeId, NodeId> = self
            .template_contents
            .iter()
            .map(|(template, content)| (*content, *template))
            .collect();
        loop {
            if let Some(node) = marker.node_work.pop() {
                self.trace_node_tree(doc, marker, node, &listeners, &content_owners);
                continue;
            }
            let Some(work) = marker.work.pop() else {
                break;
            };
            match work {
                Work::Object(id) => {
                    if let Some(properties) = self.plain_objects.get(id) {
                        marker.pairs(properties);
                    }
                    if let Some(proto) = self.object_prototypes.get(&id) {
                        marker.add(16);
                        marker.value(proto);
                    }
                }
                Work::Function(id) => self.trace_function(marker, id),
                Work::Instance(id) => {
                    if let Some(instance) = self.instances.get(id) {
                        marker.add(48);
                        marker.function(instance.class_fn_id);
                        marker.pairs(&instance.fields);
                        for key in &instance.non_enumerable {
                            marker.add(key.len().saturating_add(24));
                        }
                        if let Some(base) = &instance.base {
                            marker.value(base);
                        }
                    }
                }
                Work::Map(id) => {
                    if let Some(props) = self.collection_props.get(&CollectionSlot::Map(id)) {
                        marker.pairs(props);
                    }
                    if let Some(entries) = self.maps.get(id) {
                        marker.add(48);
                        for (key, value) in entries.iter() {
                            marker.add(estimate_value_bytes(key) + estimate_value_bytes(value));
                            marker.value(key);
                            marker.value(value);
                        }
                    }
                }
                Work::Set(id) => {
                    if let Some(props) = self.collection_props.get(&CollectionSlot::Set(id)) {
                        marker.pairs(props);
                    }
                    if let Some(items) = self.sets.get(id) {
                        marker.add(48 + items.iter().map(estimate_value_bytes).sum::<usize>());
                        marker.values(items.as_slice());
                    }
                }
                Work::Iterator(id) => {
                    if let Some(props) = self.iterator_props.get(&id) {
                        marker.pairs(props);
                    }
                    if let Some(iterator) = self.iterators.get(id) {
                        if let Some(items) = iterator.snapshot_items() {
                            marker.add(48 + array_heap_bytes(items));
                            marker.values(items);
                        }
                        // A live iterator keeps its Map or Set alive until it is exhausted.
                        match iterator.live_collection() {
                            Some(CollectionSlot::Map(map_id)) => marker.map(map_id),
                            Some(CollectionSlot::Set(set_id)) => marker.set(set_id),
                            None => {}
                        }
                    }
                }
                Work::Coroutine(id) => {
                    let Some(CoroutineSlot::Suspended(coroutine)) = self.coroutines.get(id) else {
                        continue;
                    };
                    marker.add(std::mem::size_of_val(&**coroutine));
                    for scope in coroutine.scopes() {
                        marker.env(scope);
                    }
                    marker.functions(coroutine.super_class());
                    coroutine.visit_values(|value| marker.value(value));
                    for (iterator, generator) in coroutine.iterator_ids() {
                        if let Some(id) = iterator {
                            marker.iterator(id);
                        }
                        if let Some(id) = generator {
                            marker.coroutine(id);
                        }
                    }
                }
                Work::Env(scope) => {
                    let mut bytes = 0usize;
                    let mut found = Vec::new();
                    scope.for_each_binding(|name, value| {
                        bytes = bytes
                            .saturating_add(name.len())
                            .saturating_add(estimate_value_bytes(value));
                        found.push(value.clone());
                    });
                    scope.for_each_live_link(|target| marker.env(target));
                    scope.set_charge(bytes, &self.heap_released);
                    marker.add(bytes);
                    marker.values(&found);
                }
                Work::Array(array) => {
                    let mut bytes = 16usize;
                    let mut found = Vec::new();
                    array.for_each_value(|name, value| {
                        bytes = bytes
                            .saturating_add(name.map_or(0, str::len))
                            .saturating_add(estimate_value_bytes(value));
                        if matches!(
                            value,
                            ScriptValue::ObjectRef(_)
                                | ScriptValue::Function(_)
                                | ScriptValue::Array(_)
                                | ScriptValue::Binary(_)
                                | ScriptValue::Object(_)
                        ) {
                            found.push(value.clone());
                        }
                    });
                    marker.add(bytes);
                    marker.values(&found);
                }
            }
        }
    }

    /// Marks the whole tree `node` belongs to: up through parents, shadow hosts and the
    /// templates owning a content fragment, then down through children, shadow roots and
    /// template contents.
    fn trace_node_tree(
        &self,
        doc: &Document,
        marker: &mut Marker,
        node: NodeId,
        listeners: &HashMap<NodeId, Vec<usize>>,
        content_owners: &HashMap<NodeId, NodeId>,
    ) {
        let mut top = node;
        for _ in 0..=doc.node_count() {
            let up = doc
                .node(top)
                .and_then(|n| n.parent)
                .or_else(|| doc.shadow_host(top))
                .or_else(|| content_owners.get(&top).copied());
            match up {
                Some(parent) => top = parent,
                None => break,
            }
        }
        let mut stack = vec![top];
        while let Some(id) = stack.pop() {
            if !mark(&mut marker.nodes, id.0 as usize) {
                continue;
            }
            if let Some(properties) = self.node_properties.get(&id) {
                marker.pairs(properties);
            }
            if let Some(functions) = listeners.get(&id) {
                marker.functions(functions.iter().copied());
            }
            if let Some(prototype) = self.node_prototypes.get(&id) {
                marker.function(*prototype);
            }
            if let Some(upgrade) = self.upgraded.get(&id) {
                marker.function(upgrade.class);
            }
            let Some(current) = doc.node(id) else {
                continue;
            };
            let mut child = current.first_child;
            while let Some(c) = child {
                stack.push(c);
                child = doc.node(c).and_then(|n| n.next_sibling);
            }
            if let Some(root) = doc.shadow_root(id) {
                stack.push(root);
            }
            if let Some(content) = self.template_contents.get(&id) {
                stack.push(*content);
            }
        }
    }

    /// Frees the nodes the marker did not reach and forgets what the context kept for them.
    fn free_nodes(&mut self, doc: &mut Document, marker: &Marker) -> usize {
        let freed = doc.free_unreachable_nodes(&marker.nodes);
        if freed == 0 {
            return 0;
        }
        let gone = |id: NodeId| doc.is_freed(id);
        self.node_properties.retain(|id, _| !gone(*id));
        self.node_prototypes.retain(|id, _| !gone(*id));
        self.upgraded.retain(|id, _| !gone(*id));
        self.listeners.retain(|listener| !gone(listener.node_id));
        self.template_contents
            .retain(|template, content| !gone(*template) && !gone(*content));
        self.template_content_roots.retain(|id| !gone(*id));
        self.document_fragments.retain(|id| !gone(*id));
        self.closed_shadow_roots.retain(|id| !gone(*id));
        self.attribute_reactions.forget_nodes(gone);
        freed
    }

    fn trace_function(&self, marker: &mut Marker, id: usize) {
        match self.functions.get(id) {
            Some(CallableFn::User {
                node,
                captured,
                super_class,
                ..
            }) => {
                marker.add(
                    64 + node.params.iter().map(|p| p.len()).sum::<usize>()
                        + captured.len() * std::mem::size_of::<Scope>(),
                );
                for scope in captured.iter() {
                    marker.env(scope);
                }
                if let Some(parent) = super_class {
                    marker.function(*parent);
                }
            }
            Some(CallableFn::Class(class)) => {
                marker.add(48 + class.name.len());
                marker.functions(class.super_class);
                marker.functions(class.constructor);
                marker.functions(class.field_init);
                for (name, method) in &class.methods {
                    marker.add(name.len() + 16);
                    marker.function(*method);
                }
            }
            Some(CallableFn::Bound {
                target,
                this_arg,
                bound_args,
            }) => {
                marker.add(48 + estimate_value_bytes(this_arg));
                marker.function(*target);
                marker.value(this_arg);
                marker.values(bound_args);
                marker.add(bound_args.iter().map(estimate_value_bytes).sum());
            }
            Some(CallableFn::Host(_)) | None => {}
        }
        // Data stored on the function itself.
        if let Some(properties) = self.function_properties.get(&id) {
            marker.pairs(properties);
        }
        if let Some(prototype) = self.fn_prototypes.get(&id) {
            marker.pairs(prototype);
        }
        if let Some(flags) = self.prototype_enumerability.get(&id) {
            for name in flags.keys() {
                marker.add(name.len().saturating_add(48));
            }
        }
        if let Some(&obj_id) = self.fn_prototype_objects.get(&id) {
            marker.value(&ScriptValue::ObjectRef(obj_id));
        }
        if let Some(prototype) = self.linked_prototypes.get(&id) {
            marker.add(32);
            marker.value(prototype);
        }
        if let Some(getters) = self.function_getters.get(&id) {
            for (name, (getter, _, _)) in getters {
                marker.add(name.len() + 48);
                marker.function(*getter);
            }
        }
        if let Some(setters) = self.function_setters.get(&id) {
            for (name, setter) in setters {
                marker.add(name.len() + 32);
                marker.function(*setter);
            }
        }
        if let Some(parent) = self.fn_prototype_parents.get(&id) {
            marker.function(*parent);
        }
        if let Some(owner) = self.fn_prototype_aliases.get(&id) {
            marker.function(*owner);
        }
        if let Some(parent) = self.function_parents.get(&id) {
            marker.function(*parent);
        }
        if let Some(proto) = self.function_proto_objects.get(&id) {
            marker.value(proto);
        }
    }

    /// Empties every arena slot the marker did not reach.
    fn sweep(&mut self, marker: &Marker) -> GcStats {
        let mut stats = GcStats::default();
        for (id, properties) in self.plain_objects.iter_mut().enumerate() {
            if !marker.objects[id] && properties.capacity() > 0 {
                *properties = KeyedList::default();
                stats.objects_freed += 1;
            }
        }
        let objects = &marker.objects;
        self.non_enumerable
            .retain(|id, _| objects.get(*id).copied().unwrap_or(false));
        self.restrictions
            .retain(|id, _| objects.get(*id).copied().unwrap_or(false));
        self.object_prototypes
            .retain(|id, _| objects.get(*id).copied().unwrap_or(false));
        for id in 0..self.functions.len() {
            if marker.functions[id] || matches!(self.functions[id], CallableFn::Host(_)) {
                continue;
            }
            self.functions[id] = CallableFn::Host(HostBuiltin::Collected);
            self.function_properties.remove(&id);
            self.fn_prototypes.remove(&id);
            self.prototype_enumerability.remove(&id);
            self.fn_prototype_objects.remove(&id);
            self.linked_prototypes.remove(&id);
            self.constructed.remove(&id);
            self.function_getters.remove(&id);
            self.function_setters.remove(&id);
            self.fn_prototype_parents.remove(&id);
            self.fn_prototype_aliases.remove(&id);
            self.function_parents.remove(&id);
            self.function_proto_objects.remove(&id);
            stats.functions_freed += 1;
        }
        for (id, instance) in self.instances.iter_mut().enumerate() {
            if !marker.instances[id]
                && (instance.fields.capacity() > 0
                    || instance.non_enumerable.capacity() > 0
                    || instance.base.is_some())
            {
                instance.fields = Vec::new();
                instance.non_enumerable = Vec::new();
                instance.base = None;
                stats.others_freed += 1;
            }
        }
        self.collection_props.retain(|slot, _| match *slot {
            CollectionSlot::Map(id) => marker.maps.get(id).copied().unwrap_or(false),
            CollectionSlot::Set(id) => marker.sets.get(id).copied().unwrap_or(false),
        });
        self.iterator_props
            .retain(|&id, _| marker.iterators.get(id).copied().unwrap_or(false));
        for (id, entries) in self.maps.iter_mut().enumerate() {
            if !marker.maps[id] && entries.capacity() > 0 {
                *entries = KeyedList::default();
                stats.others_freed += 1;
            }
            if !marker.maps[id] {
                if let Some(serials) = self.map_serials.get_mut(id) {
                    *serials = Vec::new();
                }
            }
        }
        for (id, items) in self.sets.iter_mut().enumerate() {
            if !marker.sets[id] && items.capacity() > 0 {
                *items = KeyedList::default();
                stats.others_freed += 1;
            }
            if !marker.sets[id] {
                if let Some(serials) = self.set_serials.get_mut(id) {
                    *serials = Vec::new();
                }
            }
        }
        for (id, iterator) in self.iterators.iter_mut().enumerate() {
            if !marker.iterators[id] && iterator.release() {
                stats.others_freed += 1;
            }
        }
        for (id, slot) in self.coroutines.iter_mut().enumerate() {
            if !marker.coroutines[id] && matches!(slot, CoroutineSlot::Suspended(_)) {
                *slot = CoroutineSlot::Finished;
                stats.others_freed += 1;
            }
        }
        stats
    }
}
