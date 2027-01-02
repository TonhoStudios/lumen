//! Scripts' view of [`Binary`]: the constructors, properties and methods of `ArrayBuffer`,
//! typed arrays and `DataView`.

use super::*;
use crate::binary::{Binary, BinaryKind, ElementKind};

mod search;

/// Where a view keeps a prototype set with `Object.setPrototypeOf` (subclasses written as
/// functions, such as the `Buffer` of bundled Node libraries).
const PROTOTYPE_KEY: &str = "__lumen_prototype";

const BUFFER_METHODS: &[&str] = &["slice", "resize", "transfer", "transferToFixedLength"];

/// Methods of every typed array. The rest of their behavior comes from `Array.prototype`.
const VIEW_METHODS: &[&str] = &[
    "at",
    "copyWithin",
    "entries",
    "every",
    "fill",
    "filter",
    "find",
    "findIndex",
    "findLast",
    "findLastIndex",
    "forEach",
    "includes",
    "indexOf",
    "join",
    "keys",
    "lastIndexOf",
    "map",
    "reduce",
    "reduceRight",
    "reverse",
    "set",
    "slice",
    "some",
    "sort",
    "subarray",
    "toLocaleString",
    "toReversed",
    "toSorted",
    "toString",
    "values",
    "with",
];

const DATA_VIEW_METHODS: &[&str] = &[
    "getBigInt64",
    "getBigUint64",
    "getFloat32",
    "getFloat64",
    "getInt16",
    "getInt32",
    "getInt8",
    "getUint16",
    "getUint32",
    "getUint8",
    "setBigInt64",
    "setBigUint64",
    "setFloat32",
    "setFloat64",
    "setInt16",
    "setInt32",
    "setInt8",
    "setUint16",
    "setUint32",
    "setUint8",
];

type MethodResult = Result<(ScriptValue, Option<ScriptValue>), EvalAbort>;

/// The constructors and native methods, as registered functions.
#[derive(Debug, Clone)]
pub(super) struct BinaryClasses {
    /// The abstract parent of the typed array constructors (`%TypedArray%`).
    base: usize,
    is_view: usize,
    constructors: HashMap<BinaryKind, usize>,
    methods: NameTable,
}

impl BinaryClasses {
    pub(super) fn register(reg_host: &mut impl FnMut(HostBuiltin) -> usize) -> Self {
        let constructors = ElementKind::ALL
            .into_iter()
            .map(BinaryKind::View)
            .chain([BinaryKind::Buffer, BinaryKind::DataView])
            .map(|kind| (kind, reg_host(HostBuiltin::Binary(kind))))
            .collect();
        let mut methods = NameTable::default();
        for &name in BUFFER_METHODS
            .iter()
            .chain(VIEW_METHODS)
            .chain(DATA_VIEW_METHODS)
        {
            methods
                .entry(name)
                .or_insert_with(|| reg_host(HostBuiltin::BinaryMethod(name)));
        }
        Self {
            base: reg_host(HostBuiltin::TypedArrayBase),
            is_view: reg_host(HostBuiltin::IsBinaryView),
            constructors,
            methods,
        }
    }

