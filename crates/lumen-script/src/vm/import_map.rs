//! Import maps (`<script type="importmap">`): how module specifiers such as `react` or
//! `lib/util.js` map to URLs.
//!
//! The document's import maps merge in order (an earlier entry wins, as browsers do since
//! import maps may be merged). Resolution follows the HTML specification: `scopes` whose
//! prefix matches the importing module are tried from the most specific to the least, then
//! the top-level `imports`; inside one map, an exact key wins over the longest `/`-ending
//! prefix key.

/// A parsed, merged import map with every address already resolved to an absolute URL.
#[derive(Debug, Default, Clone)]
pub(crate) struct ImportMap {
    imports: Vec<(String, String)>,
    scopes: Vec<(String, Vec<(String, String)>)>,
}

/// Why an import map's text was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportMapError(pub(crate) String);

/// Upper bound on entries kept from one document's import maps.
const MAX_ENTRIES: usize = 4096;

impl ImportMap {
    /// Merges the import map `json`, whose relative addresses resolve against `base_url`.
    /// `resolve` turns a (base, relative) pair into an absolute URL.
    pub(crate) fn merge_json(
        &mut self,
        json: &str,
        base_url: &str,
        resolve: impl Fn(&str, &str) -> Option<String>,
    ) -> Result<usize, ImportMapError> {
        let value = Json::parse(json)?;
        let Json::Object(top) = value else {
            return Err(ImportMapError(
                "top-level value is not an object".to_string(),
            ));
        };
        let mut added = 0usize;
        for (key, val) in top {
            match key.as_str() {
                "imports" => {
                    let Json::Object(entries) = val else {
                        return Err(ImportMapError("\"imports\" is not an object".to_string()));
                    };
                    added += merge_entries(&mut self.imports, entries, base_url, &resolve);
                }
                "scopes" => {
                    let Json::Object(scopes) = val else {
                        return Err(ImportMapError("\"scopes\" is not an object".to_string()));
                    };
                    for (prefix, entries) in scopes {
                        let Json::Object(entries) = entries else {
                            continue;
                        };
                        let Some(prefix) = resolve_address(&prefix, base_url, &resolve) else {
                            continue;
                        };
                        let idx = match self.scopes.iter().position(|(p, _)| *p == prefix) {
                            Some(idx) => idx,
                            None => {
                                self.scopes.push((prefix, Vec::new()));
                                self.scopes.len() - 1
                            }
                        };
                        added +=
                            merge_entries(&mut self.scopes[idx].1, entries, base_url, &resolve);
                    }
                }
                // `integrity` and unknown keys do not change resolution.
                _ => {}
            }
        }
        Ok(added)
    }

    /// Whether no import map has contributed any entry.
    pub(crate) fn is_empty(&self) -> bool {
        self.imports.is_empty() && self.scopes.is_empty()
    }

    /// Maps `specifier` imported from `referrer`; `as_url` is the specifier already resolved
    /// as a URL when it is URL-like (`/x`, `./x`, `../x`, or absolute).
    pub(crate) fn resolve(
        &self,
        specifier: &str,
        as_url: Option<&str>,
        referrer: &str,
    ) -> Option<String> {
        let key = as_url.unwrap_or(specifier);
        let mut scopes: Vec<&(String, Vec<(String, String)>)> = self
            .scopes
            .iter()
            .filter(|(prefix, _)| {
                referrer == prefix
                    || (prefix.ends_with('/') && referrer.starts_with(prefix.as_str()))
            })
            .collect();
        scopes.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
        for (_, entries) in scopes {
            if let Some(hit) = lookup(entries, key) {
                return Some(hit);
            }
        }
        lookup(&self.imports, key)
    }
}

