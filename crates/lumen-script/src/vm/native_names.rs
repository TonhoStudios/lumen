//! Names of the members that built-in objects have natively. They are resolved on demand and
//! stored nowhere a listing would find them, yet polyfills copy built-ins by
//! `Object.getOwnPropertyNames` and look members up with `hasOwnProperty`.

use super::*;

/// The accessors of the DOM interface prototypes and whether each can be written.
pub(super) const NODE_ACCESSORS: &[(&str, bool)] = &[
    ("childNodes", false),
    ("firstChild", false),
    ("isConnected", false),
    ("lastChild", false),
    ("nextSibling", false),
    ("nodeName", false),
    ("nodeType", false),
    ("nodeValue", true),
    ("ownerDocument", false),
    ("parentElement", false),
    ("parentNode", false),
    ("previousSibling", false),
    ("textContent", true),
];
pub(super) const ELEMENT_ACCESSORS: &[(&str, bool)] = &[
    ("attributes", false),
    ("children", false),
    ("classList", false),
    ("className", true),
    ("clientHeight", false),
    ("clientWidth", false),
    ("firstElementChild", false),
    ("id", true),
    ("innerHTML", true),
    ("lastElementChild", false),
    ("nextElementSibling", false),
    ("outerHTML", true),
    ("previousElementSibling", false),
    ("scrollHeight", false),
    ("scrollLeft", true),
    ("scrollTop", true),
    ("scrollWidth", false),
    ("tagName", false),
];
pub(super) const HTML_ELEMENT_ACCESSORS: &[(&str, bool)] = &[
    ("dataset", false),
    ("hidden", true),
    ("innerText", true),
    ("offsetHeight", false),
    ("offsetLeft", false),
    ("offsetTop", false),
    ("offsetWidth", false),
    ("style", false),
    ("tabIndex", true),
];
pub(super) const CHARACTER_DATA_ACCESSORS: &[(&str, bool)] = &[("data", true), ("length", false)];
pub(super) const HISTORY_ACCESSORS: &[(&str, bool)] = &[("length", false), ("state", false)];
pub(super) const DOCUMENT_ACCESSORS: &[(&str, bool)] = &[
    ("activeElement", false),
    ("body", false),
    ("cookie", true),
    ("documentElement", false),
    ("head", false),
    ("readyState", false),
    ("title", true),
];

const OBJECT_PROTOTYPE_METHODS: &[&str] = &[
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];
const EVENT_TARGET_METHODS: &[&str] = &["addEventListener", "dispatchEvent", "removeEventListener"];
const NUMBER_CONSTANTS: &[&str] = &[
    "EPSILON",
    "MAX_SAFE_INTEGER",
    "MAX_VALUE",
    "MIN_SAFE_INTEGER",
    "MIN_VALUE",
    "NEGATIVE_INFINITY",
    "NaN",
    "POSITIVE_INFINITY",
];
const MATH_CONSTANTS: &[&str] = &[
    "E", "LN10", "LN2", "LOG10E", "LOG2E", "PI", "SQRT1_2", "SQRT2",
];
/// Window attributes that are not global variables.
const WINDOW_ATTRIBUTES: &[&str] = &[
    "closed",
    "devicePixelRatio",
    "frameElement",
    "frames",
    "innerHeight",
    "innerWidth",
    "isSecureContext",
    "opener",
    "origin",
    "outerHeight",
    "outerWidth",
    "screen",
    "screenLeft",
    "screenTop",
    "screenX",
    "screenY",
];
/// Lowercase globals that belong to the language: `for (key in window)` skips them.
const LANGUAGE_GLOBALS: &[&str] = &[
    "decodeURI",
    "decodeURIComponent",
    "encodeURI",
    "encodeURIComponent",
    "escape",
    "eval",
    "globalThis",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "undefined",
    "unescape",
];