    /// The constructors by the global name they have.
    pub(super) fn globals(&self) -> impl Iterator<Item = (&'static str, usize)> + '_ {
        self.constructors
            .iter()
            .map(|(kind, &id)| (kind.class_name(), id))
    }

    /// The name of every constructor, the one without a global included.
    pub(super) fn names(&self) -> impl Iterator<Item = (usize, &'static str)> + '_ {
        self.globals()
            .map(|(name, id)| (id, name))
            .chain([(self.base, "TypedArray")])
    }

    /// Each typed array constructor with its parent.
    pub(super) fn parents(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.constructors
            .iter()
            .filter(|(kind, _)| matches!(kind, BinaryKind::View(_)))
            .map(|(_, &id)| (id, self.base))
    }
}

fn range_error(ctx: &ScriptContext, message: String) -> EvalAbort {
    ctx.guarded_error("SCRIPT_RANGE_ERROR", "SCRIPT_RANGE_IN_TRY", message)
}

fn type_error(ctx: &ScriptContext, message: String) -> EvalAbort {
    ctx.guarded_error("SCRIPT_TYPE_ERROR", "SCRIPT_TYPE_IN_TRY", message)
}

/// A position or length argument: a whole number from 0 (`ToIndex`).
fn to_index(value: Option<&ScriptValue>) -> Option<usize> {
    let number = match value {
        None | Some(ScriptValue::Undefined) => 0.0,
        Some(value) => value.to_number(),
    };
    let whole = if number.is_nan() { 0.0 } else { number.trunc() };
    (0.0..=9_007_199_254_740_991.0)
        .contains(&whole)
        .then_some(whole as usize)
}

/// The range `slice` and `subarray` select from `len` elements.
fn bounds(args: &[ScriptValue], len: usize) -> (usize, usize) {
    let at = |index: usize, default: usize| match args.get(index) {
        None | Some(ScriptValue::Undefined) => default,
        Some(value) => resolve_slice_index(value.to_number() as isize, len as isize),
    };
    let (start, end) = (at(0, 0), at(1, len));
    (start, end.max(start))
}

/// Ascending order of two elements, with NaN last.
fn element_order(a: &ScriptValue, b: &ScriptValue) -> std::cmp::Ordering {
    bigints::compare(a, b).unwrap_or_else(|| {
        let (a, b) = (a.to_number(), b.to_number());
        a.is_nan()
            .cmp(&b.is_nan())
            .then(a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal))
    })
}

impl ScriptContext {
    /// `new ArrayBuffer(length)`, `new Uint8Array(source, offset, length)`,
    /// `new DataView(buffer, offset, length)`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn construct_binary(
        &mut self,
        doc: &mut Document,
        kind: BinaryKind,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let first = args.first();
        let first = first.map(|value| self.native_base(value).unwrap_or_else(|| value.clone()));
        let element = match kind {
            BinaryKind::Buffer => {
                let length = self.allocation(first.as_ref(), 1)?;
                return Ok(self.charged(Binary::buffer(vec![0; length])));
            }
            BinaryKind::DataView => None,
            BinaryKind::View(element) => Some(element),
        };
        match (element, first) {
            (_, Some(ScriptValue::Binary(buffer))) if buffer.kind() == BinaryKind::Buffer => {
                let size = element.map_or(1, ElementKind::size);
                let available = buffer.byte_len();
                let invalid = |what: &str| {
                    range_error(
                        self,
                        format!(
                            "invalid {what} for a {} over {available} bytes {}",
                            kind.class_name(),
                            self.describe_origin()
                        ),
                    )
                };
                let offset = to_index(args.get(1))
                    .filter(|offset| offset % size == 0 && *offset <= available)
                    .ok_or_else(|| invalid("offset"))?;
                let room = available - offset;
                let length = match args.get(2) {
                    None | Some(ScriptValue::Undefined) if room % size == 0 => room / size,
                    None | Some(ScriptValue::Undefined) => return Err(invalid("buffer length")),
                    length => to_index(length)
                        .filter(|length| length.checked_mul(size).is_some_and(|all| all <= room))
                        .ok_or_else(|| invalid("length"))?,
                };
                self.alloc_heap(64)?;
                Ok(ScriptValue::Binary(Binary::view(
                    &buffer, kind, offset, length,
                )))
            }
            (None, _) => Err(type_error(
                self,
                format!(
                    "First argument to DataView constructor must be an ArrayBuffer {}",
                    self.describe_origin()
                ),
            )),
            (Some(element), Some(ScriptValue::Binary(source))) => {
                if source
                    .element_kind()
                    .is_some_and(|from| from.is_bigint() != element.is_bigint())
                {
                    return Err(self.mixed_element_types());
                }
                let values = source.values();
                self.typed_array(element, &values)
            }
            (
                Some(element),
                Some(
                    source @ (ScriptValue::Array(_)
                    | ScriptValue::Object(_)
                    | ScriptValue::ObjectRef(_)),
                ),
            ) => {
                let values = if matches!(source, ScriptValue::Array(_))
                    || self.has_property(doc, &source, "@@iterator")
                {
                    self.iterable_values(doc, &source, fuel, depth, event)?
                } else {
                    self.array_like_items(doc, &source, fuel, depth)?
                };
                self.typed_array(element, &values)
            }
            (Some(element), length) => {
                let length = self.allocation(length.as_ref(), element.size())?;
                Ok(self.charged(Binary::typed(element, vec![0; length])))
            }
        }
    }

