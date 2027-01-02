//! Prototype chains: classes, function prototypes, instances and data prototypes.

use super::*;

impl ScriptContext {
    pub(crate) fn noop_host_fn(&self) -> usize {
        self.host_fns.port_noop
    }

    pub(crate) fn instance_fields(&self, inst_id: usize) -> Option<&[(String, ScriptValue)]> {
        self.instances.get(inst_id).map(|i| i.fields.as_slice())
    }

    pub(crate) fn instance_member(
        &self,
        doc: &Document,
        id: usize,
        prop: &str,
    ) -> Result<ScriptValue, LumenError> {
        let value = self.instance_property(id, prop);
        if matches!(value, ScriptValue::Undefined) {
            if let Some(base) = self.instance_base(id) {
                return self.get_member_value(doc, &base, prop);
            }
        }
        Ok(value)
    }

    pub(crate) fn instance_property(&self, inst_id: usize, prop: &str) -> ScriptValue {
        let Some(inst) = self.instances.get(inst_id) else {
            return ScriptValue::Undefined;
        };
        if let Some((_, val)) = inst
            .fields
            .iter()
            .find(|(k, _)| crate::text_eq::same_key(k, prop))
        {
            return val.clone();
        }
        self.inherited_instance_property(inst, prop)
    }

    /// The caller has already ruled out an own field. Writes need the same
    /// prototype lookup as reads, including setters added after construction.
    pub(super) fn inherited_instance_property(
        &self,
        inst: &InstanceState,
        prop: &str,
    ) -> ScriptValue {
        if let Some(val) = self.fn_prototype_raw_property(inst.class_fn_id, prop) {
            return val;
        }
        // find_class_method would repeat the same lookup and stop immediately
        // for ordinary functions. Only classes have a method table.
        if matches!(
            self.functions.get(inst.class_fn_id),
            Some(CallableFn::Class(_))
        ) {
            if let Some(method_id) = self.find_class_method(inst.class_fn_id, prop) {
                return ScriptValue::Function(method_id);
            }
        }
        if prop == "constructor" {
            return ScriptValue::Function(inst.class_fn_id);
        }
        if inst.base.is_none() {
            if let Some(value) = self.native_class_member(inst.class_fn_id, prop) {
                return value;
            }
            if !self.prototype_ends_early(inst.class_fn_id) {
                return match prop {
                    "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
                    _ => self.object_prototype_member(prop),
                };
            }
        }
        ScriptValue::Undefined
    }

    /// Whether the prototypes of `class` end before `Object.prototype`
    /// (`C.prototype = Object.create(null)`).
    fn prototype_ends_early(&self, class: usize) -> bool {
        let mut current = Some(class);
        for _ in 0..64 {
            let Some(id) = current else { return false };
            if self.fn_prototype_objects.get(&id).is_some_and(|object| {
                self.object_prototypes.get(object) == Some(&ScriptValue::Null)
            }) {
                return true;
            }
            current = self.prototype_parent(id);
        }
        false
    }

    /// A native method (`addEventListener`) that objects of a class inherit from a built-in
    /// constructor the class descends from.
    pub(crate) fn native_class_member(&self, class: usize, prop: &str) -> Option<ScriptValue> {
        let mut current = Some(class);
        for _ in 0..64 {
            let id = current?;
            if id == self.host_fns.object {
                return None;
            }
            if matches!(self.functions.get(id), Some(CallableFn::Host(_))) {
                return Some(self.fn_prototype_property(id, prop))
                    .filter(|value| !matches!(value, ScriptValue::Undefined));
            }
            current = self.prototype_parent(id);
        }
        None
    }

    /// The constructor a host object is an instance of.
    pub(super) fn host_class(&self, pairs: &[(String, ScriptValue)]) -> Option<usize> {
        match host_object_tag(pairs)? {
            "boxed" => boxed::unboxed(pairs).map(|value| self.boxed_class(value)),
            "generator" | "async_generator" => Some(self.host_fns.iterator),
            "iterator" => {
                let class = pairs.iter().find(|(name, _)| name == "__lumen_iter_class");
                match class {
                    Some((_, ScriptValue::String(class))) => self.tag_classes.get(class.as_str()),
                    _ => None,
                }
                .copied()
                .or(Some(self.host_fns.iterator))
            }
            tag => self.tag_classes.get(tag).copied(),
        }
    }

    /// What scripts stored on the prototype of a host object's constructor
    /// (`Set.prototype.union = ...`), and `constructor` itself.
    pub(crate) fn host_class_member(
        &self,
        pairs: &[(String, ScriptValue)],
        prop: &str,
    ) -> Option<ScriptValue> {
        let class = self.host_class(pairs)?;
        if prop == "constructor" {
            let plain = matches!(host_object_tag(pairs), Some("math" | "json"));
            return Some(ScriptValue::Function(if plain {
                self.host_fns.object
            } else {
                class
            }));
        }
        let mut current = Some(class);
        for _ in 0..16 {
            let id = current?;
            if let Some(value) = self.fn_prototype_raw_property(id, prop) {
                return Some(value);
            }
            current = self.prototype_parent(id);
        }
        None
    }

    /// The same for names scripts stored, which come before the native member they replace.
    pub(super) fn patched_class_member(
        &self,
        doc: &Document,
        pairs: &[(String, ScriptValue)],
        prop: &str,
    ) -> Option<ScriptValue> {
        if prop == "constructor" {
            return None;
        }
        // The only object of its class keeps what scripts store on it with the class.
        let single = self.single_object_class(pairs).is_some();
        if !single && pairs.iter().any(|(name, _)| name == prop) {
            return None;
        }
        if host_object_tag(pairs) == Some("document") && !crate::dom_api::is_inert_document(pairs) {
            if let Some(own) = self.document_own_property(doc, prop) {
                return Some(own);
            }
        }
        if let Some((_, slot)) = CollectionSlot::of(pairs) {
            if let Some(own) = self.collection_property(slot, prop) {
                return Some(own);
            }
        }
        if host_object_tag(pairs) == Some("iterator") {
            if let Some(id) = host_usize_field(pairs, "__lumen_iter_id") {
                if let Some(own) = self.iterator_property(id, prop) {
                    return Some(own);
                }
            }
        }
        if host_object_tag(pairs) == Some("window") {
            if let Some(global) = self.replaced_global(prop) {
                return Some(global);
            }
        }
        self.host_class_member(pairs, prop)
    }