/// The name of a native function that is not a constructor.
pub(super) fn builtin_name(builtin: HostBuiltin) -> &'static str {
    match builtin {
        HostBuiltin::MathMethod(name)
        | HostBuiltin::GlobalFn(name)
        | HostBuiltin::NodeMethod(name)
        | HostBuiltin::DomMethod(name)
        | HostBuiltin::DomGetter(name)
        | HostBuiltin::DomSetter(name)
        | HostBuiltin::RegistryMethod(name)
        | HostBuiltin::HistoryMethod(name)
        | HostBuiltin::StorageMethod(name)
        | HostBuiltin::ObjectStaticMethod(name)
        | HostBuiltin::ReflectMethod(name)
        | HostBuiltin::NumberStaticMethod(name)
        | HostBuiltin::DateStaticMethod(name)
        | HostBuiltin::ConsoleMethod(name)
        | HostBuiltin::SymbolStaticMethod(name)
        | HostBuiltin::ArrayStaticMethod(name)
        | HostBuiltin::ArrayMethod(name)
        | HostBuiltin::StringMethod(name)
        | HostBuiltin::StringStaticMethod(name)
        | HostBuiltin::CollectionMethod(name)
        | HostBuiltin::ThisMethod(name)
        | HostBuiltin::PromiseStaticMethod(name)
        | HostBuiltin::DateGetter(name)
        | HostBuiltin::RegExpMethod(name)
        | HostBuiltin::FunctionMethod(name)
        | HostBuiltin::BinaryMethod(name) => match name.strip_prefix("@@") {
            None => name,
            Some("iterator") => "[Symbol.iterator]",
            Some("match") => "[Symbol.match]",
            Some("matchAll") => "[Symbol.matchAll]",
            Some("replace") => "[Symbol.replace]",
            Some("search") => "[Symbol.search]",
            Some("split") => "[Symbol.split]",
            Some(_) => "",
        },
        HostBuiltin::SetTimeout => "setTimeout",
        HostBuiltin::SetInterval => "setInterval",
        HostBuiltin::ClearTimeout => "clearTimeout",
        HostBuiltin::QueueMicrotask => "queueMicrotask",
        HostBuiltin::RequestAnimationFrame => "requestAnimationFrame",
        HostBuiltin::CancelAnimationFrame => "cancelAnimationFrame",
        HostBuiltin::Fetch => "fetch",
        HostBuiltin::JsonParse => "parse",
        HostBuiltin::JsonStringify => "stringify",
        HostBuiltin::GetComputedStyle => "getComputedStyle",
        HostBuiltin::IsNaN => "isNaN",
        HostBuiltin::IsFinite => "isFinite",
        HostBuiltin::WindowListener(false) => "addEventListener",
        HostBuiltin::WindowListener(true) => "removeEventListener",
        HostBuiltin::WindowDispatchEvent => "dispatchEvent",
        HostBuiltin::PerformanceEntryToJson => "toJSON",
        HostBuiltin::CssSupports => "supports",
        HostBuiltin::UrlCanParse => "canParse",
        HostBuiltin::IsBinaryView => "isView",
        HostBuiltin::CryptoGetRandomValues => "getRandomValues",
        HostBuiltin::CryptoRandomUuid => "randomUUID",
        HostBuiltin::BooleanMethod(name) => name,
        HostBuiltin::ErrorToString | HostBuiltin::ObjToString => "toString",
        HostBuiltin::ObjHasOwnProperty => "hasOwnProperty",
        HostBuiltin::ObjPropertyIsEnumerable => "propertyIsEnumerable",
        HostBuiltin::ObjIsPrototypeOf => "isPrototypeOf",
        HostBuiltin::ObjValueOf => "valueOf",
        HostBuiltin::ObjToLocaleString => "toLocaleString",
        HostBuiltin::MakeIterator => "[Symbol.iterator]",
        HostBuiltin::IntlSupportedLocales => "supportedLocalesOf",
        _ => "",
    }
}

