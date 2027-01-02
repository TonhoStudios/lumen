//! `MutationObserver` records and delivery.

use super::*;

impl ScriptContext {
    pub(crate) fn alloc_mutation_observer(
        &mut self,
        callback_fn_id: usize,
    ) -> Result<usize, LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::MutationObservers,
            self.mutation_observers.len().saturating_add(1),
            self.limits.max_mutation_observers,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.alloc_heap(64)?;
        let obs_id = self.mutation_observers.len();
        self.mutation_observers.push(MutationObserverState {
            callback_fn_id,
            targets: Vec::new(),
            records: Vec::new(),
        });
        Ok(obs_id)
    }

    pub(crate) fn observe_mutation_target(
        &mut self,
        obs_id: usize,
        target: NodeId,
        options: MutationObserverOptions,
    ) -> Result<(), LumenError> {
        self.alloc_heap(32)?;
        if let Some(obs) = self.mutation_observers.get_mut(obs_id) {
            if let Some(existing) = obs.targets.iter_mut().find(|t| t.target == target) {
                existing.options = options;
            } else {
                obs.targets.push(ObservedTarget { target, options });
            }
        }
        Ok(())
    }

    pub(crate) fn disconnect_mutation_observer(&mut self, obs_id: usize) {
        if let Some(obs) = self.mutation_observers.get_mut(obs_id) {
            obs.targets.clear();
            let dropped = std::mem::take(&mut obs.records).len();
            self.release_mutation_records(dropped);
        }
    }

    pub(crate) fn take_mutation_records(&mut self, obs_id: usize) -> Vec<QueuedMutationRecord> {
        let records = self
            .mutation_observers
            .get_mut(obs_id)
            .map_or_else(Vec::new, |obs| std::mem::take(&mut obs.records));
        self.release_mutation_records(records.len());
        records
    }

    /// Returns the heap charged for `count` queued records once they leave the queue.
    pub(super) fn release_mutation_records(&mut self, count: usize) {
        self.release_heap(count.saturating_mul(MUTATION_RECORD_HEAP_BYTES));
    }

    pub(crate) fn record_mutation(
        &mut self,
        doc: &Document,
        target: NodeId,
        kind: MutationKind,
    ) -> Result<(), LumenError> {
        if let MutationKind::ChildList { added_nodes, .. } = &kind {
            self.note_inserted_scripts(doc, added_nodes);
        }
        if !self.custom_elements.is_empty() {
            match &kind {
                MutationKind::ChildList {
                    added_nodes,
                    removed_nodes,
                } => {
                    self.pending_elements.extend(
                        removed_nodes
                            .iter()
                            .chain(added_nodes)
                            .map(|node| (*node, false)),
                    );
                }
                MutationKind::Attributes { attribute_name, .. } => {
                    self.queue_attribute_reaction(doc, target, attribute_name);
                }
                _ => {}
            }
        }
        if self.mutation_observers.is_empty() {
            return Ok(());
        }

        let mut ancestors = Vec::new();
        let mut cursor = doc.node(target).and_then(|n| n.parent);
        let max_steps = doc.node_count();
        for _ in 0..=max_steps {
            let Some(cid) = cursor else {
                break;
            };
            ancestors.push(cid);
            cursor = doc.node(cid).and_then(|n| n.parent);
        }

        let mut matching_observers = Vec::new();
        for (obs_idx, obs) in self.mutation_observers.iter().enumerate() {
            let mut matched = false;
            let mut wants_old_value = false;
            for ot in &obs.targets {
                let node_matches =
                    ot.target == target || (ot.options.subtree && ancestors.contains(&ot.target));
                if !node_matches {
                    continue;
                }
                let kind_matches = match &kind {
                    MutationKind::ChildList { .. } => ot.options.child_list,
                    MutationKind::Attributes { attribute_name, .. } => {
                        ot.options.attributes
                            && ot
                                .options
                                .attribute_filter
                                .as_ref()
                                .is_none_or(|filter| filter.iter().any(|n| n == attribute_name))
                    }
                    MutationKind::CharacterData => ot.options.character_data,
                };
                if kind_matches {
                    matched = true;
                    wants_old_value |= ot.options.attribute_old_value;
                }
            }
            if matched {
                matching_observers.push((obs_idx, wants_old_value));
            }
        }
        if matching_observers.is_empty() {
            return Ok(());
        }

        let mut total_queued: usize = self
            .mutation_observers
            .iter()
            .map(|obs| obs.records.len())
            .sum();

        for (obs_idx, wants_old_value) in matching_observers {
            if let Err(violation) = check_limit(
                LimitKind::MutationRecords,
                total_queued.saturating_add(1),
                self.limits.max_mutation_records,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    format!(
                        "{violation}: too many DOM changes queued for MutationObserver callbacks before the end of the task {}",
                        self.describe_origin()
                    ),
                ));
            }
            total_queued = total_queued.saturating_add(1);
            self.alloc_heap(MUTATION_RECORD_HEAP_BYTES)?;
            let record_kind = match &kind {
                MutationKind::Attributes {
                    attribute_name,
                    old_value,
                } => MutationKind::Attributes {
                    attribute_name: attribute_name.clone(),
                    old_value: if wants_old_value {
                        old_value.clone()
                    } else {
                        None
                    },
                },
                other => other.clone(),
            };
            self.mutation_observers[obs_idx]
                .records
                .push(QueuedMutationRecord {
                    target,
                    kind: record_kind,
                });
        }
        Ok(())
    }

    pub(super) fn flush_mutation_observers(
        &mut self,
        doc: &mut Document,
        fuel: &mut BudgetCounter,
        mut event_state: Option<&mut EventRuntimeState>,
    ) -> Result<(), LumenError> {
        loop {
            let pending_indices: Vec<usize> = self
                .mutation_observers
                .iter()
                .enumerate()
                .filter(|(_, obs)| !obs.records.is_empty())
                .map(|(idx, _)| idx)
                .collect();
            if pending_indices.is_empty() {
                break;
            }
            self.step_fuel(fuel)?;
            for obs_idx in pending_indices {
                let records = std::mem::take(&mut self.mutation_observers[obs_idx].records);
                if records.is_empty() {
                    continue;
                }
                self.release_mutation_records(records.len());
                let fn_id = self.mutation_observers[obs_idx].callback_fn_id;
                let js_records: Vec<ScriptValue> = records
                    .into_iter()
                    .map(build_mutation_record_object)
                    .collect();
                // The records array is a temporary argument: the callback is charged again
                // for whatever it stores, so its own charge ends with the call.
                let array_bytes = array_heap_bytes(&js_records);
                self.alloc_heap(array_bytes)?;
                let observer_obj = make_mutation_observer_object(obs_idx);
                let called = self.call_user_fn(
                    doc,
                    fn_id,
                    vec![ScriptValue::Array(JsArray::from(js_records)), observer_obj],
                    fuel,
                    0,
                    event_state.as_deref_mut(),
                );
                let script = self.function_script(fn_id);
                let delivered = match called {
                    Ok(_) => Ok(()),
                    Err(abort) => self.report_uncaught(doc, abort, script, fuel, 0),
                }
                .map_err(|abort| abort_to_lumen_error(self, abort));
                self.release_heap(array_bytes);
                delivered?;
            }
        }
        Ok(())
    }

    pub(crate) fn mark_dom_mutated(&mut self) {
        self.dom_mutated = true;
        self.intersection_pending = self.intersection_active;
        self.computed_styles.invalidate();
    }
}

/// Heap charged for each `MutationRecord` while it waits in an observer's queue.
const MUTATION_RECORD_HEAP_BYTES: usize = 64;
