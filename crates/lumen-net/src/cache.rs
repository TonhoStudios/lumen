#![forbid(unsafe_code)]

//! Bounded HTTP response cache supporting `Cache-Control` (`no-store`, `no-cache`, `max-age`)
//! and conditional `ETag` / `304 Not Modified` revalidation.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::http::HttpResponse;

/// Metadata tracked for a cached HTTP `GET` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntryMeta {
    pub url: String,
    pub stored_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub no_store: bool,
    pub etag: Option<String>,
    pub body_bytes: usize,
}

#[derive(Debug, Clone)]
struct CachedEntry {
    meta: CacheEntryMeta,
    response: HttpResponse,
}

/// Bounded in-memory HTTP cache keyed by canonical URL.
#[derive(Debug, Clone, Default)]
pub struct HttpCache {
    entries: Vec<CachedEntry>,
}

impl HttpCache {
    /// Creates an empty HTTP cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of cached entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no entries are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the total cached response body bytes across all entries.
    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.entries.iter().map(|e| e.meta.body_bytes).sum()
    }

    /// Returns metadata for the cached entry matching `url`, if present.
    #[must_use]
    pub fn meta(&self, url: &str) -> Option<&CacheEntryMeta> {
        self.entries
            .iter()
            .find(|e| e.meta.url == url)
            .map(|e| &e.meta)
    }

    /// Clears all cached entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns a fresh cached response for `url` at `now_ms`, or `None` if absent or stale.
    #[must_use]
    pub fn lookup_fresh(&self, url: &str, now_ms: u64) -> Option<&HttpResponse> {
        let entry = self.entries.iter().find(|e| e.meta.url == url)?;
        if entry.meta.no_store {
            return None;
        }
        let expires_at = entry.meta.expires_at_ms?;
        if now_ms < expires_at {
            Some(&entry.response)
        } else {
            None
        }
    }

    /// Returns the cached `ETag` for `url`, if one is stored for conditional revalidation.
    #[must_use]
    pub fn etag_for(&self, url: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| e.meta.url == url)
            .and_then(|e| e.meta.etag.as_deref())
    }

    /// Stores a `GET` response for `url`, enforcing `Cache-Control` and [`ResourceLimits`].
    pub fn store(
        &mut self,
        url: &str,
        response: HttpResponse,
        now_ms: u64,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        if !(200..300).contains(&response.status) {
            return Ok(());
        }

        let directives = parse_cache_directives(&response.headers, now_ms);
        if directives.no_store {
            self.remove_url(url);
            return Ok(());
        }

        check_limit(
            LimitKind::HttpCacheEntries,
            1,
            limits.max_http_cache_entries,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Net,
                violation.kind.as_str(),
                violation.to_string(),
            )
        })?;

        let body_bytes = response.body.len();
        check_limit(
            LimitKind::HttpCacheBytes,
            body_bytes,
            limits.max_http_cache_bytes,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Net,
                violation.kind.as_str(),
                violation.to_string(),
            )
        })?;

        self.remove_url(url);

        while self.entries.len() >= limits.max_http_cache_entries
            || self.total_bytes().saturating_add(body_bytes) > limits.max_http_cache_bytes
        {
            if self.entries.is_empty() {
                break;
            }
            self.entries.remove(0);
        }

        let meta = CacheEntryMeta {
            url: url.to_string(),
            stored_at_ms: now_ms,
            expires_at_ms: directives.expires_at_ms,
            no_store: false,
            etag: directives.etag,
            body_bytes,
        };
        self.entries.push(CachedEntry { meta, response });
        Ok(())
    }

    /// Revalidates a cached entry using a `304 Not Modified` response, merging updated headers
    /// and freshness metadata while returning the refreshed cached [`HttpResponse`].
    pub fn revalidate_not_modified(
        &mut self,
        url: &str,
        not_modified_response: &HttpResponse,
        now_ms: u64,
        limits: &ResourceLimits,
    ) -> Option<HttpResponse> {
        if not_modified_response.status != 304 {
            return None;
        }

        let idx = self.entries.iter().position(|e| e.meta.url == url)?;
        let directives_304 = parse_cache_directives(&not_modified_response.headers, now_ms);
        if directives_304.no_store {
            self.entries.remove(idx);
            return None;
        }

        if limits.max_http_cache_entries == 0
            || self.entries[idx].meta.body_bytes > limits.max_http_cache_bytes
        {
            self.entries.remove(idx);
            return None;
        }

        let entry = &mut self.entries[idx];
        merge_response_headers(&mut entry.response.headers, &not_modified_response.headers);
        let merged_directives = parse_cache_directives(&entry.response.headers, now_ms);
        entry.meta.stored_at_ms = now_ms;
        entry.meta.expires_at_ms = merged_directives.expires_at_ms;
        if let Some(new_etag) = merged_directives.etag {
            entry.meta.etag = Some(new_etag);
        }

        Some(entry.response.clone())
    }

    fn remove_url(&mut self, url: &str) {
        self.entries.retain(|e| e.meta.url != url);
    }
}