fn merge_entries(
    target: &mut Vec<(String, String)>,
    entries: Vec<(String, Json)>,
    base_url: &str,
    resolve: &impl Fn(&str, &str) -> Option<String>,
) -> usize {
    let mut added = 0;
    for (key, val) in entries {
        if target.len() >= MAX_ENTRIES {
            break;
        }
        let Json::String(address) = val else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        let key = if is_url_like(&key) {
            match resolve_address(&key, base_url, resolve) {
                Some(url) => url,
                None => continue,
            }
        } else {
            key
        };
        let Some(address) = resolve_address(&address, base_url, resolve) else {
            continue;
        };
        // A prefix key must map to a prefix address.
        if key.ends_with('/') && !address.ends_with('/') {
            continue;
        }
        if target.iter().any(|(k, _)| *k == key) {
            continue;
        }
        target.push((key, address));
        added += 1;
    }
    added
}

fn lookup(entries: &[(String, String)], key: &str) -> Option<String> {
    if let Some((_, address)) = entries.iter().find(|(k, _)| k == key) {
        return Some(address.clone());
    }
    entries
        .iter()
        .filter(|(k, _)| k.ends_with('/') && key.starts_with(k.as_str()))
        .max_by_key(|(k, _)| k.len())
        .map(|(k, address)| format!("{address}{}", &key[k.len()..]))
}

/// Whether `specifier` is URL-like rather than bare (`react`, `@scope/pkg`).
pub(crate) fn is_url_like(specifier: &str) -> bool {
    let lower = specifier.to_ascii_lowercase();
    specifier.starts_with('/')
        || specifier.starts_with("./")
        || specifier.starts_with("../")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
}

fn resolve_address(
    address: &str,
    base_url: &str,
    resolve: &impl Fn(&str, &str) -> Option<String>,
) -> Option<String> {
    let lower = address.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
    {
        return Some(address.to_string());
    }
    if is_url_like(address) {
        return resolve(base_url, address);
    }
    None
}

/// The JSON subset an import map uses (numbers, booleans and null are read and dropped).
#[derive(Debug)]
enum Json {
    Object(Vec<(String, Json)>),
    String(String),
    Other,
}

/// Nesting allowed in an import map's JSON (the format itself needs three levels).
const MAX_DEPTH: usize = 16;

impl Json {
    fn parse(text: &str) -> Result<Json, ImportMapError> {
        let mut p = JsonReader {
            bytes: text.as_bytes(),
            src: text,
            pos: 0,
        };
        let value = p.value(0)?;
        p.ws();
        if p.pos != p.bytes.len() {
            return Err(p.err("trailing characters after the JSON value"));
        }
        Ok(value)
    }
}

struct JsonReader<'a> {
    bytes: &'a [u8],
    src: &'a str,
    pos: usize,
}