    /// The bytes `length` elements take, charged to the script heap.
    fn allocation(
        &mut self,
        length: Option<&ScriptValue>,
        size: usize,
    ) -> Result<usize, EvalAbort> {
        let bytes = to_index(length)
            .and_then(|length| length.checked_mul(size))
            .ok_or_else(|| {
                range_error(
                    self,
                    format!(
                        "Invalid typed array length: {} {}",
                        length.map_or_else(String::new, ScriptValue::to_js_string),
                        self.describe_origin()
                    ),
                )
            })?;
        if bytes > self.limits.max_script_heap_bytes {
            return Err(range_error(
                self,
                format!(
                    "Array buffer allocation failed: {bytes} bytes {}",
                    self.describe_origin()
                ),
            ));
        }
        self.alloc_heap(bytes.saturating_add(64))?;
        Ok(bytes)
    }

    /// A new buffer or view whose bytes were charged to the script heap.
    pub(super) fn charged(&self, value: Binary) -> ScriptValue {
        value.release_to(&self.heap_released);
        ScriptValue::Binary(value)
    }

    fn mixed_element_types(&self) -> EvalAbort {
        type_error(
            self,
            format!(
                "Cannot mix BigInt and other types, use explicit conversions {}",
                self.describe_origin()
            ),
        )
    }

    fn typed_array(
        &mut self,
        kind: ElementKind,
        values: &[ScriptValue],
    ) -> Result<ScriptValue, EvalAbort> {
        self.check_elements(kind, values)?;
        self.alloc_heap(values.len().saturating_mul(kind.size()).saturating_add(64))?;
        Ok(self.charged(Binary::from_values(kind, values)))
    }

    /// Numbers do not convert to the elements of BigInt arrays, nor BigInts to the others.
    fn check_elements(&self, kind: ElementKind, values: &[ScriptValue]) -> Result<(), EvalAbort> {
        let fits =
            |value: &ScriptValue| matches!(value, ScriptValue::BigInt(_)) == kind.is_bigint();
        if values.iter().all(fits) {
            Ok(())
        } else {
            Err(self.mixed_element_types())
        }
    }

    /// A `Uint8Array` with `bytes`, charged to the script heap.
    pub(super) fn uint8_array(&mut self, bytes: Vec<u8>) -> Result<ScriptValue, LumenError> {
        self.alloc_heap(bytes.len().saturating_add(64))?;
        Ok(self.charged(Binary::uint8_array(bytes)))
    }

    /// The constructor `value` is an instance of.
    pub(super) fn binary_class(&self, value: &Binary) -> usize {
        self.binary_classes
            .constructors
            .get(&value.kind())
            .copied()
            .unwrap_or(self.host_fns.object)
    }

    /// The native method that instances of constructor `class` have by `name`.
    pub(super) fn binary_class_method(&self, class: usize, name: &str) -> Option<ScriptValue> {
        let Some(CallableFn::Host(builtin)) = self.functions.get(class) else {
            return None;
        };
        let names = match builtin {
            HostBuiltin::Binary(BinaryKind::Buffer) => BUFFER_METHODS,
            HostBuiltin::Binary(BinaryKind::DataView) => DATA_VIEW_METHODS,
            HostBuiltin::Binary(BinaryKind::View(_)) | HostBuiltin::TypedArrayBase => VIEW_METHODS,
            _ => return None,
        };
        names
            .contains(&name)
            .then(|| self.binary_classes.methods.get(name).copied())
            .flatten()
            .map(ScriptValue::Function)
    }

    /// The native methods on the prototype of a constructor of this module. Typed arrays
    /// inherit theirs from `%TypedArray%`.
    pub(super) fn binary_prototype_names(&self, class: usize) -> Vec<String> {
        let names = match self.functions.get(class) {
            Some(CallableFn::Host(HostBuiltin::Binary(BinaryKind::Buffer))) => BUFFER_METHODS,
            Some(CallableFn::Host(HostBuiltin::Binary(BinaryKind::DataView))) => DATA_VIEW_METHODS,
            Some(CallableFn::Host(HostBuiltin::TypedArrayBase)) => VIEW_METHODS,
            _ => &[],
        };
        names.iter().map(|&name| name.to_owned()).collect()
    }