struct ParsedCacheDirectives {
    no_store: bool,
    expires_at_ms: Option<u64>,
    etag: Option<String>,
}

fn parse_cache_directives(headers: &[(String, String)], now_ms: u64) -> ParsedCacheDirectives {
    let mut no_store = false;
    let mut no_cache = false;
    let mut max_age_secs: Option<u64> = None;
    let mut etag: Option<String> = None;

    for (name, value) in headers {
        if name.eq_ignore_ascii_case("cache-control") {
            for raw_dir in value.split(',') {
                let dir = raw_dir.trim();
                if dir.eq_ignore_ascii_case("no-store") {
                    no_store = true;
                } else if dir.eq_ignore_ascii_case("no-cache") {
                    no_cache = true;
                } else if let Some((k, v)) = dir.split_once('=') {
                    if k.trim().eq_ignore_ascii_case("max-age") {
                        let cleaned = v.trim().trim_matches('"');
                        if let Ok(secs) = cleaned.parse::<u64>() {
                            max_age_secs = Some(secs);
                        }
                    }
                }
            }
        } else if name.eq_ignore_ascii_case("etag") {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                etag = Some(trimmed.to_string());
            }
        }
    }

    let expires_at_ms = if no_cache {
        Some(now_ms)
    } else {
        max_age_secs.map(|secs| now_ms.saturating_add(secs.saturating_mul(1000)))
    };

    ParsedCacheDirectives {
        no_store,
        expires_at_ms,
        etag,
    }
}

