//! `localStorage`, `sessionStorage` and `document.cookie`.

use super::*;

impl ScriptContext {
    /// Installs host callbacks for reading and writing `document.cookie` partitioned by origin.
    pub fn set_cookie_bridge(&mut self, read: CookieReadFn, write: CookieWriteFn) {
        self.cookie_bridge = HostCookieBridge(Some((read, write)));
    }

    /// Returns a cloned origin-partitioned snapshot of `localStorage` entries.
    #[must_use]
    pub fn local_storage_snapshot(&self) -> HashMap<String, Vec<(String, String)>> {
        self.local_storage.clone()
    }

    /// Restores `localStorage` entries from a previously captured origin-partitioned snapshot.
    pub fn set_local_storage_snapshot(&mut self, snapshot: HashMap<String, Vec<(String, String)>>) {
        self.local_storage = snapshot;
    }

    /// Returns a cloned origin-partitioned snapshot of `sessionStorage` entries.
    #[must_use]
    pub fn session_storage_snapshot(&self) -> HashMap<String, Vec<(String, String)>> {
        self.session_storage.clone()
    }

    /// Restores `sessionStorage` entries from a previously captured origin-partitioned snapshot.
    pub fn set_session_storage_snapshot(
        &mut self,
        snapshot: HashMap<String, Vec<(String, String)>>,
    ) {
        self.session_storage = snapshot;
    }

    pub(super) fn storage_map(&self, is_local: bool) -> &HashMap<String, Vec<(String, String)>> {
        if is_local {
            &self.local_storage
        } else {
            &self.session_storage
        }
    }

    pub(super) fn storage_map_mut(
        &mut self,
        is_local: bool,
    ) -> &mut HashMap<String, Vec<(String, String)>> {
        if is_local {
            &mut self.local_storage
        } else {
            &mut self.session_storage
        }
    }

    pub(crate) fn storage_method_fn(&self, name: &str) -> Option<usize> {
        self.host_fns
            .storage_methods
            .iter()
            .find(|&&(method, _)| method == name)
            .map(|&(_, id)| id)
    }

    pub(crate) fn storage_get(&self, is_local: bool, key: &str) -> Option<String> {
        self.storage_map(is_local)
            .get(&self.origin)
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
            })
    }

    pub(crate) fn storage_len(&self, is_local: bool) -> usize {
        self.storage_map(is_local)
            .get(&self.origin)
            .map_or(0, Vec::len)
    }

    pub(crate) fn storage_key(&self, is_local: bool, idx: usize) -> Option<String> {
        self.storage_map(is_local)
            .get(&self.origin)
            .and_then(|entries| entries.get(idx))
            .map(|(k, _)| k.clone())
    }

    pub(crate) fn storage_remove(&mut self, is_local: bool, key: &str) {
        let origin = self.origin.clone();
        let map = self.storage_map_mut(is_local);
        if let Some(entries) = map.get_mut(&origin) {
            entries.retain(|(k, _)| k != key);
            if entries.is_empty() {
                map.remove(&origin);
            }
        }
    }

    pub(crate) fn storage_clear(&mut self, is_local: bool) {
        let origin = self.origin.clone();
        self.storage_map_mut(is_local).remove(&origin);
    }

    pub(crate) fn storage_set(
        &mut self,
        is_local: bool,
        key: String,
        value: String,
    ) -> Result<(), LumenError> {
        for len in [key.len(), value.len()] {
            if let Err(violation) =
                check_limit(LimitKind::StringBytes, len, self.limits.max_string_bytes)
            {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
        }

        let origin = self.origin.clone();
        let max_entries = self.limits.max_storage_entries;
        let max_bytes = self.limits.max_storage_bytes;
        let (existing_idx, existing_count, next_bytes) = {
            let map = self.storage_map(is_local);
            if let Some(entries) = map.get(&origin) {
                let idx = entries.iter().position(|(k, _)| k == &key);
                let total = if let Some(found_idx) = idx {
                    entries
                        .iter()
                        .enumerate()
                        .map(|(i, (k, v))| {
                            if i == found_idx {
                                key.len().saturating_add(value.len())
                            } else {
                                k.len().saturating_add(v.len())
                            }
                        })
                        .fold(0usize, usize::saturating_add)
                } else {
                    entries
                        .iter()
                        .map(|(k, v)| k.len().saturating_add(v.len()))
                        .fold(0usize, usize::saturating_add)
                        .saturating_add(key.len())
                        .saturating_add(value.len())
                };
                (idx, entries.len(), total)
            } else {
                (None, 0, key.len().saturating_add(value.len()))
            }
        };

        if existing_idx.is_none() {
            if let Err(violation) = check_limit(
                LimitKind::StorageEntries,
                existing_count.saturating_add(1),
                max_entries,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
        }

        if let Err(violation) = check_limit(LimitKind::StorageBytes, next_bytes, max_bytes) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        self.alloc_heap(key.len().saturating_add(value.len()).saturating_add(24))?;
        let entries = self.storage_map_mut(is_local).entry(origin).or_default();
        if let Some(idx) = existing_idx {
            entries[idx].1 = value;
        } else {
            entries.push((key, value));
        }
        Ok(())
    }

    pub(crate) fn read_cookie(&self) -> String {
        if let Some((read, _)) = &self.cookie_bridge.0 {
            return read(&self.origin);
        }
        self.cookies
            .get(&self.origin)
            .map_or_else(String::new, |entries| {
                entries
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
    }

    pub(crate) fn write_cookie(&mut self, raw: &str) -> Result<(), LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::CookieBytes,
            raw.len(),
            self.limits.max_cookie_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        if raw.chars().any(char::is_control) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "INVALID_COOKIE",
                "cookie string contains control characters",
            ));
        }
        if let Some((_, write)) = self.cookie_bridge.0.clone() {
            return write(&self.origin, raw);
        }

        let mut parts = raw.split(';');
        let first = parts.next().unwrap_or("");
        let Some((raw_name, raw_val)) = first.split_once('=') else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "INVALID_COOKIE",
                "cookie assignment must be in name=value format",
            ));
        };
        let name = raw_name.trim();
        let value = raw_val.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "INVALID_COOKIE",
                "cookie name must be non-empty without whitespace",
            ));
        }

        let mut remove = false;
        for attr in parts {
            let trimmed = attr.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("httponly") {
                continue;
            }
            if let Some((ak, av)) = trimmed.split_once('=') {
                if ak.trim().eq_ignore_ascii_case("max-age") {
                    if let Ok(secs) = av.trim().parse::<i64>() {
                        if secs <= 0 {
                            remove = true;
                        }
                    }
                }
            }
        }

        let origin = self.origin.clone();
        if remove {
            if let Some(entries) = self.cookies.get_mut(&origin) {
                entries.retain(|(k, _)| k != name);
                if entries.is_empty() {
                    self.cookies.remove(&origin);
                }
            }
            return Ok(());
        }

        let (existing_idx, existing_count) = match self.cookies.get(&origin) {
            Some(entries) => (entries.iter().position(|(k, _)| k == name), entries.len()),
            None => (None, 0),
        };
        if existing_idx.is_none() {
            if let Err(violation) = check_limit(
                LimitKind::CookiesPerOrigin,
                existing_count.saturating_add(1),
                self.limits.max_cookies_per_origin,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
        }

        self.alloc_heap(name.len().saturating_add(value.len()).saturating_add(24))?;
        let entries = self.cookies.entry(origin).or_default();
        if let Some(idx) = existing_idx {
            entries[idx].1 = value.to_owned();
        } else {
            entries.push((name.to_owned(), value.to_owned()));
        }
        Ok(())
    }
}