    /// `BYTES_PER_ELEMENT` of a typed array constructor and `ArrayBuffer.isView`.
    pub(super) fn binary_class_static(&self, class: usize, name: &str) -> Option<ScriptValue> {
        match self.functions.get(class) {
            Some(CallableFn::Host(HostBuiltin::Binary(BinaryKind::View(kind))))
                if name == "BYTES_PER_ELEMENT" =>
            {
                Some(ScriptValue::Number(kind.size() as f64))
            }
            Some(CallableFn::Host(HostBuiltin::Binary(BinaryKind::Buffer))) if name == "isView" => {
                Some(ScriptValue::Function(self.binary_classes.is_view))
            }
            _ => None,
        }
    }

    /// A property of a buffer or view.
    pub(super) fn binary_member(
        &self,
        doc: &Document,
        value: &Binary,
        name: &str,
    ) -> Result<ScriptValue, LumenError> {
        if value.element_kind().is_some() {
            if let Some(index) = property_ops::array_index(name) {
                return Ok(value.get(index).unwrap_or(ScriptValue::Undefined));
            }
        }
        let number = |count: usize| Ok(ScriptValue::Number(count as f64));
        if let Some(own) = value.named().named_property(name) {
            return Ok(own);
        }
        match (name, value.kind()) {
            ("byteLength", _) => return number(value.byte_len()),
            ("length", BinaryKind::View(_)) => return number(value.len()),
            ("buffer", BinaryKind::View(_) | BinaryKind::DataView) => {
                return Ok(ScriptValue::Binary(value.owner()));
            }
            ("byteOffset", BinaryKind::View(_) | BinaryKind::DataView) => {
                return number(value.offset());
            }
            ("maxByteLength", BinaryKind::Buffer) => return number(value.byte_len()),
            ("resizable" | "detached", BinaryKind::Buffer) => return Ok(ScriptValue::Bool(false)),
            ("@@toStringTag", kind) => {
                return Ok(ScriptValue::String(kind.class_name().to_owned().into()));
            }
            _ => {}
        }
        if let Some(prototype) = value.named().named_property(PROTOTYPE_KEY) {
            let inherited = self.get_member_value(doc, &prototype, name)?;
            if !matches!(inherited, ScriptValue::Undefined) {
                return Ok(inherited);
            }
        }
        let class = self.binary_class(value);
        let parent =
            matches!(value.kind(), BinaryKind::View(_)).then_some(self.binary_classes.base);
        for class in std::iter::once(class).chain(parent) {
            if let Some(patched) = self.fn_prototype_raw_property(class, name) {
                return Ok(patched);
            }
        }
        if let Some(native) = self
            .binary_class_method(class, name)
            .or_else(|| self.binary_class_static(class, name))
        {
            return Ok(native);
        }
        Ok(match (name, value.kind()) {
            ("@@iterator", BinaryKind::View(_)) => {
                ScriptValue::Function(self.host_fns.make_iterator)
            }
            ("constructor", _) => ScriptValue::Function(class),
            ("toString", _) => ScriptValue::Function(self.host_fns.obj_to_string),
            _ => self.object_prototype_member(name),
        })
    }

    /// `view[key] = value` and properties added to the object.
    pub(super) fn set_binary_member(
        &mut self,
        target: &Binary,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), EvalAbort> {
        if let Some(kind) = target.element_kind() {
            if let Some(index) = property_ops::array_index(key) {
                self.check_elements(kind, std::slice::from_ref(&value))?;
                target.set(index, &value);
                return Ok(());
            }
            // Other numeric keys (`-1`, `1.5`) are ignored and never become properties.
            if key
                .parse::<f64>()
                .is_ok_and(|number| crate::numconv::number_to_string(number) == key)
            {
                return Ok(());
            }
        }
        if matches!(key, "length" | "byteLength" | "byteOffset" | "buffer") {
            return Ok(());
        }
        self.set_array_named_property(target.named(), key, value)?;
        Ok(())
    }

