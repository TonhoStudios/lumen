//! Construction of a `ScriptContext` and its built-in tables.

use super::*;

/// Which global constructor makes the host objects with each tag.
const HOST_CLASSES: &[(&str, &str)] = &[
    ("map", "Map"),
    ("set", "Set"),
    ("weak_map", "WeakMap"),
    ("weak_set", "WeakSet"),
    ("date", "Date"),
    ("promise", "Promise"),
    ("arena_promise", "Promise"),
    ("url", "URL"),
    ("url_search_params", "URLSearchParams"),
    ("script_event", "Event"),
    ("event", "Event"),
    ("abort_controller", "AbortController"),
    ("abort_signal", "AbortSignal"),
    ("mutation_observer", "MutationObserver"),
    ("window", "Window"),
    ("document", "Document"),
    ("location", "Location"),
    ("history", "History"),
    ("navigator", "Navigator"),
    ("storage", "Storage"),
    ("classList", "DOMTokenList"),
    ("relList", "DOMTokenList"),
    ("style", "CSSStyleDeclaration"),
    ("dataset", "DOMStringMap"),
    ("performance", "Performance"),
    ("canvas2d", "CanvasRenderingContext2D"),
    ("custom_elements", "CustomElementRegistry"),
    ("text_encoder", "TextEncoder"),
    ("text_decoder", "TextDecoder"),
    ("dom_implementation", "DOMImplementation"),
    ("node_list", "NodeList"),
    ("html_collection", "HTMLCollection"),
    ("named_node_map", "NamedNodeMap"),
];

/// The kinds of built-in iterators: each has a prototype between its objects and
/// `Iterator.prototype`.
const ITERATOR_CLASSES: [&str; 5] = [
    "array_iterator",
    "map_iterator",
    "regexp_string_iterator",
    "set_iterator",
    "string_iterator",
];

/// Methods of host classes that scripts can read as functions, to wrap or to call on another
/// object of the class (`Storage.prototype.setItem.call(...)`).
const HOST_CLASS_METHODS: &[(&str, &[&str])] = &[
    ("URL", &["toString"]),
    (
        "URLSearchParams",
        &[
            "append", "delete", "get", "getAll", "has", "set", "sort", "toString",
        ],
    ),
    (
        "DOMTokenList",
        &[
            "add", "contains", "item", "remove", "replace", "supports", "toggle", "toString",
        ],
    ),
    (
        "Storage",
        &["clear", "getItem", "key", "removeItem", "setItem"],
    ),
    (
        "CSSStyleDeclaration",
        &["getPropertyValue", "removeProperty", "setProperty"],
    ),
    (
        "MutationObserver",
        &["disconnect", "observe", "takeRecords"],
    ),
    ("AbortController", &["abort"]),
    ("TextEncoder", &["encode"]),
    ("TextDecoder", &["decode"]),
];

/// The operations of the Web IDL interface of host objects tagged `tag`.
pub(super) fn web_idl_operations(tag: &str) -> &'static [&'static str] {
    let Some((_, class)) = HOST_CLASSES.iter().find(|(known, _)| *known == tag) else {
        return &[];
    };
    HOST_CLASS_METHODS
        .iter()
        .find(|(known, _)| known == class)
        .map_or(&[], |(_, methods)| *methods)
}