/// The number of parameters a native function declares (`fn.length`).
pub(super) fn builtin_length(builtin: HostBuiltin) -> usize {
    match builtin {
        HostBuiltin::Date => 7,
        HostBuiltin::RegExp | HostBuiltin::Proxy => 2,
        HostBuiltin::Object
        | HostBuiltin::Array
        | HostBuiltin::Promise
        | HostBuiltin::Error
        | HostBuiltin::NamedError(_)
        | HostBuiltin::Number
        | HostBuiltin::Url
        | HostBuiltin::Event
        | HostBuiltin::CustomEvent
        | HostBuiltin::MutationObserver
        | HostBuiltin::Request
        | HostBuiltin::Binary(BinaryKind::Buffer | BinaryKind::DataView)
        | HostBuiltin::BigInt => 1,
        HostBuiltin::Binary(BinaryKind::View(_)) => 3,
        HostBuiltin::CollectionMethod("set") => 2,
        HostBuiltin::ObjectStaticMethod("entries" | "values" | "keys") => 1,
        HostBuiltin::ReflectMethod("get" | "construct" | "has" | "deleteProperty") => 2,
        HostBuiltin::ReflectMethod("apply" | "defineProperty" | "set") => 3,
        HostBuiltin::SymbolStaticMethod(_) | HostBuiltin::DateStaticMethod("parse") => 1,
        HostBuiltin::DateStaticMethod("UTC") => 7,
        HostBuiltin::DomGetter(_) | HostBuiltin::ConsoleMethod(_) => 0,
        HostBuiltin::DomSetter(_) => 1,
        _ => match builtin_name(builtin) {
            "acos"
            | "acosh"
            | "asin"
            | "asinh"
            | "atan"
            | "atanh"
            | "cbrt"
            | "ceil"
            | "clz32"
            | "cos"
            | "cosh"
            | "exp"
            | "expm1"
            | "floor"
            | "fround"
            | "log"
            | "log10"
            | "log1p"
            | "log2"
            | "round"
            | "sign"
            | "sin"
            | "sinh"
            | "sqrt"
            | "tan"
            | "tanh"
            | "trunc"
            | "abs"
            | "push"
            | "unshift"
            | "concat"
            | "join"
            | "indexOf"
            | "lastIndexOf"
            | "includes"
            | "forEach"
            | "map"
            | "filter"
            | "some"
            | "every"
            | "find"
            | "findIndex"
            | "findLast"
            | "findLastIndex"
            | "reduce"
            | "reduceRight"
            | "sort"
            | "toSorted"
            | "fill"
            | "flatMap"
            | "at"
            | "from"
            | "isArray"
            | "String"
            | "Boolean"
            | "charAt"
            | "charCodeAt"
            | "codePointAt"
            | "startsWith"
            | "endsWith"
            | "match"
            | "matchAll"
            | "search"
            | "repeat"
            | "padStart"
            | "padEnd"
            | "anchor"
            | "fontcolor"
            | "fontsize"
            | "link"
            | "localeCompare"
            | "fromCharCode"
            | "fromCodePoint"
            | "keyFor"
            | "for"
            | "isNaN"
            | "isFinite"
            | "isInteger"
            | "isSafeInteger"
            | "parseFloat"
            | "toFixed"
            | "toPrecision"
            | "toExponential"
            | "toString"
            | "catch"
            | "finally"
            | "all"
            | "race"
            | "any"
            | "allSettled"
            | "resolve"
            | "reject"
            | "get"
            | "has"
            | "delete"
            | "add"
            | "call"
            | "bind"
            | "exec"
            | "test"
            | "freeze"
            | "seal"
            | "preventExtensions"
            | "isFrozen"
            | "isSealed"
            | "isExtensible"
            | "getPrototypeOf"
            | "getOwnPropertyNames"
            | "getOwnPropertyDescriptors"
            | "getOwnPropertySymbols"
            | "fromEntries"
            | "hasOwnProperty"
            | "propertyIsEnumerable"
            | "isPrototypeOf"
            | "encodeURI"
            | "encodeURIComponent"
            | "decodeURI"
            | "decodeURIComponent"
            | "escape"
            | "unescape"
            | "atob"
            | "btoa"
            | "setTimeout"
            | "setInterval"
            | "requestAnimationFrame"
            | "cancelAnimationFrame"
            | "queueMicrotask"
            | "fetch"
            | "getComputedStyle"
            | "appendChild"
            | "removeChild"
            | "contains"
            | "getAttribute"
            | "removeAttribute"
            | "hasAttribute"
            | "matches"
            | "closest"
            | "querySelector"
            | "querySelectorAll"
            | "getElementById"
            | "getElementsByTagName"
            | "getElementsByClassName"
            | "createElement"
            | "createTextNode"
            | "createComment"
            | "createEvent"
            | "dispatchEvent"
            | "isView"
            | "subarray" => 1,
            "atan2"
            | "hypot"
            | "imul"
            | "max"
            | "min"
            | "pow"
            | "slice"
            | "splice"
            | "split"
            | "substring"
            | "substr"
            | "replace"
            | "replaceAll"
            | "copyWithin"
            | "toSpliced"
            | "with"
            | "then"
            | "apply"
            | "assign"
            | "create"
            | "defineProperties"
            | "hasOwn"
            | "is"
            | "setPrototypeOf"
            | "getOwnPropertyDescriptor"
            | "parseInt"
            | "parse"
            | "setAttribute"
            | "insertBefore"
            | "replaceChild"
            | "addEventListener"
            | "removeEventListener"
            | "createElementNS"
            | "getAttributeNS"
            | "importNode"
            | "insertAdjacentHTML"
            | "insertAdjacentElement"
            | "insertAdjacentText" => 2,
            "pushState" | "replaceState" => 2,
            "defineProperty" | "stringify" | "setAttributeNS" => 3,
            _ => 0,
        },
    }
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

fn keys<V>(table: &HashMap<&'static str, V, crate::fast_hash::FastHashState>) -> Vec<String> {
    table.keys().map(|&name| name.to_owned()).collect()
}

impl ScriptContext {
    /// The native members `object` itself has, in alphabetical order. Empty for objects that
    /// keep all their properties as data.
    pub(super) fn native_own_names(&self, object: &ScriptValue) -> Vec<String> {
        let mut names = match object {
            ScriptValue::Function(id) => return self.native_function_names(*id),
            ScriptValue::ObjectRef(id) => match self.native_prototype_owner(*id) {
                Some(owner) => self.native_prototype_names(owner),
                None => return Vec::new(),
            },
            ScriptValue::Object(pairs) => match host_object_tag(pairs) {
                Some("window") => self.window_names(),
                Some("fn_prototype") => match host_usize_field(pairs, "__lumen_fn_id") {
                    Some(owner) => self.native_prototype_names(owner),
                    None => return Vec::new(),
                },
                Some("math") => {
                    let mut names = keys(&self.math_methods);
                    names.extend(owned(MATH_CONSTANTS));
                    names.extend(self.stored_names(pairs));
                    names
                }
                Some("json") => {
                    let mut names = owned(&["parse", "stringify"]);
                    names.extend(self.stored_names(pairs));
                    names
                }
                Some("reflect") => keys(&self.reflect_methods),
                Some("console") => keys(&self.console_methods),
                _ => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        names.sort_unstable();
        names.dedup();
        names
    }

    /// What scripts stored on an object that is the only one of its class.
    fn stored_names(&self, pairs: &[(String, ScriptValue)]) -> Vec<String> {
        self.single_object_class(pairs)
            .and_then(|class| self.fn_prototypes.get(&class))
            .map(|stored| stored.iter().map(|(name, _)| name.clone()).collect())
            .unwrap_or_default()
    }

    /// The built-in constructor whose prototype was replaced by the plain object `id`.
    fn native_prototype_owner(&self, id: usize) -> Option<usize> {
        self.native_prototype_owners
            .get(&id)
            .copied()
            .filter(|owner| self.fn_prototype_objects.get(owner) == Some(&id))
    }

    /// Whether `object` has the native member `key` itself.
    pub(super) fn has_native_own(&self, object: &ScriptValue, key: &str) -> bool {
        match object {
            ScriptValue::Object(pairs) if host_object_tag(pairs) == Some("window") => {
                !crate::object::is_hidden_key(key)
                    && (self.global_var(key).is_some() || WINDOW_ATTRIBUTES.contains(&key))
            }
            _ => self.native_own_names(object).iter().any(|name| name == key),
        }
    }

    /// Whether `method` is a static method the constructor `id` handles itself.
    pub(super) fn knows_static(&self, id: usize, method: &str) -> bool {
        let fns = &self.host_fns;
        let table = if id == fns.array {
            &self.array_static_methods
        } else if id == fns.object {
            &self.object_methods
        } else if id == fns.number {
            &self.number_methods
        } else if id == fns.date {
            &self.date_statics
        } else if id == fns.symbol {
            &self.symbol_statics
        } else if id == fns.promise {
            &self.promise_statics
        } else if id == fns.string {
            return matches!(method, "fromCharCode" | "fromCodePoint");
        } else {
            return false;
        };
        table.contains_key(method)
    }

    /// The global variables and window attributes.
    fn window_names(&self) -> Vec<String> {
        let mut names = owned(WINDOW_ATTRIBUTES);
        if let Some(globals) = self.scopes.first() {
            globals.for_each_binding(|name, _| {
                if name != "this" && !crate::object::is_hidden_key(name) {
                    names.push(name.to_owned());
                }
            });
        }
        names
    }

    /// Whether `for...in` and `Object.keys` list the window property `key`: what a page
    /// defined and the attributes and methods of `Window`, not the constructors and functions
    /// of the language.
    pub(super) fn is_enumerable_global(&self, key: &str) -> bool {
        if !self.built_in_globals.contains(key) {
            return true;
        }
        key.starts_with(|c: char| c.is_ascii_lowercase()) && !LANGUAGE_GLOBALS.contains(&key)
    }

    /// Remembers which globals exist before any script of the page runs.
    pub(super) fn note_built_in_globals(&mut self) {
        self.built_in_globals = Arc::new(self.window_names().into_iter().collect());
    }

    /// `length`, `name`, `prototype` and the native statics of a constructor.
    fn native_function_names(&self, id: usize) -> Vec<String> {
        let mut names = owned(&["length", "name"]);
        let has_prototype = match self.functions.get(id) {
            Some(CallableFn::User { node, .. }) => {
                !node.is_arrow && (!node.is_async || node.is_generator)
            }
            Some(CallableFn::Class(_)) => true,
            Some(CallableFn::Host(_)) => {
                self.fn_prototype_objects.contains_key(&id)
                    || self.fn_prototypes.contains_key(&id)
                    || !self.native_prototype_names(id).is_empty()
            }
            _ => false,
        };
        if has_prototype {
            names.push("prototype".to_owned());
        }
        if !matches!(self.functions.get(id), Some(CallableFn::Host(_))) {
            return names;
        }
        let first_static = names.len();
        if let Some(ScriptValue::ObjectRef(statics)) = self.function_property(id, "__lib_statics") {
            if let Some(members) = self.plain_objects.get(*statics) {
                names.extend(members.iter().map(|(name, _)| name.clone()));
            }
        }
        let fns = &self.host_fns;
        if id == fns.array {
            names.extend(keys(&self.array_static_methods));
        } else if id == fns.promise {
            names.extend(keys(&self.promise_statics));
        } else if id == fns.date {
            names.extend(keys(&self.date_statics));
        } else if id == fns.object {
            names.extend(keys(&self.object_methods));
        } else if id == fns.number {
            names.extend(keys(&self.number_methods));
            names.extend(owned(NUMBER_CONSTANTS));
        } else if id == fns.string {
            names.extend(owned(&["fromCharCode", "fromCodePoint"]));
        } else if id == fns.symbol {
            names.extend(keys(&self.symbol_statics));
            names.extend(owned(&crate::symbols::WELL_KNOWN));
        } else {
            for name in ["BYTES_PER_ELEMENT", "isView"] {
                if self.binary_class_static(id, name).is_some() {
                    names.push(name.to_owned());
                }
            }
        }
        names[first_static..].sort_unstable();
        names.dedup();
        names
    }

    /// The native methods and accessors of the prototype of the built-in constructor `owner`.
    fn native_prototype_names(&self, owner: usize) -> Vec<String> {
        if !matches!(self.functions.get(owner), Some(CallableFn::Host(_))) {
            return Vec::new();
        }
        let fns = &self.host_fns;
        let accessors = |list: &[(&str, bool)]| -> Vec<String> {
            list.iter().map(|&(name, _)| name.to_owned()).collect()
        };
        if owner == fns.object {
            return owned(OBJECT_PROTOTYPE_METHODS);
        }
        if owner == fns.array {
            return keys(&self.array_methods);
        }
        if owner == fns.string {
            let mut names = keys(&self.string_methods);
            names.extend(owned(&["toString", "valueOf"]));
            return names;
        }
        if owner == fns.number {
            return owned(&[
                "toExponential",
                "toFixed",
                "toLocaleString",
                "toPrecision",
                "toString",
                "valueOf",
            ]);
        }
        if owner == fns.date {
            return keys(&self.date_getters);
        }
        if owner == fns.regexp {
            return keys(&self.regexp_methods);
        }
        if owner == fns.function {
            return keys(&self.function_methods);
        }
        if owner == fns.promise {
            return owned(&["catch", "finally", "then"]);
        }
        if let Some(kind) = self.collection_constructor(owner) {
            return self
                .collection_methods
                .keys()
                .filter(|name| kind.has_method(name))
                .map(|&name| name.to_owned())
                .collect();
        }
        if owner == fns.event_target {
            return owned(EVENT_TARGET_METHODS);
        }
        if owner == fns.node {
            let mut names = keys(&self.node_methods);
            names.extend(owned(&["cloneNode", "getRootNode", "replaceChild"]));
            names.extend(accessors(NODE_ACCESSORS));
            return names;
        }
        if owner == fns.element || owner == fns.document {
            let inherited = ["cloneNode", "getRootNode", "replaceChild"];
            let (methods, list) = if owner == fns.element {
                (crate::dom_api::ELEMENT_PROTOTYPE_METHODS, ELEMENT_ACCESSORS)
            } else {
                (
                    crate::dom_api::DOCUMENT_PROTOTYPE_METHODS,
                    DOCUMENT_ACCESSORS,
                )
            };
            let mut names: Vec<String> = methods
                .iter()
                .filter(|name| {
                    !self.node_methods.contains_key(*name)
                        && !inherited.contains(name)
                        && !EVENT_TARGET_METHODS.contains(name)
                })
                .map(|&name| name.to_owned())
                .collect();
            names.extend(accessors(list));
            return names;
        }
        if owner == fns.html_element {
            return accessors(HTML_ELEMENT_ACCESSORS);
        }
        if owner == fns.character_data {
            return accessors(CHARACTER_DATA_ACCESSORS);
        }
        if owner == fns.document_fragment {
            return owned(&["querySelector", "querySelectorAll"]);
        }
        if let Some(methods) = self.host_class_methods.get(&owner) {
            let mut names = keys(methods);
            if self.tag_classes.get("history") == Some(&owner) {
                names.extend(accessors(HISTORY_ACCESSORS));
            }
            return names;
        }
        self.binary_prototype_names(owner)
    }
}