    pub(super) fn set_binary_prototype(
        &mut self,
        target: &Binary,
        prototype: &ScriptValue,
    ) -> Result<(), LumenError> {
        self.set_array_named_property(target.named(), PROTOTYPE_KEY, prototype.clone())
    }

    pub(super) fn binary_prototype(&self, value: &Binary) -> ScriptValue {
        value
            .named()
            .named_property(PROTOTYPE_KEY)
            .unwrap_or_else(|| self.fn_prototype_value(self.binary_class(value)))
    }

    /// The constructor whose prototype the buffer or view has.
    pub(super) fn binary_prototype_class(&self, value: &Binary) -> usize {
        match value.named().named_property(PROTOTYPE_KEY) {
            Some(ScriptValue::Object(pairs)) => host_usize_field(&pairs, "__lumen_fn_id"),
            Some(ScriptValue::ObjectRef(object)) => self
                .fn_prototype_objects
                .iter()
                .find(|&(_, &held)| held == object)
                .map(|(&class, _)| class),
            _ => None,
        }
        .unwrap_or_else(|| self.binary_class(value))
    }

    /// The own property names of a buffer or view.
    pub(super) fn binary_keys(value: &Binary) -> Vec<String> {
        (0..value.len())
            .map(|index| index.to_string())
            .chain(
                value
                    .named()
                    .named_keys()
                    .into_iter()
                    .filter(|key| !crate::object::is_hidden_key(key)),
            )
            .collect()
    }

    pub(super) fn binary_has_own(value: &Binary, key: &str) -> bool {
        property_ops::array_index(key).is_some_and(|index| index < value.len())
            || value.named().named_property(key).is_some()
    }

    /// `view.method(...)`: a script's own method or the native one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn binary_receiver_method(
        &mut self,
        doc: &mut Document,
        value: Binary,
        method: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> MethodResult {
        let receiver = ScriptValue::Binary(value.clone());
        let member = self.read_script_property(
            doc,
            &receiver,
            &ReceiverKey::Named(method),
            fuel,
            depth,
            None,
        )?;
        let ScriptValue::Function(id) = member else {
            return Err(self.method_type_error(format!(
                "{} has no method '{}'",
                value.kind().class_name(),
                truncate_chars(method, 64)
            )));
        };
        if let Some(CallableFn::Host(HostBuiltin::BinaryMethod(name))) = self.functions.get(id) {
            let name = *name;
            let result = self.call_binary_method(doc, &value, name, args, fuel, depth, event)?;
            return Ok((result, None));
        }
        let result = self.call_fn_with_this(doc, id, args, Some(receiver), fuel, depth, event)?;
        Ok((result, None))
    }

