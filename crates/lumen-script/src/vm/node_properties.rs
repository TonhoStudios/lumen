//! Script-visible properties of DOM nodes, fragments and shadow roots.

use super::*;

impl ScriptContext {
    pub(crate) fn mark_closed_shadow_root(&mut self, root: NodeId) {
        self.closed_shadow_roots.insert(root);
    }

    pub(crate) fn is_closed_shadow_root(&self, root: NodeId) -> bool {
        self.closed_shadow_roots.contains(&root)
    }

    pub(crate) fn node_has_own_property(&self, node_id: NodeId, key: &str) -> bool {
        self.node_properties
            .get(&node_id)
            .is_some_and(|pairs| pairs.iter().any(|(name, _)| name == key))
    }

    pub(super) fn node_script_property(
        &self,
        doc: &Document,
        node_id: NodeId,
        prop: &str,
    ) -> Option<ScriptValue> {
        doc.node(node_id)?;
        if let Some(value) = self
            .node_properties
            .get(&node_id)
            .and_then(|pairs| pairs.iter().find(|(key, _)| key == prop))
            .map(|(_, value)| value.clone())
        {
            return Some(value);
        }
        if prop == "__proto__" {
            return Some(self.fn_prototype_value(self.node_class(doc, node_id)));
        }
        if let Some(&class) = self.node_prototypes.get(&node_id) {
            if prop == "constructor" {
                return Some(ScriptValue::Function(class));
            }
            if let Some(id) = self.find_class_method(class, prop) {
                return Some(ScriptValue::Function(id));
            }
            if let Some(value) = self.fn_prototype_raw_property(class, prop) {
                return Some(value);
            }
        }
        if let Some(state) = self.upgraded.get(&node_id) {
            if prop == "constructor" {
                return Some(ScriptValue::Function(state.class));
            }
            if let Some(id) = self.find_class_method(state.class, prop) {
                return Some(ScriptValue::Function(id));
            }
            if let Some(value) = self.fn_prototype_raw_property(state.class, prop) {
                return Some(value);
            }
        }
        let prototype = if doc.is_shadow_root(node_id) {
            Some(self.shadow_root_interface)
        } else if self.document_fragments.contains(&node_id) {
            Some(self.host_fns.document_fragment)
        } else {
            match &doc.node(node_id)?.kind {
                NodeKind::Element(_) | NodeKind::Text(_) | NodeKind::Comment(_) => {
                    Some(self.node_class(doc, node_id))
                }
                _ => None,
            }
        };
        // Nodes end their chain at `EventTarget.prototype` (where polyfills such as ShadyDOM
        // install their event methods) and then `Object.prototype`.
        prototype
            .and_then(|id| self.fn_prototype_raw_property(id, prop))
            .or_else(|| self.fn_prototype_raw_property(self.host_fns.node, prop))
            .or_else(|| self.fn_prototype_raw_property(self.host_fns.object, prop))
            .or_else(|| {
                (prop == "constructor")
                    .then(|| ScriptValue::Function(self.node_class(doc, node_id)))
            })
    }

    pub(crate) fn document_script_property(&self, prop: &str) -> Option<ScriptValue> {
        self.fn_prototype_raw_property(self.host_fns.document, prop)
            .or_else(|| self.fn_prototype_raw_property(self.host_fns.node, prop))
    }

    /// Whether `node` is the content of a `<template>` or lies inside one.
    pub(crate) fn in_template_content(&self, doc: &Document, node: NodeId) -> bool {
        if self.template_content_roots.is_empty() {
            return false;
        }
        let mut current = Some(node);
        for _ in 0..=usize::from(u16::MAX) {
            let Some(id) = current else {
                return false;
            };
            if self.template_content_roots.contains(&id) {
                return true;
            }
            current = doc.node(id).and_then(|n| n.parent);
        }
        false
    }

    pub(crate) fn is_fragment(&self, id: NodeId) -> bool {
        self.document_fragments.contains(&id)
    }

    pub(crate) fn register_document_fragment(&mut self, node_id: NodeId) -> Result<(), LumenError> {
        self.alloc_heap(16)?;
        self.document_fragments.insert(node_id);
        Ok(())
    }

    pub(crate) fn set_node_script_property(
        &mut self,
        node_id: NodeId,
        name: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&value)?;
        self.alloc_heap(
            name.len()
                .saturating_add(estimate_value_bytes(&value))
                .saturating_add(24),
        )?;
        self.note_handler_property(node_id, name, &value);
        let properties = self.node_properties.entry(node_id).or_default();
        if let Some((_, slot)) = properties.iter_mut().find(|(key, _)| key == name) {
            *slot = value;
        } else {
            properties.push((name.to_owned(), value));
        }
        Ok(())
    }
}