impl ScriptContext {
    /// Creates an empty sandboxed scripting context initialized with built-in globals (`window`,
    /// `document`, `location`, `history`, `console`, `Math`, `JSON`, `localStorage`,
    /// `sessionStorage`, `URL`, `URLSearchParams`, `MutationObserver`, `Map`, `Set`, `Event`,
    /// `CustomEvent`, `AbortController`, and timer/fetch builtins).
    #[must_use]
    pub fn new(limits: ResourceLimits) -> Self {
        let mut functions = Vec::new();
        let mut reg_host = |kind: HostBuiltin| -> usize {
            let id = functions.len();
            functions.push(CallableFn::Host(kind));
            id
        };
        let host_fns = HostFnIds {
            url: reg_host(HostBuiltin::Url),
            url_search_params: reg_host(HostBuiltin::UrlSearchParams),
            mutation_observer: reg_host(HostBuiltin::MutationObserver),
            promise: reg_host(HostBuiltin::Promise),
            set_timeout: reg_host(HostBuiltin::SetTimeout),
            set_interval: reg_host(HostBuiltin::SetInterval),
            clear_timeout: reg_host(HostBuiltin::ClearTimeout),
            request_animation_frame: reg_host(HostBuiltin::RequestAnimationFrame),
            cancel_animation_frame: reg_host(HostBuiltin::CancelAnimationFrame),
            fetch: reg_host(HostBuiltin::Fetch),
            map: reg_host(HostBuiltin::Map),
            set: reg_host(HostBuiltin::Set),
            weak_map: reg_host(HostBuiltin::WeakMap),
            weak_set: reg_host(HostBuiltin::WeakSet),
            event: reg_host(HostBuiltin::Event),
            custom_event: reg_host(HostBuiltin::CustomEvent),
            abort_controller: reg_host(HostBuiltin::AbortController),
            date: reg_host(HostBuiltin::Date),
            regexp: reg_host(HostBuiltin::RegExp),
            number: reg_host(HostBuiltin::Number),
            string: reg_host(HostBuiltin::GlobalFn("String")),
            string_from_char_code: reg_host(HostBuiltin::StringStaticMethod("fromCharCode")),
            string_from_code_point: reg_host(HostBuiltin::StringStaticMethod("fromCodePoint")),
            function: reg_host(HostBuiltin::Object),
            async_function: reg_host(HostBuiltin::Object),
            generator_function: reg_host(HostBuiltin::Object),
            async_generator_function: reg_host(HostBuiltin::Object),
            object: reg_host(HostBuiltin::Object),
            event_target: reg_host(HostBuiltin::EventTarget),
            element: reg_host(HostBuiltin::Object),
            html_element: reg_host(HostBuiltin::Object),
            node: reg_host(HostBuiltin::Object),
            document: reg_host(HostBuiltin::Object),
            document_fragment: reg_host(HostBuiltin::Object),
            character_data: reg_host(HostBuiltin::Object),
            array: reg_host(HostBuiltin::Array),
            symbol: reg_host(HostBuiltin::Symbol),
            obj_has_own_property: reg_host(HostBuiltin::ObjHasOwnProperty),
            obj_to_string: reg_host(HostBuiltin::ObjToString),
            obj_property_is_enumerable: reg_host(HostBuiltin::ObjPropertyIsEnumerable),
            obj_is_prototype_of: reg_host(HostBuiltin::ObjIsPrototypeOf),
            obj_value_of: reg_host(HostBuiltin::ObjValueOf),
            obj_to_locale_string: reg_host(HostBuiltin::ObjToLocaleString),
            make_iterator: reg_host(HostBuiltin::MakeIterator),
            iterator: reg_host(HostBuiltin::Object),
            port_post_message: reg_host(HostBuiltin::PortPostMessage),
            port_add_listener: reg_host(HostBuiltin::PortListener(false)),
            port_remove_listener: reg_host(HostBuiltin::PortListener(true)),
            port_noop: reg_host(HostBuiltin::PortNoop),
            port_deliver: reg_host(HostBuiltin::PortDeliver),
            xhr: xhr::XhrMethod::ALL.map(|method| reg_host(HostBuiltin::Xhr(method))),
            get_computed_style: reg_host(HostBuiltin::GetComputedStyle),
            json_parse: reg_host(HostBuiltin::JsonParse),
            json_stringify: reg_host(HostBuiltin::JsonStringify),
            perf_entry_to_json: reg_host(HostBuiltin::PerformanceEntryToJson),
            storage_methods: [
                ("getItem", reg_host(HostBuiltin::StorageMethod("getItem"))),
                ("setItem", reg_host(HostBuiltin::StorageMethod("setItem"))),
                (
                    "removeItem",
                    reg_host(HostBuiltin::StorageMethod("removeItem")),
                ),
                ("clear", reg_host(HostBuiltin::StorageMethod("clear"))),
                ("key", reg_host(HostBuiltin::StorageMethod("key"))),
            ],
        };

        let console_methods = CONSOLE_METHODS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::ConsoleMethod(name))))
            .collect();
        let math_methods = MATH_METHODS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::MathMethod(name))))
            .collect();
        let reflect_methods = reflect::REFLECT_METHODS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::ReflectMethod(name))))
            .collect();
        let node_methods = ["appendChild", "insertBefore", "removeChild", "contains"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::NodeMethod(name))))
            .collect();
        let dom_methods: NameTable = crate::dom_api::ELEMENT_PROTOTYPE_METHODS
            .iter()
            .chain(crate::dom_api::SLOT_PROTOTYPE_METHODS.iter())
            .chain(crate::dom_api::DOCUMENT_PROTOTYPE_METHODS.iter())
            .chain(media::METHODS.iter())
            .map(|&name| (name, reg_host(HostBuiltin::DomMethod(name))))
            .collect();
        let object_methods = [
            "keys",
            "getOwnPropertyNames",
            "getOwnPropertyDescriptors",
            "values",
            "entries",
            "fromEntries",
            "assign",
            "create",
            "defineProperty",
            "defineProperties",
            "freeze",
            "seal",
            "preventExtensions",
            "isExtensible",
            "isFrozen",
            "isSealed",
            "setPrototypeOf",
            "getOwnPropertyDescriptor",
            "getOwnPropertySymbols",
            "hasOwn",
            "is",
            "getPrototypeOf",
        ]
        .into_iter()
        .map(|name| (name, reg_host(HostBuiltin::ObjectStaticMethod(name))))
        .collect();
        let number_methods = [
            "isNaN",
            "isFinite",
            "isInteger",
            "isSafeInteger",
            "parseInt",
            "parseFloat",
        ]
        .into_iter()
        .map(|name| (name, reg_host(HostBuiltin::NumberStaticMethod(name))))
        .collect();
        let date_statics = ["now", "parse", "UTC"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::DateStaticMethod(name))))
            .collect();
        let symbol_statics = ["for", "keyFor"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::SymbolStaticMethod(name))))
            .collect();
        let can_parse = reg_host(HostBuiltin::UrlCanParse);
        let array_static_methods = ["isArray", "from", "of"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::ArrayStaticMethod(name))))
            .collect();
        let array_methods = [
            "push",
            "pop",
            "shift",
            "unshift",
            "slice",
            "splice",
            "concat",
            "reverse",
            "sort",
            "indexOf",
            "lastIndexOf",
            "map",
            "filter",
            "some",
            "every",
            "find",
            "findIndex",
            "reduce",
            "flat",
            "flatMap",
            "toSorted",
            "toReversed",
            "fill",
            "join",
            "includes",
            "forEach",
            "at",
            "findLast",
            "findLastIndex",
            "reduceRight",
            "with",
            "toSpliced",
            "copyWithin",
            "keys",
            "values",
            "entries",
            "toString",
            "toLocaleString",
        ]
        .into_iter()
        .map(|name| (name, reg_host(HostBuiltin::ArrayMethod(name))))
        .collect();
        let this_methods: NameTable = THIS_METHODS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::ThisMethod(name))))
            .collect();
        // `Math` and `JSON` have no constructor; these keep what scripts store on them.
        let namespaces = ["math", "json"].map(|name| (name, reg_host(HostBuiltin::Object)));
        let iterator_classes = ITERATOR_CLASSES.map(|name| (name, reg_host(HostBuiltin::Object)));
        let promise_statics = PROMISE_STATICS
            .iter()
            .map(|&name| (name, reg_host(HostBuiltin::PromiseStaticMethod(name))))
            .collect();
        let collection_methods = COLLECTION_METHODS
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::CollectionMethod(name))))
            .collect();
        let mut class_method_ids: NameTable = NameTable::default();
        let class_methods: Vec<(&'static str, &'static str, usize)> = HOST_CLASS_METHODS
            .iter()
            .flat_map(|(class, names)| names.iter().map(move |name| (*class, *name)))
            .map(|(class, name)| {
                let id = *class_method_ids
                    .entry(name)
                    .or_insert_with(|| reg_host(HostBuiltin::CollectionMethod(name)));
                (class, name, id)
            })
            .collect();
        let string_methods = [
            "trim",
            "trimStart",
            "trimLeft",
            "trimEnd",
            "trimRight",
            "toUpperCase",
            "toLowerCase",
            "toLocaleUpperCase",
            "toLocaleLowerCase",
            "isWellFormed",
            "toWellFormed",
            "includes",
            "startsWith",
            "endsWith",
            "split",
            "replace",
            "replaceAll",
            "match",
            "matchAll",
            "search",
            "indexOf",
            "lastIndexOf",
            "charAt",
            "charCodeAt",
            "codePointAt",
            "substring",
            "substr",
            "repeat",
            "slice",
            "padStart",
            "padEnd",
            "concat",
            "localeCompare",
            "normalize",
            "at",
            "toString",
            "toLocaleString",
            "valueOf",
            // Annex B HTML methods.
            "anchor",
            "big",
            "blink",
            "bold",
            "fixed",
            "fontcolor",
            "fontsize",
            "italics",
            "link",
            "small",
            "strike",
            "sub",
            "sup",
        ]
        .into_iter()
        .map(|name| (name, reg_host(HostBuiltin::StringMethod(name))))
        .collect();
        let date_getters = crate::date::GETTERS
            .iter()
            .map(|&name| (name, HostBuiltin::DateGetter(name)))
            .chain(
                crate::date::OTHER_METHODS
                    .iter()
                    .map(|&name| (name, HostBuiltin::ThisMethod(name))),
            )
            .map(|(name, builtin)| (name, reg_host(builtin)))
            .collect();
        let regexp_methods = super::regexp::REGEXP_METHODS
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::RegExpMethod(name))))
            .collect();
        let function_methods = ["call", "apply", "bind", "toString"]
            .into_iter()
            .map(|name| (name, reg_host(HostBuiltin::FunctionMethod(name))))
            .collect();
        let mut globals = crate::scope::Bindings::default();
        globals.insert("this".into(), make_window_object());
        globals.insert("window".into(), make_window_object());
        globals.insert("self".into(), make_window_object());
        globals.insert("globalThis".into(), make_window_object());
        globals.insert("NaN".into(), ScriptValue::Number(f64::NAN));
        globals.insert("Infinity".into(), ScriptValue::Number(f64::INFINITY));
        globals.insert("undefined".into(), ScriptValue::Undefined);
        globals.insert("top".into(), make_window_object());
        globals.insert("parent".into(), make_window_object());
        globals.insert("document".into(), make_document_object());
        globals.insert("location".into(), make_location_object());
        globals.insert("history".into(), make_history_object());
        globals.insert("console".into(), make_console_object());
        globals.insert("Math".into(), make_math_object());
        let proxy_fn = reg_host(HostBuiltin::Proxy);
        globals.insert("Proxy".into(), ScriptValue::Function(proxy_fn));
        globals.insert(
            "queueMicrotask".into(),
            ScriptValue::Function(reg_host(HostBuiltin::QueueMicrotask)),
        );
        globals.insert("Reflect".into(), crate::dom_api::make_reflect_object());
        globals.insert(
            "isNaN".into(),
            ScriptValue::Function(reg_host(HostBuiltin::IsNaN)),
        );
        globals.insert(
            "isFinite".into(),
            ScriptValue::Function(reg_host(HostBuiltin::IsFinite)),
        );
        for name in [
            "encodeURI",
            "decodeURI",
            "encodeURIComponent",
            "decodeURIComponent",
            "atob",
            "btoa",
            "parseInt",
            "parseFloat",
            "Boolean",
            "scrollTo",
            "scroll",
            "scrollBy",
            "focus",
            "blur",
            "postMessage",
            "getSelection",
            "matchMedia",
            "eval",
            "structuredClone",
            "requestIdleCallback",
            "cancelIdleCallback",
            "open",
            "close",
            "stop",
            "print",
            "alert",
            "confirm",
            "prompt",
            "reportError",
            "moveTo",
            "resizeTo",
        ] {
            globals.insert(
                name.to_owned().into(),
                ScriptValue::Function(reg_host(HostBuiltin::GlobalFn(name))),
            );
        }
        globals.insert("String".into(), ScriptValue::Function(host_fns.string));
        globals.insert("Function".into(), ScriptValue::Function(host_fns.function));
        globals.insert(
            "getComputedStyle".into(),
            ScriptValue::Function(host_fns.get_computed_style),
        );
        globals.insert("JSON".into(), make_json_object());
        let number_format = reg_host(HostBuiltin::Intl(intl::IntlKind::NumberFormat));
        let date_time_format = reg_host(HostBuiltin::Intl(intl::IntlKind::DateTimeFormat));
        let supported_locales = reg_host(HostBuiltin::IntlSupportedLocales);
        let locale = reg_host(HostBuiltin::Intl(intl::IntlKind::Locale));
        let plural_rules = reg_host(HostBuiltin::Intl(intl::IntlKind::PluralRules));
        let segmenter = reg_host(HostBuiltin::Intl(intl::IntlKind::Segmenter));
        let relative_time_format = reg_host(HostBuiltin::Intl(intl::IntlKind::RelativeTimeFormat));
        let list_format = reg_host(HostBuiltin::Intl(intl::IntlKind::ListFormat));
        globals.insert(
            "Intl".into(),
            ScriptValue::Object(
                vec![
                    (
                        "NumberFormat".to_string(),
                        ScriptValue::Function(number_format),
                    ),
                    (
                        "DateTimeFormat".to_string(),
                        ScriptValue::Function(date_time_format),
                    ),
                    ("Locale".to_string(), ScriptValue::Function(locale)),
                    (
                        "PluralRules".to_string(),
                        ScriptValue::Function(plural_rules),
                    ),
                    ("Segmenter".to_string(), ScriptValue::Function(segmenter)),
                    (
                        "RelativeTimeFormat".to_string(),
                        ScriptValue::Function(relative_time_format),
                    ),
                    ("ListFormat".to_string(), ScriptValue::Function(list_format)),
                ]
                .into(),
            ),
        );
        globals.insert("localStorage".into(), make_storage_object("local"));
        globals.insert("sessionStorage".into(), make_storage_object("session"));
        globals.insert("performance".into(), make_performance_object());
        let mut navigator = make_navigator_object();
        if let ScriptValue::Object(pairs) = &mut navigator {
            for name in ["sendBeacon", "javaEnabled", "vibrate", "getGamepads"] {
                pairs.push((
                    name.to_string(),
                    ScriptValue::Function(reg_host(HostBuiltin::GlobalFn(name))),
                ));
            }
        }
        // Lumen runs no service workers: `navigator.serviceWorker` reports none, as a browser
        // does before any registration. `ready` is promise 0, pending forever (and handled, so
        // it never counts as an unhandled rejection); `register` rejects.
        let service_worker_ready = PromiseEntry {
            status: PromiseStatus::Pending,
            reactions: Vec::new(),
            handled: true,
            reported_unhandled: false,
            locked: false,
            muted: false,
        };
        if let ScriptValue::Object(pairs) = &mut navigator {
            let mut container = vec![
                ("controller".to_string(), ScriptValue::Null),
                ("ready".to_string(), make_arena_promise_object(0)),
                ("oncontrollerchange".to_string(), ScriptValue::Null),
                ("onmessage".to_string(), ScriptValue::Null),
                ("onmessageerror".to_string(), ScriptValue::Null),
            ];
            for (name, builtin) in [
                ("register", "serviceWorker.register"),
                ("getRegistration", "serviceWorker.getRegistration"),
                ("getRegistrations", "serviceWorker.getRegistrations"),
                ("startMessages", "serviceWorker.noop"),
                ("addEventListener", "serviceWorker.noop"),
                ("removeEventListener", "serviceWorker.noop"),
            ] {
                container.push((
                    name.to_string(),
                    ScriptValue::Function(reg_host(HostBuiltin::GlobalFn(builtin))),
                ));
            }
            pairs.push((
                "serviceWorker".to_string(),
                ScriptValue::Object(container.into()),
            ));
        }
        globals.insert("navigator".into(), navigator);
        globals.insert("URL".into(), ScriptValue::Function(host_fns.url));
        globals.insert(
            "URLSearchParams".into(),
            ScriptValue::Function(host_fns.url_search_params),
        );
        globals.insert(
            "MutationObserver".into(),
            ScriptValue::Function(host_fns.mutation_observer),
        );
        globals.insert("Promise".into(), ScriptValue::Function(host_fns.promise));
        globals.insert("Date".into(), ScriptValue::Function(host_fns.date));
        globals.insert("RegExp".into(), ScriptValue::Function(host_fns.regexp));
        globals.insert("Number".into(), ScriptValue::Function(host_fns.number));
        globals.insert("Object".into(), ScriptValue::Function(host_fns.object));
        globals.insert("Array".into(), ScriptValue::Function(host_fns.array));
        globals.insert("Symbol".into(), ScriptValue::Function(host_fns.symbol));
        globals.insert(
            "customElements".into(),
            make_custom_elements_object(&mut reg_host),
        );
        for (name, id) in [
            ("Document", host_fns.document),
            ("DocumentFragment", host_fns.document_fragment),
            ("CharacterData", host_fns.character_data),
            ("Element", host_fns.element),
            ("Node", host_fns.node),
            ("HTMLElement", host_fns.html_element),
            ("EventTarget", host_fns.event_target),
        ] {
            globals.insert(name.to_string().into(), ScriptValue::Function(id));
        }
        let mut host_fn_names: HashMap<usize, &'static str> = HashMap::new();
        for (name, id) in [
            ("Object", host_fns.object),
            ("EventTarget", host_fns.event_target),
            ("Array", host_fns.array),
            ("String", host_fns.string),
            ("Number", host_fns.number),
            ("Function", host_fns.function),
            ("AsyncFunction", host_fns.async_function),
            ("GeneratorFunction", host_fns.generator_function),
            ("AsyncGeneratorFunction", host_fns.async_generator_function),
            ("Date", host_fns.date),
            ("RegExp", host_fns.regexp),
            ("Promise", host_fns.promise),
            ("Symbol", host_fns.symbol),
            ("Iterator", host_fns.iterator),
            ("Map", host_fns.map),
            ("Set", host_fns.set),
            ("WeakMap", host_fns.weak_map),
            ("WeakSet", host_fns.weak_set),
            ("Event", host_fns.event),
            ("Document", host_fns.document),
            ("DocumentFragment", host_fns.document_fragment),
            ("CharacterData", host_fns.character_data),
            ("Element", host_fns.element),
            ("Node", host_fns.node),
            ("HTMLElement", host_fns.html_element),
        ] {
            host_fn_names.insert(id, name);
        }
        let interfaces = interfaces::register(&mut reg_host, &host_fns);
        host_fn_names.extend(interfaces.globals.iter().map(|&(name, id)| (id, name)));
        let shadow_root_interface = interfaces
            .globals
            .iter()
            .find(|(name, _)| *name == "ShadowRoot")
            .map_or(host_fns.document_fragment, |&(_, id)| id);
        for &(name, id) in &interfaces.globals {
            globals.insert(name.to_string().into(), ScriptValue::Function(id));
        }
        globals.insert("NodeFilter".into(), make_node_filter_object());
        globals.insert("Map".into(), ScriptValue::Function(host_fns.map));
        globals.insert("Set".into(), ScriptValue::Function(host_fns.set));
        globals.insert("WeakMap".into(), ScriptValue::Function(host_fns.weak_map));
        globals.insert("WeakSet".into(), ScriptValue::Function(host_fns.weak_set));
        globals.insert("Event".into(), ScriptValue::Function(host_fns.event));
        for ev_ctor in [
            "UIEvent",
            "MouseEvent",
            "KeyboardEvent",
            "PointerEvent",
            "FocusEvent",
            "InputEvent",
            "TouchEvent",
            "WheelEvent",
            "ErrorEvent",
            "MessageEvent",
            "HashChangeEvent",
            "PopStateEvent",
            "TransitionEvent",
            "AnimationEvent",
        ] {
            globals.insert(
                ev_ctor.to_string().into(),
                ScriptValue::Function(host_fns.event),
            );
        }
        globals.insert(
            "CustomEvent".into(),
            ScriptValue::Function(host_fns.custom_event),
        );
        globals.insert(
            "AbortController".into(),
            ScriptValue::Function(host_fns.abort_controller),
        );
        globals.insert(
            "setInterval".into(),
            ScriptValue::Function(host_fns.set_interval),
        );
        globals.insert(
            "clearInterval".into(),
            ScriptValue::Function(host_fns.clear_timeout),
        );
        globals.insert(
            "setTimeout".into(),
            ScriptValue::Function(host_fns.set_timeout),
        );
        globals.insert(
            "clearTimeout".into(),
            ScriptValue::Function(host_fns.clear_timeout),
        );
        globals.insert(
            "requestAnimationFrame".into(),
            ScriptValue::Function(host_fns.request_animation_frame),
        );
        globals.insert(
            "cancelAnimationFrame".into(),
            ScriptValue::Function(host_fns.cancel_animation_frame),
        );
        globals.insert("fetch".into(), ScriptValue::Function(host_fns.fetch));
        let error = reg_host(HostBuiltin::Error);
        let mut error_constructors = NameTable::from_iter([("Error", error)]);
        for name in errors::ERROR_NAMES {
            error_constructors.insert(name, reg_host(HostBuiltin::NamedError(name)));
        }
        let error_to_string = ScriptValue::Function(reg_host(HostBuiltin::ErrorToString));
        let mut error_prototypes = Vec::new();
        for (&name, &id) in &error_constructors {
            globals.insert(name.to_string().into(), ScriptValue::Function(id));
            host_fn_names.insert(id, name);
            let shown = if name == "DOMException" {
                "Error"
            } else {
                name
            };
            let mut properties = vec![
                (
                    "name".to_string(),
                    ScriptValue::String(shown.to_string().into()),
                ),
                (
                    "message".to_string(),
                    ScriptValue::String(String::new().into()),
                ),
            ];
            if id == error {
                properties.push(("toString".to_string(), error_to_string.clone()));
            }
            error_prototypes.push((id, properties));
        }
        globals.insert(
            "Image".into(),
            ScriptValue::Function(reg_host(HostBuiltin::Image)),
        );
        globals.insert(
            "XMLHttpRequest".into(),
            ScriptValue::Function(reg_host(HostBuiltin::XmlHttpRequest)),
        );
        globals.insert(
            "Headers".into(),
            ScriptValue::Function(reg_host(HostBuiltin::Headers)),
        );
        globals.insert(
            "Request".into(),
            ScriptValue::Function(reg_host(HostBuiltin::Request)),
        );
        globals.insert(
            "FormData".into(),
            ScriptValue::Function(reg_host(HostBuiltin::FormData)),
        );
        // Lumen records no performance entries: `PerformanceObserver.supportedEntryTypes` is [].
        let performance_observer = reg_host(HostBuiltin::NoopObserver);
        globals.insert(
            "PerformanceObserver".into(),
            ScriptValue::Function(performance_observer),
        );
        for obs_name in [
            "IntersectionObserver",
            "ResizeObserver",
            "ReportingObserver",
            "BroadcastChannel",
            "FileReader",
            "Blob",
            "Response",
            "FinalizationRegistry",
            "WeakRef",
            "ReadableStream",
            "WritableStream",
            "TransformStream",
            "XMLSerializer",
        ] {
            globals.insert(
                obs_name.to_string().into(),
                ScriptValue::Function(reg_host(HostBuiltin::NoopObserver)),
            );
        }
        globals.insert(
            "MessageChannel".into(),
            ScriptValue::Function(reg_host(HostBuiltin::MessageChannel)),
        );
        globals.insert(
            "TextEncoder".into(),
            ScriptValue::Function(reg_host(HostBuiltin::TextEncoder)),
        );
        globals.insert(
            "TextDecoder".into(),
            ScriptValue::Function(reg_host(HostBuiltin::TextDecoder)),
        );
        let binary_classes = binaries::BinaryClasses::register(&mut reg_host);
        for (name, id) in binary_classes.globals() {
            globals.insert(name.to_string().into(), ScriptValue::Function(id));
        }
        host_fn_names.extend(binary_classes.names());
        let crypto = ScriptValue::Object(
            vec![
                (
                    "getRandomValues".to_string(),
                    ScriptValue::Function(reg_host(HostBuiltin::CryptoGetRandomValues)),
                ),
                (
                    "randomUUID".to_string(),
                    ScriptValue::Function(reg_host(HostBuiltin::CryptoRandomUuid)),
                ),
            ]
            .into(),
        );
        globals.insert("crypto".into(), crypto);
        for (name, remove) in [("addEventListener", false), ("removeEventListener", true)] {
            globals.insert(
                name.to_string().into(),
                ScriptValue::Function(reg_host(HostBuiltin::WindowListener(remove))),
            );
        }
        globals.insert(
            "dispatchEvent".into(),
            ScriptValue::Function(reg_host(HostBuiltin::WindowDispatchEvent)),
        );
        globals.insert(
            "CSS".into(),
            ScriptValue::Object(
                vec![(
                    "supports".to_string(),
                    ScriptValue::Function(reg_host(HostBuiltin::CssSupports)),
                )]
                .into(),
            ),
        );
        for handler in [
            "onload",
            "onerror",
            "onresize",
            "onscroll",
            "onhashchange",
            "onpopstate",
            "onmessage",
            "onbeforeunload",
            "onunload",
            "onfocus",
            "onblur",
            "onclick",
            "onpageshow",
            "onpagehide",
            "ononline",
            "onoffline",
            "onstorage",
            "onunhandledrejection",
            "onrejectionhandled",
            "onvisibilitychange",
            "onkeydown",
            "onkeyup",
            "onmousedown",
            "onmouseup",
            "onmousemove",
            "ontouchstart",
        ] {
            globals.insert(handler.into(), ScriptValue::Null);
        }
        globals.insert("Iterator".into(), ScriptValue::Function(host_fns.iterator));
        globals.insert(
            "BigInt".into(),
            ScriptValue::Function(reg_host(HostBuiltin::BigInt)),
        );

        let history_methods: Vec<(&'static str, usize)> =
            ["pushState", "replaceState", "back", "forward", "go"]
                .into_iter()
                .map(|name| (name, reg_host(HostBuiltin::HistoryMethod(name))))
                .collect();
        let initial_href = "local://document/".to_owned();
        let boolean_class = match globals.get("Boolean") {
            Some(ScriptValue::Function(id)) => *id,
            _ => host_fns.object,
        };
        // Constructors registered straight into the globals answer `name` with their global
        // name (`new URL(...).constructor.name === "URL"`).
        for name in [
            "Proxy",
            "URL",
            "URLSearchParams",
            "MutationObserver",
            "CustomEvent",
            "AbortController",
            "Image",
            "XMLHttpRequest",
            "Headers",
            "Request",
            "FormData",
            "PerformanceObserver",
            "MessageChannel",
            "TextEncoder",
            "TextDecoder",
            "BigInt",
            "Boolean",
        ] {
            if let Some(ScriptValue::Function(id)) = globals.get(name) {
                host_fn_names.entry(*id).or_insert(name);
            }
        }
        let tag_classes = HOST_CLASSES
            .iter()
            .filter_map(|&(tag, name)| match globals.get(name) {
                Some(ScriptValue::Function(id)) => Some((tag, *id)),
                _ => None,
            })
            .chain(iterator_classes)
            .chain(namespaces)
            .collect();
        let mut host_class_methods: HashMap<usize, NameTable> = HashMap::new();
        if let Some(&next) = this_methods.get("next") {
            for (_, id) in iterator_classes {
                host_class_methods
                    .entry(id)
                    .or_default()
                    .insert("next", next);
            }
        }
        for (class, name, method) in class_methods {
            if let Some(ScriptValue::Function(id)) = globals.get(class) {
                host_class_methods
                    .entry(*id)
                    .or_default()
                    .insert(name, method);
            }
        }
        if let Some(ScriptValue::Function(slot_id)) = globals.get("HTMLSlotElement") {
            let slot_methods = host_class_methods.entry(*slot_id).or_default();
            for &name in crate::dom_api::SLOT_PROTOTYPE_METHODS {
                if let Some(&method) = dom_methods.get(name) {
                    slot_methods.insert(name, method);
                }
            }
        }
        if let Some(ScriptValue::Function(history_id)) = globals.get("History") {
            let entry = host_class_methods.entry(*history_id).or_default();
            for &(name, method) in &history_methods {
                entry.insert(name, method);
            }
        }
        {
            let entry = host_class_methods.entry(boolean_class).or_default();
            for name in ["valueOf", "toString"] {
                entry.insert(name, reg_host(HostBuiltin::BooleanMethod(name)));
            }
        }
        Self {
            history_methods,
            limits,
            scopes: vec![Scope::new(globals)],
            functions,
            host_fns,
            math_methods,
            console_methods,
            reflect_methods,
            computed_styles: crate::computed_style::ComputedStyles::default(),
            node_methods,
            dom_methods,
            dom_getters: NameTable::default(),
            dom_setters: NameTable::default(),
            object_methods,
            number_methods,
            date_statics,
            symbol_statics,
            array_static_methods,
            array_methods,
            string_methods,
            collection_methods,
            host_class_methods: host_class_methods.into_iter().collect(),
            calling_native: false,
            this_methods,
            promise_statics,
            date_getters,
            regexp_methods,
            function_methods,
            listeners: Vec::new(),
            readiness: readiness::Readiness::default(),
            timers: Vec::new(),
            promises: vec![service_worker_ready],
            combinators: Vec::new(),
            promise_capability_captures: Vec::new(),
            microtasks: VecDeque::new(),
            fetch_resources: HashMap::new(),
            fetch_resolver: HostFetchHook(None),
            page_layout: None,
            parallel_loads: None,
            early_responses: Vec::new(),
            interactive_fetch: None,
            pending_fetches: Vec::new(),
            pending_xhrs: Vec::new(),
            origin: "local://document".to_owned(),
            location_href: initial_href.clone(),
            document_referrer: String::new(),
            module_referrer: ScriptReferrer::default(),
            viewport_width: 800,
            viewport_height: 600,
            intersection_active: false,
            intersection_pending: false,
            intersection_scroll: (0.0, 0.0),
            history_entries: vec![(initial_href, ScriptValue::Null)],
            history_index: 0,
            urls: Vec::new(),
            search_params: Vec::new(),
            mutation_observers: Vec::new(),
            proxies: Vec::new(),
            instances: Vec::new(),
            maps: Vec::new(),
            sets: Vec::new(),
            map_serials: Vec::new(),
            set_serials: Vec::new(),
            map_next_serial: Vec::new(),
            set_next_serial: Vec::new(),
            collection_props: HashMap::new(),
            walkers: Vec::new(),
            iterators: Vec::new(),
            iterator_props: HashMap::new(),
            abort_signals: Vec::new(),
            script_events: Vec::new(),
            cookies: HashMap::new(),
            cookie_bridge: HostCookieBridge(None),
            active_super_class: None,
            constructing_classes: Vec::new(),
            constructed_this: Vec::new(),
            joining: Vec::new(),
            boolean_class,
            pending_new_target: None,
            coroutines: Vec::new(),
            loop_labels: Vec::new(),
            local_storage: HashMap::new(),
            session_storage: HashMap::new(),
            page_requests: activation::PageRequests::default(),
            library: None,
            window_dispatch: false,
            reporting_exception: false,
            failed_script: None,
            telling_rejections: false,
            last_regexp_match: RegExpMatchState::default(),
            module_failure: None,
            late_handled: Vec::new(),
            script_sources: Vec::new(),
            next_script_source: None,
            console_logs: Vec::new(),
            total_script_bytes: 0,
            heap_bytes_used: 0,
            heap_released: HeapReleaseSink::default(),
            large_strings: HashMap::new(),
            profiler: profiler::Profiler::from_env(),
            spare_scope_stacks: Vec::new(),
            parked_scopes: Vec::new(),
            spare_arg_lists: Vec::new(),
            bc_stack: Vec::new(),
            bc_closures: Vec::new(),
            bc_iterators: Vec::new(),
            #[cfg(test)]
            tree_walking_only: false,
            #[cfg(test)]
            compiled_calls: 0,
            #[cfg(test)]
            compile_after: crate::bytecode::CALLS_BEFORE_COMPILING,
            spare_frames: Vec::new(),
            dom_mutated: false,
            next_event_id: 1,
            next_timer_id: 1,
            timer_nesting: 0,
            reported_slow_timer: false,
            next_symbol_id: 1,
            plain_objects: Vec::new(),
            node_properties: HashMap::new(),
            inline_handlers: HashMap::new(),
            document_fragments: HashSet::new(),
            closed_shadow_roots: HashSet::new(),
            node_prototypes: HashMap::new(),
            shadow_root_interface,
            tag_interfaces: interfaces.tag_interfaces,
            text_interface: interfaces.text,
            comment_interface: interfaces.comment,
            stack_guard: stack_guard::StackGuard::default(),
            stack_budget: stack_guard::DEFAULT_STACK_BUDGET,
            template_contents: HashMap::new(),
            template_content_roots: HashSet::new(),
            custom_elements: HashMap::new(),
            custom_element_names: Default::default(),
            upgraded: HashMap::new(),
            pending_elements: Vec::new(),
            attribute_reactions: elements::AttributeReactions::default(),
            pending_definitions: HashMap::new(),
            host_fn_names: host_fn_names.into_iter().collect(),
            tag_classes,
            function_parents: binary_classes.parents().collect(),
            function_proto_objects: IdMap::default(),
            binary_classes,
            fn_prototypes: std::iter::once((host_fns.node, node_type_constants()))
                .chain(error_prototypes)
                .collect(),
            fn_prototype_objects: Default::default(),
            prototype_enumerability: Default::default(),
            native_prototype_owners: Default::default(),
            linked_prototypes: Default::default(),
            constructed: Default::default(),
            object_prototypes: Default::default(),
            fn_prototype_aliases: Default::default(),
            fn_prototype_parents: [
                (host_fns.node, host_fns.event_target),
                (host_fns.html_element, host_fns.element),
                (host_fns.element, host_fns.node),
                (host_fns.document_fragment, host_fns.node),
                (host_fns.document, host_fns.node),
                (host_fns.character_data, host_fns.node),
                (host_fns.async_function, host_fns.function),
                (host_fns.generator_function, host_fns.function),
                (host_fns.async_generator_function, host_fns.function),
            ]
            .into_iter()
            .chain(interfaces.prototype_parents)
            .chain(iterator_classes.map(|(_, id)| (id, host_fns.iterator)))
            .chain(
                error_constructors
                    .values()
                    .filter(|&&id| id != error)
                    .map(|&id| (id, error)),
            )
            .collect(),
            error_constructors,
            node_interfaces: interfaces.node_interfaces.into_iter().collect(),
            active_origins: Vec::new(),
            inside_try_catch: false,
            native_receiver_call: false,
            live_lists: live_lists::LiveLists::default(),
            rule_lists: Default::default(),
            script_names: Vec::new(),
            next_script_name: None,
            current_script: 0,
            current_script_url: None,
            modules: HashMap::new(),
            import_map: import_map::ImportMap::default(),
            non_enumerable: Default::default(),
            restrictions: Default::default(),
            idle_time_remaining: None,
            module_exports_stack: Vec::new(),
            module_live_exports: Default::default(),
            current_script_element: None,
            started_scripts: HashSet::new(),
            pending_scripts: Vec::new(),
            running_inserted_scripts: false,
            inserted_script_count: 0,
            inserted_script_limit_logged: false,
            inserted_script_errors: Vec::new(),
            inserted_stylesheets: Default::default(),
            function_properties: IdMap::from_iter([
                (
                    host_fns.url,
                    vec![("canParse".to_string(), ScriptValue::Function(can_parse))],
                ),
                (host_fns.node, node_type_constants()),
                (
                    number_format,
                    vec![(
                        "supportedLocalesOf".to_string(),
                        ScriptValue::Function(supported_locales),
                    )],
                ),
                (
                    date_time_format,
                    vec![(
                        "supportedLocalesOf".to_string(),
                        ScriptValue::Function(supported_locales),
                    )],
                ),
                (
                    plural_rules,
                    vec![(
                        "supportedLocalesOf".to_string(),
                        ScriptValue::Function(supported_locales),
                    )],
                ),
                (
                    performance_observer,
                    vec![(
                        "supportedEntryTypes".to_string(),
                        ScriptValue::Array(Vec::new().into()),
                    )],
                ),
            ]),
            function_getters: Default::default(),
            function_setters: Default::default(),
            accessors_defined: false,
            reported_dom_members: dom_support::ReportedDomMembers::default(),
            virtual_time_ms: 0,
            prelude_loaded: false,
            built_in_globals: Arc::default(),
            prelude_bytes: 0,
            gc: gc::GcState::default(),
            string_cache: std::cell::RefCell::new(StringIndexCache::default()),
        }
    }
}