fn merge_response_headers(existing: &mut Vec<(String, String)>, updates: &[(String, String)]) {
    for (upd_name, upd_val) in updates {
        if let Some(slot) = existing
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(upd_name))
        {
            slot.1 = upd_val.clone();
        } else {
            existing.push((upd_name.clone(), upd_val.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};
    use lumen_limits::ResourceLimits;

    use crate::url::ParsedUrl;

    use super::*;

    fn make_response(
        url: &str,
        status: u16,
        headers: Vec<(&str, &str)>,
        body: &[u8],
        limits: &ResourceLimits,
    ) -> HttpResponse {
        HttpResponse {
            final_url: ParsedUrl::parse(url, limits).unwrap(),
            status,
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: body.to_vec(),
            referrer: None,
        }
    }

    #[test]
    fn caches_max_age_skips_no_store_and_revalidates_304() {
        let _scope = ScopedThreadLogDir::new_temp("http_cache_basic");
        let limits = ResourceLimits::strict_for_tests();
        let mut cache = HttpCache::new();
        let url = "https://example.com/app.js";

        // no-store is never cached.
        let no_store_resp = make_response(
            url,
            200,
            vec![
                ("Cache-Control", "no-store, max-age=600"),
                ("ETag", "\"v0\""),
            ],
            b"secret",
            &limits,
        );
        cache.store(url, no_store_resp, 1_000, &limits).unwrap();
        assert!(cache.is_empty());
        assert!(cache.lookup_fresh(url, 1_000).is_none());
        assert_eq!(cache.etag_for(url), None);

        // max-age=10 + ETag is fresh for 10s, then stale, then revalidated by 304.
        let resp = make_response(
            url,
            200,
            vec![("Cache-Control", "max-age=10"), ("ETag", "\"v1\"")],
            b"console.log('v1');",
            &limits,
        );
        cache.store(url, resp, 10_000, &limits).unwrap();
        assert_eq!(cache.len(), 1);
        assert!(cache.lookup_fresh(url, 15_000).is_some());
        assert!(cache.lookup_fresh(url, 20_000).is_none());
        assert_eq!(cache.etag_for(url), Some("\"v1\""));

        let resp_304 = make_response(
            url,
            304,
            vec![("Cache-Control", "max-age=30"), ("ETag", "\"v2\"")],
            b"",
            &limits,
        );
        let refreshed = cache
            .revalidate_not_modified(url, &resp_304, 25_000, &limits)
            .expect("304 should refresh cached response");
        assert_eq!(refreshed.status, 200);
        assert_eq!(refreshed.body, b"console.log('v1');");
        assert_eq!(cache.etag_for(url), Some("\"v2\""));
        assert!(cache.lookup_fresh(url, 40_000).is_some());
        assert!(cache.lookup_fresh(url, 55_000).is_none());
    }

    #[test]
    fn enforces_http_cache_bytes_and_entries_limits_and_evicts_oldest() {
        let scope = ScopedThreadLogDir::new_temp("http_cache_limits");
        let limits = ResourceLimits::strict_for_tests();
        let mut cache = HttpCache::new();

        // Single oversized entry triggers LimitKind::HttpCacheBytes at ErrorTier::Medium.
        let oversized = make_response(
            "https://example.com/huge.bin",
            200,
            vec![("Cache-Control", "max-age=60")],
            &vec![b'x'; limits.max_http_cache_bytes + 1],
            &limits,
        );
        let err_bytes = cache
            .store("https://example.com/huge.bin", oversized, 1_000, &limits)
            .unwrap_err();
        assert_eq!(err_bytes.tier, ErrorTier::Medium);
        assert_eq!(err_bytes.subsystem, Subsystem::Net);
        assert_eq!(err_bytes.code, "HTTP_CACHE_BYTES");
        assert!(cache.is_empty());

        // Zero entry capacity triggers LimitKind::HttpCacheEntries at ErrorTier::Medium.
        let zero_entry_limits = ResourceLimits {
            max_http_cache_entries: 0,
            ..limits
        };
        let small = make_response(
            "https://example.com/small.txt",
            200,
            vec![("Cache-Control", "max-age=60")],
            b"ok",
            &limits,
        );
        let err_entries = cache
            .store(
                "https://example.com/small.txt",
                small,
                1_000,
                &zero_entry_limits,
            )
            .unwrap_err();
        assert_eq!(err_entries.tier, ErrorTier::Medium);
        assert_eq!(err_entries.subsystem, Subsystem::Net);
        assert_eq!(err_entries.code, "HTTP_CACHE_ENTRIES");

        // Eviction caps entry count deterministically at max_http_cache_entries.
        for i in 0..=limits.max_http_cache_entries {
            let item_url = format!("https://example.com/item-{i}.txt");
            let item_resp = make_response(
                &item_url,
                200,
                vec![("Cache-Control", "max-age=60")],
                b"data",
                &limits,
            );
            cache.store(&item_url, item_resp, 2_000, &limits).unwrap();
        }
        assert_eq!(cache.len(), limits.max_http_cache_entries);
        assert!(cache
            .lookup_fresh("https://example.com/item-0.txt", 2_000)
            .is_none());
        assert!(cache
            .lookup_fresh(
                &format!(
                    "https://example.com/item-{}.txt",
                    limits.max_http_cache_entries
                ),
                2_000
            )
            .is_some());

        let med_log = std::fs::read_to_string(scope.path().join("medium.jsonl")).unwrap();
        assert!(med_log.contains("HTTP_CACHE_BYTES"));
        assert!(med_log.contains("HTTP_CACHE_ENTRIES"));
    }
}