    /// The class of a host object that is the only one of its kind (`history`,
    /// `performance`). Such objects are held by value, so the class keeps their properties.
    pub(crate) fn single_object_class(&self, pairs: &[(String, ScriptValue)]) -> Option<usize> {
        matches!(
            host_object_tag(pairs),
            Some("history" | "location" | "performance" | "custom_elements" | "math" | "json")
        )
        .then(|| self.host_class(pairs))
        .flatten()
    }

    /// The global variable `name` when a script set it. Built-in functions are left to the
    /// native member of `window` with their name.
    fn replaced_global(&self, name: &str) -> Option<ScriptValue> {
        if crate::dom_api::is_protected_window_prop(name) {
            return None;
        }
        let value = self.scopes.first()?.get(name)?;
        let built_in = matches!(&value, ScriptValue::Function(id)
            if matches!(self.functions.get(*id), Some(CallableFn::Host(_))));
        (!built_in).then_some(value)
    }

    /// The interface (or upgraded custom element class) a node is an instance of.
    pub(super) fn node_class(&self, doc: &Document, node: NodeId) -> usize {
        if let Some(&class) = self.node_prototypes.get(&node) {
            class
        } else if let Some(state) = self.upgraded.get(&node) {
            state.class
        } else if doc.is_shadow_root(node) {
            self.shadow_root_interface
        } else if self.is_fragment(node) {
            self.host_fns.document_fragment
        } else {
            match doc.node(node).map(|n| &n.kind) {
                Some(NodeKind::Element(_)) => doc
                    .tag_name(node)
                    .and_then(|tag| {
                        if tag.bytes().any(|b| b.is_ascii_uppercase()) {
                            self.tag_interfaces
                                .get(tag.to_ascii_lowercase().as_str())
                                .copied()
                        } else {
                            self.tag_interfaces.get(tag).copied()
                        }
                    })
                    .unwrap_or(self.host_fns.html_element),
                Some(NodeKind::Text(_)) => {
                    self.text_interface.unwrap_or(self.host_fns.character_data)
                }
                Some(NodeKind::Comment(_)) => self
                    .comment_interface
                    .unwrap_or(self.host_fns.character_data),
                _ => self.host_fns.node,
            }
        }
    }

    /// `node instanceof fid`: walks the prototype chain of the node's class.
    pub(super) fn node_is_instance_of(&self, doc: &Document, node: NodeId, fid: usize) -> bool {
        let fid = self.prototype_owner(fid);
        if fid == self.host_fns.object
            || fid == self.host_fns.node
            || fid == self.host_fns.event_target
        {
            return true;
        }
        let mut class = Some(self.node_class(doc, node));
        for _ in 0..=self.limits.max_script_call_depth {
            let Some(current) = class else {
                return false;
            };
            if current == fid {
                return true;
            }
            class = self
                .fn_prototype_parents
                .get(&current)
                .copied()
                .or_else(|| self.function_parent(current));
        }
        false
    }