impl JsonReader<'_> {
    fn err(&self, what: &str) -> ImportMapError {
        ImportMapError(format!("{what} at byte {}", self.pos))
    }

    fn ws(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            self.pos += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, ImportMapError> {
        if depth > MAX_DEPTH {
            return Err(self.err("JSON nested too deeply"));
        }
        self.ws();
        match self.bytes.get(self.pos) {
            Some(b'{') => self.object(depth),
            Some(b'[') => {
                self.pos += 1;
                self.ws();
                if self.bytes.get(self.pos) == Some(&b']') {
                    self.pos += 1;
                    return Ok(Json::Other);
                }
                loop {
                    self.value(depth + 1)?;
                    self.ws();
                    match self.bytes.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(Json::Other);
                        }
                        _ => return Err(self.err("expected ',' or ']'")),
                    }
                }
            }
            Some(b'"') => self.string().map(Json::String),
            Some(_) => {
                let start = self.pos;
                while self
                    .bytes
                    .get(self.pos)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
                {
                    self.pos += 1;
                }
                if start == self.pos {
                    return Err(self.err("unexpected character"));
                }
                Ok(Json::Other)
            }
            None => Err(self.err("unexpected end of JSON")),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, ImportMapError> {
        self.pos += 1;
        let mut out = Vec::new();
        self.ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(Json::Object(out));
        }
        loop {
            self.ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(self.err("expected a string key"));
            }
            let key = self.string()?;
            self.ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(self.err("expected ':'"));
            }
            self.pos += 1;
            let val = self.value(depth + 1)?;
            out.push((key, val));
            self.ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Object(out));
                }
                _ => return Err(self.err("expected ',' or '}'")),
            }
        }
    }

    fn string(&mut self) -> Result<String, ImportMapError> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(&b) = self.bytes.get(self.pos) else {
                return Err(self.err("unterminated string"));
            };
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos + 1)
                        .ok_or_else(|| self.err("dangling escape"))?;
                    self.pos += 2;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self
                                .src
                                .get(self.pos..self.pos + 4)
                                .ok_or_else(|| self.err("short \\u escape"))?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| self.err("invalid \\u escape"))?;
                            self.pos += 4;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        _ => return Err(self.err("invalid escape")),
                    }
                }
                _ => {
                    let ch = self.src[self.pos..].chars().next().unwrap_or('\u{fffd}');
                    self.pos += ch.len_utf8();
                    out.push(ch);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(base: &str, rel: &str) -> Option<String> {
        let origin = "https://site.test";
        if rel.starts_with('/') {
            return Some(format!("{origin}{rel}"));
        }
        let dir = &base[..=base.rfind('/')?];
        Some(format!("{dir}{}", rel.trim_start_matches("./")))
    }

    #[test]
    fn bare_and_prefix_specifiers_map_to_urls() {
        let mut map = ImportMap::default();
        let added = map
            .merge_json(
                r#"{"imports":{"react":"https://cdn.test/react-1.js","lib/":"/assets/lib/","bad/":"/x.js"}}"#,
                "https://site.test/page",
                join,
            )
            .unwrap();
        assert_eq!(added, 2, "a prefix key whose address lacks '/' is dropped");
        let r = "https://site.test/app.js";
        assert_eq!(
            map.resolve("react", None, r).as_deref(),
            Some("https://cdn.test/react-1.js")
        );
        assert_eq!(
            map.resolve("lib/a/b.js", None, r).as_deref(),
            Some("https://site.test/assets/lib/a/b.js")
        );
        assert_eq!(map.resolve("vue", None, r), None);
    }

    #[test]
    fn scopes_win_over_top_level_imports_for_matching_referrers() {
        let mut map = ImportMap::default();
        map.merge_json(
            r#"{"imports":{"x":"/x1.js"},"scopes":{"/legacy/":{"x":"/x0.js"}}}"#,
            "https://site.test/",
            join,
        )
        .unwrap();
        assert_eq!(
            map.resolve("x", None, "https://site.test/legacy/a.js")
                .as_deref(),
            Some("https://site.test/x0.js")
        );
        assert_eq!(
            map.resolve("x", None, "https://site.test/new/a.js")
                .as_deref(),
            Some("https://site.test/x1.js")
        );
    }

    #[test]
    fn earlier_maps_win_and_malformed_json_is_refused() {
        let mut map = ImportMap::default();
        map.merge_json(r#"{"imports":{"a":"/1.js"}}"#, "https://site.test/", join)
            .unwrap();
        map.merge_json(r#"{"imports":{"a":"/2.js"}}"#, "https://site.test/", join)
            .unwrap();
        assert_eq!(
            map.resolve("a", None, "https://site.test/").as_deref(),
            Some("https://site.test/1.js")
        );
        assert!(map
            .merge_json("{\"imports\":", "https://site.test/", join)
            .is_err());
        assert!(map.merge_json("[]", "https://site.test/", join).is_err());
        let deep = format!("{}1{}", "{\"a\":".repeat(40), "}".repeat(40));
        assert!(map.merge_json(&deep, "https://site.test/", join).is_err());
    }
}
