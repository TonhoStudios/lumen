//! Symbols.
//!
//! A symbol is kept as a string no page writes by accident, so it can be a property key like
//! any other: `@@iterator` for the well-known ones, `@@for:<key>` for `Symbol.for(key)` and
//! `@@sym:<number>:<description>` for `Symbol(description)`.

/// The well-known symbols, by their name on the `Symbol` constructor.
pub(crate) const WELL_KNOWN: [&str; 15] = [
    "iterator",
    "asyncIterator",
    "toStringTag",
    "hasInstance",
    "toPrimitive",
    "species",
    "match",
    "matchAll",
    "replace",
    "search",
    "split",
    "unscopables",
    "isConcatSpreadable",
    "dispose",
    "asyncDispose",
];

/// Whether `text` stands for a symbol.
pub(crate) fn is_symbol(text: &str) -> bool {
    text.strip_prefix("@@").is_some_and(|rest| {
        rest.starts_with("sym:") || rest.starts_with("for:") || WELL_KNOWN.contains(&rest)
    })
}

/// `Symbol(description)`, made unique by `number`.
pub(crate) fn unique(number: usize, description: Option<&str>) -> String {
    match description {
        Some(text) => format!("@@sym:{number}:{text}"),
        None => format!("@@sym:{number}"),
    }
}

/// `Symbol.for(key)`.
pub(crate) fn registered(key: &str) -> String {
    format!("@@for:{key}")
}

/// `Symbol.keyFor(symbol)`.
pub(crate) fn registered_key(symbol: &str) -> Option<&str> {
    symbol.strip_prefix("@@for:")
}

/// `symbol.description`; `None` when the symbol has none or `symbol` is not one.
pub(crate) fn description(symbol: &str) -> Option<String> {
    let rest = symbol.strip_prefix("@@")?;
    if let Some(key) = rest.strip_prefix("for:") {
        return Some(key.to_string());
    }
    if let Some(unique) = rest.strip_prefix("sym:") {
        return unique.split_once(':').map(|(_, text)| text.to_string());
    }
    Some(format!("Symbol.{rest}"))
}

/// `String(symbol)`: `Symbol(description)`.
pub(crate) fn display(symbol: &str) -> String {
    format!("Symbol({})", description(symbol).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_keep_their_description_and_kind() {
        let one = unique(1, Some("a:b"));
        assert!(is_symbol(&one) && is_symbol(&unique(2, None)) && is_symbol("@@iterator"));
        assert!(!is_symbol("@@other") && !is_symbol("iterator") && !is_symbol(""));
        assert_eq!(description(&one).as_deref(), Some("a:b"));
        assert_eq!(description(&unique(2, None)), None);
        assert_eq!(
            display(&registered("react.element")),
            "Symbol(react.element)"
        );
        assert_eq!(display("@@iterator"), "Symbol(Symbol.iterator)");
        assert_eq!(registered_key(&registered("x")), Some("x"));
        assert_eq!(registered_key(&one), None);
    }
}