    /// Gives a node another prototype (`node.__proto__ = proto`, `Object.setPrototypeOf`).
    /// `proto` is a function's prototype object; `null` restores the node's own interface.
    pub(crate) fn set_node_prototype(
        &mut self,
        node: NodeId,
        proto: &ScriptValue,
    ) -> Result<(), LumenError> {
        match proto {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                if let Some(class) = host_usize_field(pairs, "__lumen_fn_id") {
                    self.alloc_heap(16)?;
                    self.node_prototypes.insert(node, class);
                }
            }
            ScriptValue::ObjectRef(obj_id) => {
                if let Some(class) = self
                    .fn_prototype_objects
                    .iter()
                    .find(|&(_, &oid)| oid == *obj_id)
                    .map(|(&fid, _)| fid)
                {
                    self.alloc_heap(16)?;
                    self.node_prototypes.insert(node, class);
                }
            }
            ScriptValue::Null => {
                self.node_prototypes.remove(&node);
            }
            _ => {}
        }
        Ok(())
    }

    /// `Object.getPrototypeOf(value)` and `value.__proto__`.
    /// Whether `proto` is linked as a data prototype (see `object_prototypes`) rather than
    /// mapped to the function whose prototype object it is.
    pub(super) fn is_data_prototype(&self, proto: &ScriptValue) -> bool {
        match proto {
            ScriptValue::ObjectRef(obj_id) => {
                !self.fn_prototype_objects.values().any(|oid| oid == obj_id)
            }
            ScriptValue::Array(_) => true,
            ScriptValue::Object(pairs) => matches!(host_object_tag(pairs), None | Some("proxy")),
            _ => false,
        }
    }

    /// Finds `prop` along the data-prototype chain of plain object `id`. Returns the object
    /// that holds it and the value.
    pub(crate) fn linked_prototype_property(
        &self,
        doc: &Document,
        id: usize,
        prop: &str,
    ) -> Result<Option<(ScriptValue, ScriptValue)>, LumenError> {
        let mut current = self.object_prototypes.get(&id).cloned();
        // The chain cannot be cyclic (`setPrototypeOf` refuses), but bound the walk anyway.
        for _ in 0..64 {
            let Some(holder) = current.take() else {
                break;
            };
            match &holder {
                ScriptValue::ObjectRef(pid) => {
                    if let Some((_, value)) = self
                        .plain_objects
                        .get(*pid)
                        .and_then(|pairs| pairs.find_entry(prop))
                    {
                        let value = value.clone();
                        return Ok(Some((holder, value)));
                    }
                    if let Some(value) = self
                        .object_class(&holder)
                        .and_then(|class| self.fn_prototype_raw_property(class, prop))
                    {
                        return Ok(Some((holder, value)));
                    }
                    current = self.object_prototypes.get(pid).cloned();
                }
                ScriptValue::Array(items) if prop.parse::<usize>().is_ok() => {
                    let element = prop
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| items.items().get(index).cloned())
                        .filter(|value| !value.is_array_hole());
                    return Ok(element.map(|value| (holder.clone(), value)));
                }
                _ => {
                    let value = self.get_member_value(doc, &holder, prop)?;
                    if matches!(value, ScriptValue::Undefined) {
                        return Ok(None);
                    }
                    return Ok(Some((holder, value)));
                }
            }
        }
        Ok(None)
    }

    /// Whether `key` is inherited by object `value`: from its class prototype or along its
    /// data-prototype chain.
    pub(super) fn inherited_key_exists(&self, value: &ScriptValue, key: &str) -> bool {
        let mut current = Some(value.clone());
        for _ in 0..64 {
            let Some(object) = current.take() else {
                return false;
            };
            if self
                .object_class(&object)
                .and_then(|class| self.fn_prototype_raw_property(class, key))
                .is_some()
            {
                return true;
            }
            let ScriptValue::ObjectRef(id) = object else {
                return false;
            };
            match self.object_prototypes.get(&id) {
                Some(link @ ScriptValue::ObjectRef(pid)) => {
                    if self
                        .plain_objects
                        .get(*pid)
                        .is_some_and(|pairs| pairs.position_of(key).is_some())
                    {
                        return true;
                    }
                    current = Some(link.clone());
                }
                Some(ScriptValue::Array(items)) => {
                    return key == "length"
                        || array_has_key(&items.items(), key)
                        || items.named_property(key).is_some()
                        || self.native_array_method(key).is_some();
                }
                Some(ScriptValue::Object(pairs)) => {
                    return pairs.iter().any(|(k, _)| k == key);
                }
                _ => return false,
            }
        }
        false
    }

    /// Whether `proto` (a data object) is on the data-prototype chain of `value`.
    pub(super) fn data_prototype_chain_contains(
        &self,
        value: &ScriptValue,
        proto: &ScriptValue,
    ) -> bool {
        let mut current = match value {
            ScriptValue::ObjectRef(id) => self.object_prototypes.get(id),
            _ => None,
        };
        for _ in 0..64 {
            let Some(link) = current else {
                return false;
            };
            let same = match (link, proto) {
                (ScriptValue::ObjectRef(a), ScriptValue::ObjectRef(b)) => a == b,
                (ScriptValue::Array(a), ScriptValue::Array(b)) => a.same_array(b),
                _ => false,
            };
            if same {
                return true;
            }
            current = match link {
                ScriptValue::ObjectRef(id) => self.object_prototypes.get(id),
                _ => None,
            };
        }
        false
    }

    pub(super) fn prototype_of(&self, doc: &Document, value: &ScriptValue) -> ScriptValue {
        if let ScriptValue::ObjectRef(id) = value {
            if let Some(proto) = self.object_prototypes.get(id) {
                return proto.clone();
            }
        }
        match Some(value) {
            Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("fn_prototype") => {
                let fn_id = host_usize_field(pairs, "__lumen_fn_id");
                if fn_id == Some(self.host_fns.object) {
                    ScriptValue::Null
                } else {
                    let parent = fn_id.and_then(|id| self.prototype_parent(id));
                    parent
                        .and_then(|id| self.linked_prototypes.get(&id).cloned())
                        .unwrap_or_else(|| {
                            make_fn_prototype_object(parent.unwrap_or(self.host_fns.object))
                        })
                }
            }
            Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some("instance") => {
                host_usize_field(pairs, "__lumen_instance_id")
                    .and_then(|id| self.instances.get(id))
                    .map_or_else(
                        || make_fn_prototype_object(self.host_fns.object),
                        |inst| self.table_prototype_value(inst.class_fn_id),
                    )
            }
            Some(ScriptValue::Binary(value)) => self.binary_prototype(value),
            Some(ScriptValue::Array(array)) => self.fn_prototype_value(self.array_class(array)),
            Some(ScriptValue::Element(node)) => {
                self.fn_prototype_value(self.node_class(doc, *node))
            }
            Some(ScriptValue::Function(id)) => {
                if let Some(proto) = self.function_proto_objects.get(id) {
                    return proto.clone();
                }
                self.function_parent(*id).map_or_else(
                    || {
                        let proto_fn = match self.functions.get(*id) {
                            Some(CallableFn::User { node, .. })
                                if node.is_async && node.is_generator =>
                            {
                                self.host_fns.async_generator_function
                            }
                            Some(CallableFn::User { node, .. }) if node.is_async => {
                                self.host_fns.async_function
                            }
                            Some(CallableFn::User { node, .. }) if node.is_generator => {
                                self.host_fns.generator_function
                            }
                            _ => self.host_fns.function,
                        };
                        make_fn_prototype_object(proto_fn)
                    },
                    ScriptValue::Function,
                )
            }
            Some(obj @ (ScriptValue::ObjectRef(_) | ScriptValue::Object(_))) => {
                let parent = self.object_properties(obj).and_then(|pairs| {
                    host_usize_field(pairs, "__lumen_proto_fn_id").or_else(|| {
                        (!matches!(host_object_tag(pairs), Some("math" | "json")))
                            .then(|| self.host_class(pairs))
                            .flatten()
                    })
                });
                self.fn_prototype_value(parent.unwrap_or(self.host_fns.object))
            }
            _ => ScriptValue::Null,
        }
    }

    /// `Object.setPrototypeOf(target, proto)` and `target.__proto__ = proto`. `proto` is a
    /// function's prototype object (or a function, for constructors); `null` restores the
    /// default. Returns `false` when the target cannot take another prototype here.
    pub(crate) fn set_object_prototype(
        &mut self,
        target: &ScriptValue,
        proto: &ScriptValue,
    ) -> Result<bool, LumenError> {
        let proto_class = match proto {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                host_usize_field(pairs, "__lumen_fn_id")
            }
            ScriptValue::ObjectRef(obj_id) => self
                .fn_prototype_objects
                .iter()
                .find(|&(_, &oid)| oid == *obj_id)
                .map(|(&fid, _)| fid),
            ScriptValue::Null => None,
            ScriptValue::Function(_) if matches!(target, ScriptValue::Function(_)) => None,
            other => self.object_class(other),
        };
        match target {
            ScriptValue::Element(node) => {
                self.set_node_prototype(*node, proto)?;
            }
            ScriptValue::Binary(value) => self.set_binary_prototype(value, proto)?,
            ScriptValue::Function(child) => match proto {
                ScriptValue::Function(parent) if parent != child => {
                    self.alloc_heap(16)?;
                    self.function_proto_objects.remove(child);
                    self.function_parents.insert(*child, *parent);
                }
                ScriptValue::ObjectRef(_) | ScriptValue::Object(_) => {
                    self.alloc_heap(24)?;
                    self.function_parents.remove(child);
                    self.function_proto_objects.insert(*child, proto.clone());
                }
                ScriptValue::Null => {
                    self.function_parents.remove(child);
                    self.function_proto_objects.remove(child);
                }
                _ => return Ok(false),
            },
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                let Some(owner) = host_usize_field(pairs, "__lumen_fn_id") else {
                    return Ok(false);
                };
                match proto_class {
                    Some(parent) if parent != owner => {
                        self.alloc_heap(16)?;
                        self.fn_prototype_parents.insert(owner, parent);
                    }
                    Some(_) => return Ok(false),
                    None => {
                        self.fn_prototype_parents.remove(&owner);
                    }
                }
            }
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("instance") => {
                let (Some(id), Some(class)) =
                    (host_usize_field(pairs, "__lumen_instance_id"), proto_class)
                else {
                    return Ok(false);
                };
                let Some(instance) = self.instances.get_mut(id) else {
                    return Ok(false);
                };
                instance.class_fn_id = class;
            }
            ScriptValue::ObjectRef(id) => {
                if self.is_data_prototype(proto) {
                    if self.data_prototype_chain_contains(proto, target) || proto == target {
                        return Ok(false);
                    }
                    self.alloc_heap(16)?;
                    self.object_prototypes.insert(*id, proto.clone());
                } else {
                    self.object_prototypes.remove(id);
                }
                let class = proto_class.unwrap_or(self.host_fns.object);
                self.set_plain_property(
                    *id,
                    "__lumen_proto_fn_id",
                    ScriptValue::Number(class as f64),
                )?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The function whose prototype object is the `[[Prototype]]` of a script object: its
    /// class for an instance, or the prototype it was created with (`Object.create`,
    /// `Object.setPrototypeOf`). A function's prototype object answers with its parent.
    pub(super) fn object_class(&self, obj: &ScriptValue) -> Option<usize> {
        let id_field = |name: &str| match self.stored_property(obj, name) {
            Some(ScriptValue::Number(id)) if *id >= 0.0 && id.is_finite() => Some(*id as usize),
            _ => None,
        };
        if let Some(proto) = id_field("__lumen_proto_fn_id") {
            return Some(proto);
        }
        if let ScriptValue::Object(pairs) = obj {
            if host_object_tag(pairs) == Some("fn_prototype") {
                return self.prototype_parent(id_field("__lumen_fn_id")?);
            }
        }
        id_field("__lumen_instance_id")
            .and_then(|id| self.instances.get(id))
            .map(|inst| inst.class_fn_id)
    }

    /// The function whose prototype object is the parent of `id`'s prototype object.
    pub(super) fn prototype_parent(&self, id: usize) -> Option<usize> {
        if id == self.host_fns.object {
            return None;
        }
        self.fn_prototype_parents
            .get(&id)
            .copied()
            .or_else(|| self.function_parent(id))
            .filter(|&parent| parent != id)
    }

    /// Whether `fid.prototype` is on the prototype chain that starts at `class.prototype`.
    pub(super) fn class_chain_contains(&self, class: usize, fid: usize) -> bool {
        let mut current = Some(class);
        for _ in 0..=self.limits.max_script_call_depth {
            let Some(id) = current else {
                return false;
            };
            if id == fid {
                return true;
            }
            current = self.prototype_parent(id);
        }
        false
    }

    pub(super) fn function_parent(&self, id: usize) -> Option<usize> {
        self.function_parents
            .get(&id)
            .copied()
            .or_else(|| match self.functions.get(id) {
                Some(CallableFn::Class(def)) => def.super_class,
                _ => None,
            })
    }

    /// A static member of a function, own or inherited through `function_parent`.
    pub(super) fn static_member(&self, id: usize, key: &str) -> Option<StaticMember> {
        let mut cur = id;
        for _ in 0..=self.limits.max_script_call_depth {
            if let Some(&(getter, _, _)) = self.function_getters.get(&cur).and_then(|g| g.get(key))
            {
                return Some(StaticMember::Getter(getter));
            }
            if let Some(value) = self.function_property(cur, key) {
                return Some(StaticMember::Value(value.clone()));
            }
            if let Some(value) = self.inherited_native_static(cur, key) {
                return Some(StaticMember::Value(value));
            }
            cur = self.function_parent(cur).filter(|&parent| parent != cur)?;
        }
        None
    }

    /// A static method classes inherit from the built-in constructor `id` (`class List extends
    /// Array {}`, `List.from`). The prelude keeps the ones that make instances of the class
    /// they are called on in `__lib_statics`.
    fn inherited_native_static(&self, id: usize, key: &str) -> Option<ScriptValue> {
        if !matches!(self.functions.get(id), Some(CallableFn::Host(_))) {
            return None;
        }
        if let Some(ScriptValue::ObjectRef(statics)) = self.function_property(id, "__lib_statics") {
            let members = self.plain_objects.get(*statics)?;
            if let Some((_, value)) = members.find_entry(key) {
                return Some(value.clone());
            }
        }
        if id == self.host_fns.string {
            return match key {
                "fromCharCode" => Some(ScriptValue::Function(self.host_fns.string_from_char_code)),
                "fromCodePoint" => {
                    Some(ScriptValue::Function(self.host_fns.string_from_code_point))
                }
                _ => None,
            };
        }
        let natives = if id == self.host_fns.array {
            &self.array_static_methods
        } else if id == self.host_fns.promise {
            &self.promise_statics
        } else if id == self.host_fns.date {
            &self.date_statics
        } else if id == self.host_fns.number {
            &self.number_methods
        } else if id == self.host_fns.object {
            &self.object_methods
        } else if id == self.host_fns.symbol {
            &self.symbol_statics
        } else {
            return None;
        };
        natives.get(key).copied().map(ScriptValue::Function)
    }

    /// The static setter that a write of `key` on function `id` runs: its own or one inherited
    /// through `function_parent`, unless a data property or getter comes first.
    pub(super) fn static_setter(&self, id: usize, key: &str) -> Option<usize> {
        let mut cur = id;
        for _ in 0..=self.limits.max_script_call_depth {
            if let Some(&setter) = self.function_setters.get(&cur).and_then(|s| s.get(key)) {
                return Some(setter);
            }
            let has_getter = self
                .function_getters
                .get(&cur)
                .is_some_and(|getters| getters.contains_key(key));
            if has_getter || self.function_property(cur, key).is_some() {
                return None;
            }
            cur = self.function_parent(cur).filter(|&parent| parent != cur)?;
        }
        None
    }

    /// The `name` of a function: host functions and classes by their name, script functions
    /// by the name they were declared or defined with.
    /// `Function.prototype.toString`. Built-ins say `[native code]`, which pages test to tell
    /// them from their own functions; Lumen keeps no source text for a script's functions.
    pub(crate) fn function_text(&self, id: usize) -> String {
        let name = self.function_name(id);
        match self.functions.get(id) {
            Some(CallableFn::User { origin, .. }) if origin.script == prelude::PRELUDE_SCRIPT => {
                format!("function {name}() {{ [native code] }}")
            }
            Some(CallableFn::User { node, .. }) => {
                if let Some(text) = node
                    .source_slice
                    .as_deref()
                    .and_then(crate::ast::SourceSlice::as_str)
                {
                    return text.to_owned();
                }
                let params: Vec<&str> = node
                    .params
                    .iter()
                    .map(crate::JsStr::as_str)
                    .filter(|param| !param.contains("__lumen_"))
                    .collect();
                let params = params.join(", ");
                let prefix = if node.is_async { "async " } else { "" };
                if node.is_arrow {
                    format!("{prefix}({params}) => {{ }}")
                } else {
                    let star = if node.is_generator { "*" } else { "" };
                    format!("{prefix}function{star} {name}({params}) {{ }}")
                }
            }
            Some(CallableFn::Class(_)) => format!("class {name} {{ }}"),
            _ => format!("function {name}() {{ [native code] }}"),
        }
    }

    /// `ToString` with the context a function's text needs.
    pub(crate) fn coerce_string(&self, value: &ScriptValue) -> String {
        match value {
            ScriptValue::Function(id) => self.function_text(*id),
            ScriptValue::String(text) if crate::symbols::is_symbol(text) => {
                crate::symbols::display(text)
            }
            ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => self
                .regexp_text(value)
                .unwrap_or_else(|| value.to_js_string()),
            other => other.to_js_string(),
        }
    }

    /// `fn.length`: the parameters before the first with a default, less the bound ones.
    pub(super) fn function_length(&self, mut id: usize) -> usize {
        let mut bound = 0usize;
        for _ in 0..64 {
            match self.functions.get(id) {
                Some(CallableFn::User { node, .. }) => {
                    return (node.length as usize).saturating_sub(bound)
                }
                Some(CallableFn::Class(ClassDef {
                    constructor: Some(constructor),
                    ..
                })) => id = *constructor,
                Some(CallableFn::Bound {
                    target, bound_args, ..
                }) => {
                    bound = bound.saturating_add(bound_args.len());
                    id = *target;
                }
                Some(CallableFn::Host(_)) if id == self.host_fns.function => return 1,
                Some(CallableFn::Host(builtin)) => {
                    return native_names::builtin_length(*builtin).saturating_sub(bound)
                }
                _ => return 0,
            }
        }
        0
    }

    pub(super) fn function_name(&self, id: usize) -> String {
        if let Some(name) = self.host_fn_names.get(&id) {
            return (*name).to_string();
        }
        match self.functions.get(id) {
            Some(CallableFn::Class(def)) => def.name.clone(),
            Some(CallableFn::Bound { target, .. }) => {
                format!("bound {}", self.function_name(*target))
            }
            Some(CallableFn::User { node, .. }) => node.name.clone(),
            Some(CallableFn::Host(builtin)) => native_names::builtin_name(*builtin).to_owned(),
            _ => String::new(),
        }
    }

    pub(super) fn function_property(&self, id: usize, key: &str) -> Option<&ScriptValue> {
        self.function_properties
            .get(&id)
            .and_then(|pairs| pairs.iter().find(|(name, _)| name == key))
            .map(|(_, value)| value)
    }

    /// Links `F.prototype = value` as a value when the tables of `F` cannot hold it: see
    /// `linked_prototypes`. Returns whether the tables must stay as they are, for the
    /// instances that `F` already made.
    fn link_prototype(&mut self, id: usize, value: &ScriptValue) -> Result<bool, LumenError> {
        self.linked_prototypes.remove(&id);
        if !matches!(self.functions.get(id), Some(CallableFn::User { .. })) {
            return Ok(false);
        }
        let made_instances = self.constructed.contains(&id);
        let link = match value {
            ScriptValue::Object(pairs) => {
                matches!(host_object_tag(pairs), Some("instance" | "proxy"))
            }
            ScriptValue::ObjectRef(object) => {
                made_instances && self.fn_prototype_objects.get(&id) != Some(object)
            }
            ScriptValue::Array(_) => true,
            _ => false,
        };
        if link {
            self.alloc_heap(32)?;
            self.linked_prototypes.insert(id, value.clone());
        }
        Ok(link && (made_instances || self.proxy_id(value).is_some()))
    }

    /// The object `new F` starts with when the prototype of `F` is linked as a value.
    pub(super) fn linked_instance(
        &mut self,
        fn_id: usize,
    ) -> Result<Option<ScriptValue>, EvalAbort> {
        match self.linked_prototypes.get(&fn_id).cloned() {
            Some(proto) => self.create_with_prototype(&proto).map(Some),
            None => Ok(None),
        }
    }

    /// Whether the function `fid` itself is on the `[[Prototype]]` chain of `value`, as a
    /// base class is for the classes that extend it.
    pub(super) fn function_on_prototype_chain(
        &self,
        doc: &Document,
        value: &ScriptValue,
        fid: usize,
    ) -> bool {
        let mut current = value.clone();
        // `setPrototypeOf` on functions may make a cycle: bound the walk.
        for _ in 0..=self.limits.max_script_call_depth {
            let next = match self.proxy_target_handler(&current) {
                Some((target, _)) => self.prototype_of(doc, &target),
                None => self.prototype_of(doc, &current),
            };
            current = match next {
                ScriptValue::Null => return false,
                ScriptValue::Function(id) if id == fid => return true,
                ScriptValue::Object(ref pairs)
                    if host_object_tag(pairs) == Some("fn_prototype") =>
                {
                    host_usize_field(pairs, "__lumen_fn_id")
                        .map_or_else(|| next.clone(), |owner| self.table_prototype_value(owner))
                }
                other => other,
            };
        }
        false
    }

    /// Whether `fid.prototype` is on the prototype chain of `value`, link by link.
    pub(super) fn prototype_chain_has(
        &self,
        doc: &Document,
        value: &ScriptValue,
        fid: usize,
    ) -> bool {
        if !matches!(value, ScriptValue::Object(_) | ScriptValue::ObjectRef(_)) {
            return false;
        }
        // The prototype object of a function has two forms: its tag, and the object a script
        // assigned.
        let canonical = |proto: ScriptValue| match &proto {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("fn_prototype") => {
                host_usize_field(pairs, "__lumen_fn_id")
                    .map_or(proto.clone(), |owner| self.table_prototype_value(owner))
            }
            _ => proto,
        };
        let wanted = canonical(self.fn_prototype_value(fid));
        let mut current = value.clone();
        for _ in 0..64 {
            current = canonical(self.prototype_of(doc, &current));
            if matches!(current, ScriptValue::Null) {
                return false;
            }
            if strict_eq(&current, &wanted) {
                return true;
            }
        }
        false
    }

    pub(super) fn set_function_property(
        &mut self,
        id: usize,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if key == "prototype" && self.has_prototype_property(id) {
            if self.link_prototype(id, &value)? {
                return Ok(());
            }
            if let ScriptValue::ObjectRef(obj_id) = value {
                let parent_fn_id = self
                    .plain_objects
                    .get(obj_id)
                    .and_then(|pairs| host_usize_field(pairs, "__lumen_proto_fn_id"));
                self.fn_prototype_aliases.remove(&id);
                if let Some(parent_id) = parent_fn_id {
                    if parent_id != id {
                        self.fn_prototype_parents.insert(id, parent_id);
                    }
                } else {
                    self.fn_prototype_parents.remove(&id);
                }
                self.fn_prototypes.remove(&id);
                self.prototype_enumerability.remove(&id);
                self.fn_prototype_objects.insert(id, obj_id);
                if matches!(self.functions.get(id), Some(CallableFn::Host(_))) {
                    self.native_prototype_owners.insert(obj_id, id);
                }
                return Ok(());
            }
            self.fn_prototype_objects.remove(&id);
            let extracted = self.object_properties(&value).map(|pairs| {
                let parent_fn_id = host_usize_field(pairs, "__lumen_proto_fn_id").or_else(|| {
                    if matches!(value, ScriptValue::Object(_))
                        && host_object_tag(pairs) == Some("fn_prototype")
                    {
                        host_usize_field(pairs, "__lumen_fn_id")
                    } else if matches!(value, ScriptValue::Object(_))
                        && host_object_tag(pairs) == Some("instance")
                    {
                        host_usize_field(pairs, "__lumen_instance_id")
                            .and_then(|inst_id| self.instances.get(inst_id))
                            .map(|inst| inst.class_fn_id)
                    } else {
                        None
                    }
                });
                let properties = if matches!(value, ScriptValue::Object(_))
                    && host_object_tag(pairs) == Some("fn_prototype")
                {
                    host_usize_field(pairs, "__lumen_fn_id")
                        .and_then(|source| self.fn_prototypes.get(&source))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    pairs
                        .iter()
                        .filter(|(k, _)| k != "__lumen_proto_fn_id")
                        .cloned()
                        .collect()
                };
                (parent_fn_id, properties)
            });
            let shared = match &value {
                ScriptValue::Object(pairs)
                    if pairs.len() == 2 && host_object_tag(pairs) == Some("fn_prototype") =>
                {
                    host_usize_field(pairs, "__lumen_fn_id")
                        .map(|source| self.prototype_owner(source))
                        .filter(|&source| source != id && self.host_fn_names.contains_key(&source))
                }
                _ => None,
            };
            if let Some(source) = shared {
                self.fn_prototype_aliases.insert(id, source);
                return Ok(());
            }
            self.fn_prototype_aliases.remove(&id);
            if let Some((parent_fn_id, properties)) = extracted {
                if let Some(parent_id) = parent_fn_id {
                    if parent_id != id {
                        self.fn_prototype_parents.insert(id, parent_id);
                    }
                } else {
                    self.fn_prototype_parents.remove(&id);
                }
                self.alloc_heap(properties.len().saturating_mul(24))?;
                self.fn_prototypes.insert(id, properties);
                self.prototype_enumerability.remove(&id);
            }
            return Ok(());
        }
        self.charge_large_string(&value)?;
        self.alloc_heap(
            key.len()
                .saturating_add(estimate_value_bytes(&value))
                .saturating_add(24),
        )?;
        let entries = self.function_properties.entry(id).or_default();
        if let Some((_, slot)) = entries.iter_mut().find(|(name, _)| name == key) {
            *slot = value;
        } else {
            entries.push((key.to_owned(), value));
        }
        Ok(())
    }

    /// The function whose prototype object `fn_id.prototype` is: itself, or the function
    /// whose prototype was assigned to it.
    pub(crate) fn prototype_owner(&self, fn_id: usize) -> usize {
        let mut owner = fn_id;
        for _ in 0..8 {
            match self.fn_prototype_aliases.get(&owner) {
                Some(&next) if next != owner => owner = next,
                _ => break,
            }
        }
        owner
    }

    /// Whether function `fn_id` has a built-in `prototype` property. Arrows, methods, async
    /// functions and bound functions have none; generators keep theirs. Native functions are
    /// left as they are.
    pub(super) fn has_prototype_property(&self, fn_id: usize) -> bool {
        match self.functions.get(fn_id) {
            Some(CallableFn::User { node, .. }) => {
                node.is_generator || !(node.is_arrow || node.is_method || node.is_async)
            }
            Some(CallableFn::Bound { .. }) => false,
            _ => true,
        }
    }

    pub(crate) fn fn_prototype_value(&self, fn_id: usize) -> ScriptValue {
        match self.linked_prototypes.get(&fn_id) {
            Some(linked) => linked.clone(),
            None => self.table_prototype_value(fn_id),
        }
    }

    /// The prototype of the instances that keep `fn_id` as their class.
    fn table_prototype_value(&self, fn_id: usize) -> ScriptValue {
        let owner = self.prototype_owner(fn_id);
        if let Some(&obj_id) = self.fn_prototype_objects.get(&owner) {
            ScriptValue::ObjectRef(obj_id)
        } else {
            make_fn_prototype_object(owner)
        }
    }

    pub(crate) fn fn_prototype_raw_property(
        &self,
        fn_id: usize,
        prop: &str,
    ) -> Option<ScriptValue> {
        self.raw_class_property(fn_id, prop, 0)
    }

    /// `nested` counts the objects between functions that led here, which bounds the recursion.
    fn raw_class_property(&self, fn_id: usize, prop: &str, nested: usize) -> Option<ScriptValue> {
        let mut cur = self.prototype_owner(fn_id);
        for step in 0..=self.limits.max_script_call_depth {
            // `Base.prototype = new Root()`, then `class Sub extends Base`: the methods added
            // to `Base.prototype` are on that object. Instances that keep `Base` itself as
            // their class were made before the assignment and use the tables below.
            if step > 0 && nested < 64 {
                if let Some(link) = self.linked_prototypes.get(&cur) {
                    return self.raw_property_through(link, prop, nested + 1);
                }
            }
            if let Some(&obj_id) = self.fn_prototype_objects.get(&cur) {
                if let Some(val) = self
                    .plain_objects
                    .get(obj_id)
                    .and_then(|entries| entries.find_entry(prop).map(|(_, v)| v.clone()))
                {
                    return Some(val);
                }
                // `Sub.prototype = Object.create(object)`: the chain goes on through the object.
                if let Some(link) = self.object_prototypes.get(&obj_id) {
                    return self.raw_property_through(link, prop, nested + 1);
                }
            }
            if let Some(val) = self.fn_prototypes.get(&cur).and_then(|entries| {
                entries
                    .iter()
                    .find(|(k, _)| crate::text_eq::same_key(k, prop))
                    .map(|(_, v)| v.clone())
            }) {
                return Some(val);
            }
            let class = match self.functions.get(cur) {
                Some(CallableFn::Class(class)) => Some(class),
                _ => None,
            };
            if let Some((_, method)) =
                class.and_then(|class| class.methods.iter().find(|(name, _)| name == prop))
            {
                return Some(ScriptValue::Function(*method));
            }
            let Some(parent) = self
                .fn_prototype_parents
                .get(&cur)
                .copied()
                .or_else(|| class.and_then(|class| class.super_class))
            else {
                break;
            };
            if parent == cur {
                break;
            }
            cur = parent;
        }
        None
    }

    /// `prop` as script data on `start` or on an object of its prototype chain.
    fn raw_property_through(
        &self,
        start: &ScriptValue,
        prop: &str,
        nested: usize,
    ) -> Option<ScriptValue> {
        let mut current = start;
        for _ in 0..64 {
            let own = match current {
                ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("instance") => {
                    host_usize_field(pairs, "__lumen_instance_id")
                        .and_then(|id| self.instances.get(id))
                        .map(|instance| instance.fields.as_slice())
                }
                ScriptValue::ObjectRef(id) => self
                    .plain_objects
                    .get(*id)
                    .map(|properties| properties.as_slice()),
                ScriptValue::Object(pairs) => Some(pairs.as_slice()),
                _ => None,
            };
            if let Some((_, value)) =
                own.and_then(|pairs| pairs.iter().find(|(name, _)| name == prop))
            {
                return Some(value.clone());
            }
            let link = match current {
                ScriptValue::ObjectRef(id) => self.object_prototypes.get(id),
                _ => None,
            };
            let Some(next) = link else {
                return self
                    .object_class(current)
                    .filter(|_| nested < 64)
                    .and_then(|class| self.raw_class_property(class, prop, nested));
            };
            current = next;
        }
        None
    }

    /// Whether `prototype` of function `fn_id` has `key` as its own property: one the page
    /// stored there, `constructor`, or a native method of a DOM interface (so feature checks
    /// like `Element.prototype.hasOwnProperty("matches")` see the built-in method).
    pub(super) fn prototype_has_own(&self, fn_id: usize, key: &str) -> bool {
        if key == "constructor"
            || self
                .fn_prototypes
                .get(&fn_id)
                .is_some_and(|props| props.iter().any(|(name, _)| name == key))
            || self
                .fn_prototype_objects
                .get(&fn_id)
                .is_some_and(|&obj_id| {
                    self.plain_objects
                        .get(obj_id)
                        .is_some_and(|props| props.position_of(key).is_some())
                })
        {
            return true;
        }
        if !matches!(self.functions.get(fn_id), Some(CallableFn::Host(_))) {
            return false;
        }
        let method = if fn_id == self.host_fns.event_target {
            match key {
                "addEventListener" | "removeEventListener" | "dispatchEvent" => {
                    self.native_element_method(key)
                }
                _ => None,
            }
        } else {
            Some(self.fn_prototype_property(fn_id, key))
        };
        matches!(method, Some(ScriptValue::Function(id))
            if matches!(self.functions.get(id), Some(CallableFn::Host(_))))
    }

    /// `super.prop` in a class that extends `parent`: a member of `parent.prototype` as it is
    /// now, also when a script replaced it with another object.
    pub(super) fn super_member(&self, parent: usize, prop: &str) -> ScriptValue {
        if let Some(link) = self.linked_prototypes.get(&parent) {
            if let Some(value) = self.raw_property_through(link, prop, 1) {
                return value;
            }
            if let Some(value) = self
                .object_class(link)
                .and_then(|class| self.native_class_member(class, prop))
            {
                return value;
            }
        }
        self.fn_prototype_property(parent, prop)
    }

    pub(crate) fn fn_prototype_property(&self, fn_id: usize, prop: &str) -> ScriptValue {
        if let Some(val) = self.fn_prototype_raw_property(fn_id, prop) {
            return val;
        }
        if prop == "constructor" {
            return ScriptValue::Function(fn_id);
        }
        // Methods declared in a class body (`C.prototype.m`, also read to be copied or wrapped).
        if matches!(self.functions.get(fn_id), Some(CallableFn::Class(_))) {
            if let Some(method) = self.find_class_method(fn_id, prop) {
                return ScriptValue::Function(method);
            }
        }
        // Native methods of the built-in constructor a class descends from
        // (`super.getAttribute` in a subclass of a custom element base class).
        if matches!(
            self.functions.get(fn_id),
            Some(CallableFn::Class(_) | CallableFn::User { .. })
        ) && !self.prototype_ends_early(fn_id)
        {
            let owner = self.prototype_owner(fn_id);
            if let Some(value) = self.native_class_member(owner, prop) {
                return value;
            }
        }
        if fn_id == self.host_fns.array {
            if let Some(native) = self.native_array_method(prop) {
                return native;
            }
        }
        if let Some(native) = self.binary_class_method(fn_id, prop) {
            return native;
        }
        if fn_id == self.host_fns.string {
            if let Some(native) = self
                .string_methods
                .get(prop)
                .copied()
                .map(ScriptValue::Function)
            {
                return native;
            }
        }
        if fn_id == self.host_fns.date {
            if let Some(id) = self.date_getters.get(prop) {
                return ScriptValue::Function(*id);
            }
        }
        if (fn_id == self.host_fns.promise && matches!(prop, "then" | "catch" | "finally"))
            || (fn_id == self.host_fns.number
                && matches!(
                    prop,
                    "toFixed"
                        | "toPrecision"
                        | "toExponential"
                        | "toLocaleString"
                        | "toString"
                        | "valueOf"
                ))
        {
            if let Some(&id) = self.this_methods.get(prop) {
                return ScriptValue::Function(id);
            }
        }
        if let Some(kind) = self.collection_constructor(fn_id) {
            if let Some(native) = self.collection_method(prop, kind) {
                return native;
            }
        }
        if let Some(native) = self.host_class_method(fn_id, prop) {
            return native;
        }
        if fn_id == self.host_fns.regexp {
            if let Some(native) = self
                .regexp_methods
                .get(prop)
                .copied()
                .map(ScriptValue::Function)
            {
                return native;
            }
        }
        if fn_id == self.host_fns.event_target
            && matches!(
                prop,
                "addEventListener" | "removeEventListener" | "dispatchEvent"
            )
        {
            if let Some(native) = self.native_element_method(prop) {
                return native;
            }
        }
        if fn_id == self.host_fns.function {
            if let Some(native) = self
                .function_methods
                .get(prop)
                .copied()
                .map(ScriptValue::Function)
            {
                return native;
            }
        }
        if [
            self.host_fns.node,
            self.host_fns.element,
            self.host_fns.html_element,
            self.host_fns.document,
            self.host_fns.document_fragment,
            self.host_fns.character_data,
        ]
        .contains(&fn_id)
            || self.node_interfaces.contains(&fn_id)
        {
            if let Some(native) = self.interface_native_method(fn_id, prop) {
                return native;
            }
            // Only element interfaces have every listed method on their prototype.
            if fn_id == self.host_fns.element {
                self.note_unsupported_prototype_member("Element", prop);
            } else if fn_id == self.host_fns.html_element {
                self.note_unsupported_prototype_member("HTMLElement", prop);
            }
        }
        match prop {
            "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
            _ => self.object_prototype_member(prop),
        }
    }

    pub(crate) fn set_fn_prototype_property(
        &mut self,
        fn_id: usize,
        prop: String,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&val)?;
        self.alloc_heap(prop.len().saturating_add(estimate_value_bytes(&val)))?;
        let fn_id = self.prototype_owner(fn_id);
        if let Some(&obj_id) = self.fn_prototype_objects.get(&fn_id) {
            if let Some(entries) = self.plain_objects.get_mut(obj_id) {
                let replaced = if let Some((_, slot)) = entries.entry_mut(&prop) {
                    Some(std::mem::replace(slot, val))
                } else {
                    entries.push_entry((prop.clone(), val));
                    None
                };
                if let Some(old) = replaced {
                    self.release_heap(prop.len().saturating_add(estimate_value_bytes(&old)));
                }
                return Ok(());
            }
        }
        let entries = self.fn_prototypes.entry(fn_id).or_default();
        let replaced = if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| k == &prop) {
            Some(std::mem::replace(slot, val))
        } else {
            entries.push((prop.clone(), val));
            None
        };
        if let Some(old) = replaced {
            self.release_heap(prop.len().saturating_add(estimate_value_bytes(&old)));
            self.release_replaced_large_string(&old);
        }
        Ok(())
    }

    pub(crate) fn set_instance_field(
        &mut self,
        inst_id: usize,
        prop: &str,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&val)?;
        self.alloc_heap(prop.len().saturating_add(estimate_value_bytes(&val)))?;
        let mut replaced = None;
        if let Some(inst) = self.instances.get_mut(inst_id) {
            if let Some((_, slot)) = inst
                .fields
                .iter_mut()
                .find(|(k, _)| crate::text_eq::same_key(k, prop))
            {
                replaced = Some(std::mem::replace(slot, val));
            } else {
                inst.fields.push((prop.to_string(), val));
            }
        }
        if let Some(old) = replaced {
            self.release_heap(prop.len().saturating_add(estimate_value_bytes(&old)));
            self.release_replaced_large_string(&old);
        }
        Ok(())
    }

    pub(super) fn find_class_method(&self, mut class_fn_id: usize, method: &str) -> Option<usize> {
        for _ in 0..=self.limits.max_script_call_depth {
            // What scripts assigned on a prototype replaces the method its class body declared.
            if let Some(ScriptValue::Function(fid)) =
                self.fn_prototype_raw_property(class_fn_id, method)
            {
                return Some(fid);
            }
            let Some(CallableFn::Class(def)) = self.functions.get(class_fn_id) else {
                return None;
            };
            if let Some((_, fn_id)) = def.methods.iter().find(|(name, _)| name == method) {
                return Some(*fn_id);
            }
            let super_id = def.super_class?;
            class_fn_id = super_id;
        }
        None
    }

    /// The built-in `Object.prototype` methods other than `toString`.
    pub(crate) fn object_prototype_member(&self, prop: &str) -> ScriptValue {
        if let Some(value) = self.fn_prototype_raw_property(self.host_fns.object, prop) {
            return value;
        }
        let id = match prop {
            "hasOwnProperty" => self.host_fns.obj_has_own_property,
            "propertyIsEnumerable" => self.host_fns.obj_property_is_enumerable,
            "isPrototypeOf" => self.host_fns.obj_is_prototype_of,
            "valueOf" => self.host_fns.obj_value_of,
            "toLocaleString" => self.host_fns.obj_to_locale_string,
            _ => return ScriptValue::Undefined,
        };
        ScriptValue::Function(id)
    }

    pub(super) fn inherited_function_member(&self, prop: &str) -> ScriptValue {
        if let Some(value) = self
            .fn_prototype_raw_property(self.host_fns.function, prop)
            .or_else(|| self.fn_prototype_raw_property(self.host_fns.object, prop))
        {
            return value;
        }
        match prop {
            "toString" => ScriptValue::Function(self.host_fns.obj_to_string),
            "constructor" => ScriptValue::Function(self.host_fns.function),
            _ => self.object_prototype_member(prop),
        }
    }

    /// A method a page installed on `String.prototype` or `Number.prototype`, for a
    /// string or number receiver: `String.prototype.supplant = function () { ... }`.
    pub(super) fn primitive_prototype_method(
        &self,
        receiver: &ScriptValue,
        prop: &str,
    ) -> Option<ScriptValue> {
        let owner = match receiver {
            ScriptValue::String(_) => self.host_fns.string,
            ScriptValue::Number(_) => self.host_fns.number,
            _ => return None,
        };
        if !self.fn_prototypes.contains_key(&owner)
            && !self.fn_prototype_objects.contains_key(&owner)
        {
            return None;
        }
        self.fn_prototype_raw_property(owner, prop)
            .filter(|value| matches!(value, ScriptValue::Function(_)))
    }
}