    /// A native method called on `this`, which may be an instance of a class that extends one
    /// of the constructors.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_binary_native(
        &mut self,
        doc: &mut Document,
        this: &ScriptValue,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let target = match this {
            ScriptValue::Binary(value) => Some(value.clone()),
            other => match self.native_base(other) {
                Some(ScriptValue::Binary(value)) => Some(value),
                _ => None,
            },
        };
        let allowed = target.filter(|value| {
            let class = self.binary_class(value);
            self.binary_class_method(class, name).is_some()
        });
        let Some(target) = allowed else {
            return Err(type_error(
                self,
                format!(
                    "'{name}' called on an object that is not a matching buffer or typed array {}",
                    self.describe_origin()
                ),
            ));
        };
        self.call_binary_method(doc, &target, name, args, fuel, depth, event)
    }

    #[allow(clippy::too_many_arguments)]
    fn call_binary_method(
        &mut self,
        doc: &mut Document,
        target: &Binary,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        match target.kind() {
            BinaryKind::Buffer => self.buffer_method(target, name, &args),
            BinaryKind::DataView => self.data_view_method(target, name, &args),
            BinaryKind::View(kind) => {
                self.typed_array_method(doc, target, kind, name, args, fuel, depth, event)
            }
        }
    }

    /// Copy just the selected range. Resolve arguments before locking the
    /// backing store, and charge the result before allocating it.
    fn binary_slice(
        &mut self,
        target: &Binary,
        args: &[ScriptValue],
        size: usize,
    ) -> Result<Vec<u8>, EvalAbort> {
        let len = target.byte_len();
        let (start, end) = bounds(args, len / size);
        let storage = target.storage();
        let bytes = target
            .offset()
            .checked_add(len)
            .and_then(|limit| storage.get(target.offset()..limit))
            .and_then(|view| view.get(start * size..end * size))
            .ok_or_else(|| type_error(self, "Slice is outside its buffer".into()))?;
        self.alloc_heap(bytes.len().saturating_add(64))?;
        Ok(bytes.to_vec())
    }

    fn buffer_method(
        &mut self,
        target: &Binary,
        name: &str,
        args: &[ScriptValue],
    ) -> Result<ScriptValue, EvalAbort> {
        let bytes = if name == "slice" {
            let bytes = self.binary_slice(target, args, 1)?;
            return Ok(self.charged(Binary::buffer(bytes)));
        } else {
            let length = match args.first() {
                None | Some(ScriptValue::Undefined) => target.byte_len(),
                Some(length) => to_index(Some(length)).ok_or_else(|| {
                    range_error(
                        self,
                        format!("invalid ArrayBuffer length {}", self.describe_origin()),
                    )
                })?,
            };
            self.alloc_heap(length.saturating_sub(target.byte_len()))?;
            if name == "resize" {
                target.storage().resize(length, 0);
                return Ok(ScriptValue::Undefined);
            }
            // `transfer` leaves the original without bytes.
            let mut bytes = std::mem::take(&mut *target.storage());
            bytes.resize(length, 0);
            bytes
        };
        self.alloc_heap(bytes.len().saturating_add(64))?;
        Ok(self.charged(Binary::buffer(bytes)))
    }

    fn data_view_method(
        &mut self,
        target: &Binary,
        name: &str,
        args: &[ScriptValue],
    ) -> Result<ScriptValue, EvalAbort> {
        let (writes, kind) = match name.split_at(3) {
            ("get", kind) => (false, ElementKind::from_accessor(kind)),
            (_, kind) => (true, ElementKind::from_accessor(kind)),
        };
        let kind = kind.unwrap_or(ElementKind::Uint8);
        let little_endian = args
            .get(1 + usize::from(writes))
            .is_some_and(ScriptValue::is_truthy);
        let at = to_index(args.first());
        let done = if writes {
            let value = args.get(1).cloned().unwrap_or(ScriptValue::Undefined);
            self.check_elements(kind, std::slice::from_ref(&value))?;
            at.is_some_and(|at| target.write_at(at, kind, &value, little_endian))
                .then_some(ScriptValue::Undefined)
        } else {
            at.and_then(|at| target.read_at(at, kind, little_endian))
        };
        done.ok_or_else(|| {
            range_error(
                self,
                format!(
                    "Offset is outside the bounds of the DataView {}",
                    self.describe_origin()
                ),
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn typed_array_method(
        &mut self,
        doc: &mut Document,
        target: &Binary,
        kind: ElementKind,
        name: &str,
        args: Vec<ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        match name {
            "includes" | "indexOf" | "lastIndexOf" => {
                return self.search_view(doc, target, kind, name, &args, fuel, depth, event);
            }
            "reduce" | "reduceRight" => {
                return self.reduce_indexed(
                    doc,
                    name,
                    ScriptValue::Binary(target.clone()),
                    &args,
                    fuel,
                    depth,
                    event,
                );
            }
            "set" => {
                self.set_from(doc, target, kind, &args, fuel, depth, event)?;
                return Ok(ScriptValue::Undefined);
            }
            "subarray" => {
                let (start, end) = bounds(&args, target.len());
                self.alloc_heap(64)?;
                return Ok(ScriptValue::Binary(Binary::view(
                    &target.owner(),
                    target.kind(),
                    target.offset() + start * kind.size(),
                    end - start,
                )));
            }
            "slice" => {
                let bytes = self.binary_slice(target, &args, kind.size())?;
                return Ok(self.charged(Binary::typed(kind, bytes)));
            }
            "fill" => {
                let value = args.first().cloned().unwrap_or(ScriptValue::Undefined);
                self.check_elements(kind, std::slice::from_ref(&value))?;
                let (start, end) = bounds(&args[1.min(args.len())..], target.len());
                let bytes = kind.encode(&value)[..kind.size()].repeat(end - start);
                target.write_bytes(start * kind.size(), &bytes);
                return Ok(ScriptValue::Binary(target.clone()));
            }
            "sort" | "toSorted" if !matches!(args.first(), Some(ScriptValue::Function(_))) => {
                let mut values = target.values();
                values.sort_by(element_order);
                if name == "toSorted" {
                    return self.typed_array(kind, &values);
                }
                self.write_elements(target, &values);
                return Ok(ScriptValue::Binary(target.clone()));
            }
            _ => {}
        }
        // Everything else does what the method of an array with the same elements does.
        let elements = JsArray::from(target.values());
        self.charge_array_bytes(&elements.items())?;
        let (result, _) =
            self.call_array_method(doc, elements.clone(), name, args, fuel, depth, event)?;
        match (name, &result) {
            ("reverse" | "sort" | "copyWithin", _) => {
                self.write_elements(target, &elements.snapshot());
                Ok(ScriptValue::Binary(target.clone()))
            }
            (
                "map" | "filter" | "toReversed" | "toSorted" | "with",
                ScriptValue::Array(changed),
            ) => {
                let changed = changed.snapshot();
                self.typed_array(kind, &changed)
            }
            _ => Ok(result),
        }
    }

    fn write_elements(&self, target: &Binary, values: &[ScriptValue]) {
        if let Some(kind) = target.element_kind() {
            let bytes: Vec<u8> = values
                .iter()
                .flat_map(|value| kind.encode(value).into_iter().take(kind.size()))
                .collect();
            target.write_bytes(0, &bytes);
        }
    }

    /// `view.set(source, offset)`.
    #[allow(clippy::too_many_arguments)]
    fn set_from(
        &mut self,
        doc: &mut Document,
        target: &Binary,
        kind: ElementKind,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
        event: Option<&mut EventRuntimeState>,
    ) -> Result<(), EvalAbort> {
        let source = args.first().cloned().unwrap_or(ScriptValue::Undefined);
        let source = self.native_base(&source).unwrap_or(source);
        let bytes = match &source {
            ScriptValue::Binary(source) if source.element_kind() == Some(kind) => source.to_bytes(),
            _ => {
                let values = match &source {
                    ScriptValue::Binary(source) => source.values(),
                    ScriptValue::Array(_) => {
                        self.iterable_values(doc, &source, fuel, depth, event)?
                    }
                    _ => self.array_like_items(doc, &source, fuel, depth)?,
                };
                self.check_elements(kind, &values)?;
                values
                    .iter()
                    .flat_map(|value| kind.encode(value).into_iter().take(kind.size()))
                    .collect()
            }
        };
        let start = to_index(args.get(1)).and_then(|offset| offset.checked_mul(kind.size()));
        match start.filter(|start| {
            start
                .checked_add(bytes.len())
                .is_some_and(|end| end <= target.byte_len())
        }) {
            Some(start) => {
                target.write_bytes(start, &bytes);
                Ok(())
            }
            None => Err(range_error(
                self,
                format!("offset is out of bounds {}", self.describe_origin()),
            )),
        }
    }

    /// `ArrayBuffer.isView(value)`.
    pub(super) fn is_binary_view(&self, value: &ScriptValue) -> bool {
        match value {
            ScriptValue::Binary(value) => value.kind() != BinaryKind::Buffer,
            other => matches!(self.native_base(other), Some(ScriptValue::Binary(value))
                if value.kind() != BinaryKind::Buffer),
        }
    }

    /// The bytes of a buffer or view argument (`BufferSource`).
    pub(super) fn bytes_of(&self, value: &ScriptValue) -> Option<Vec<u8>> {
        match value {
            ScriptValue::Binary(value) => Some(value.to_bytes()),
            other => match self.native_base(other) {
                Some(ScriptValue::Binary(value)) => Some(value.to_bytes()),
                _ => None,
            },
        }
    }
}
