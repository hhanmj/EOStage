//! Process-shared single-flight cache for resolved 302/307 presigned object-storage URLs.
//!
//! Enforces strict credential isolation: any cached direct URL pointing to third-party
//! object storage or outside the origin authentication domain MUST be fetched with an
//! uncredentialed client (no `Authorization` header and no cookie jar).

use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, NaiveDate, NaiveDateTime};
use reqwest::header::{HeaderMap, CACHE_CONTROL};
use reqwest::Url;

use crate::redirect_policy::{dns_domain_matches, same_origin};

/// Safety margin subtracted from explicit presigned URL TTLs so requests do not
/// expire mid-flight on high-RTT links.
pub const EARLY_EXPIRY_MARGIN: Duration = Duration::from_secs(90);

/// Conservative fallback TTL when a redirected URL exposes no explicit expiry parameter.
pub const CONSERVATIVE_DEFAULT_TTL: Duration = Duration::from_secs(180);

/// Maximum accepted TTL (`7 days`) for any presigned URL or `Cache-Control` directive,
/// guarding against malformed timestamps or clock skew.
pub const MAX_PRESIGNED_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

/// Short negative-cache window preventing waiting Followers from stampeding an origin
/// after the single-flight Leader hits a terminal 401/403 rejection.
const AUTH_FAILURE_WAVE_WINDOW: Duration = Duration::from_secs(15);

/// Upper bound on cached presigned URL entries kept in process memory.
const MAX_CACHE_ENTRIES: usize = 256;

/// Wait slice used while sibling callers wait for an in-flight resolve or 401/403 re-sign.
const SINGLE_FLIGHT_WAIT_SLICE: Duration = Duration::from_millis(50);

/// Third-party cloud object-storage / CDN domain suffixes that must NEVER receive
/// origin `Authorization` headers or session cookies.
const THIRD_PARTY_OBJECT_STORAGE_DOMAINS: &[&str] = &[
    "amazonaws.com",
    "cloudfront.net",
    "blob.core.windows.net",
    "googleapis.com",
];

/// Cache key combining canonical source URL and caller scope (e.g. auth profile / account scope).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PresignedCacheKey {
    pub canonical_source_url: String,
    pub scope: String,
}

impl PresignedCacheKey {
    pub fn new(source_url: &Url, scope: &str) -> Self {
        Self {
            canonical_source_url: source_url.as_str().to_owned(),
            scope: scope.to_owned(),
        }
    }
}

/// Cached direct object-storage URL together with metadata and monotonic generation.
#[derive(Debug, Clone)]
pub struct CachedPresignedUrl {
    pub direct_url: Url,
    pub expires_at: SystemTime,
    pub etag: Option<String>,
    pub total_length: Option<u64>,
    pub generation: u64,
}

impl CachedPresignedUrl {
    pub fn is_fresh_at(&self, now: SystemTime) -> bool {
        now < self.expires_at
    }
}

/// Returns `true` when `url` targets a third-party object-storage or CDN domain.
pub fn is_third_party_object_storage_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    THIRD_PARTY_OBJECT_STORAGE_DOMAINS
        .iter()
        .any(|suffix| dns_domain_matches(host, suffix))
}

/// Returns `true` when redirecting from `initial_url` to `target_url` must strip
/// origin `Authorization` and `Cookie` headers and use the uncredentialed client.
pub fn should_strip_credentials_on_redirect(
    initial_url: &Url,
    target_url: &Url,
    auth_domain_allows_redirect: impl FnOnce(&Url, &Url) -> bool,
) -> bool {
    if is_third_party_object_storage_host(target_url) {
        return true;
    }
    if same_origin(initial_url, target_url) {
        return false;
    }
    !auth_domain_allows_redirect(initial_url, target_url)
}

/// Parses an effective early-expiry instant for a presigned direct URL.
///
/// Supports:
/// - AWS SigV4 (`X-Amz-Date` + `X-Amz-Expires`)
/// - Azure SAS (`se=`)
/// - CloudFront (`Expires=`)
/// - HTTP `Cache-Control: max-age=<secs>`
///
/// Subtracts [`EARLY_EXPIRY_MARGIN`] (`90s`) from explicit expiries and falls back
/// to `now + CONSERVATIVE_DEFAULT_TTL` (`180s`) when no explicit TTL is present.
pub fn parse_presigned_url_expiry(
    direct_url: &Url,
    headers: &HeaderMap,
    now: SystemTime,
) -> SystemTime {
    if let Some(raw_exp) = parse_aws_sigv4_expiry(direct_url)
        .or_else(|| parse_azure_sas_expiry(direct_url))
        .or_else(|| parse_cloudfront_expires(direct_url))
    {
        let max_exp = now.checked_add(MAX_PRESIGNED_TTL).unwrap_or(now);
        let clamped_exp = raw_exp.min(max_exp);
        return subtract_margin_clamped(clamped_exp, EARLY_EXPIRY_MARGIN, now);
    }

    if let Some(max_age) = parse_cache_control_max_age(headers) {
        let clamped_age = max_age.min(MAX_PRESIGNED_TTL.as_secs());
        if let Some(raw_exp) = now.checked_add(Duration::from_secs(clamped_age)) {
            return subtract_margin_clamped(raw_exp, EARLY_EXPIRY_MARGIN, now);
        }
    }

    now.checked_add(CONSERVATIVE_DEFAULT_TTL).unwrap_or(now)
}

fn subtract_margin_clamped(raw_exp: SystemTime, margin: Duration, now: SystemTime) -> SystemTime {
    let adjusted = raw_exp
        .checked_sub(margin)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    if adjusted <= now {
        now
    } else {
        adjusted
    }
}

fn parse_aws_sigv4_expiry(url: &Url) -> Option<SystemTime> {
    let mut amz_date: Option<String> = None;
    let mut amz_expires: Option<String> = None;
    for (k, v) in url.query_pairs() {
        if k.eq_ignore_ascii_case("X-Amz-Date") && amz_date.is_none() {
            amz_date = Some(v.into_owned());
        } else if k.eq_ignore_ascii_case("X-Amz-Expires") && amz_expires.is_none() {
            amz_expires = Some(v.into_owned());
        }
    }
    let start = NaiveDateTime::parse_from_str(&amz_date?, "%Y%m%dT%H%M%SZ")
        .ok()?
        .and_utc()
        .timestamp();
    let ttl = amz_expires?.parse::<i64>().ok()?;
    if !(1..=604_800).contains(&ttl) {
        return None;
    }
    let exp_secs = u64::try_from(start.checked_add(ttl)?).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(exp_secs))
}

fn parse_azure_sas_expiry(url: &Url) -> Option<SystemTime> {
    let raw = url
        .query_pairs()
        .find_map(|(k, v)| k.eq_ignore_ascii_case("se").then(|| v.into_owned()))?;
    let trimmed = raw.trim();
    let ts = if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        dt.timestamp()
    } else if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%SZ") {
        ndt.and_utc().timestamp()
    } else if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        nd.and_hms_opt(0, 0, 0)?.and_utc().timestamp()
    } else {
        return None;
    };
    let exp_secs = u64::try_from(ts).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(exp_secs))
}

fn parse_cloudfront_expires(url: &Url) -> Option<SystemTime> {
    let raw = url
        .query_pairs()
        .find_map(|(k, v)| (k.eq_ignore_ascii_case("Expires")).then(|| v.into_owned()))?;
    let secs = raw.trim().parse::<u64>().ok()?;
    if secs == 0 {
        return None;
    }
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

fn parse_cache_control_max_age(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(CACHE_CONTROL)?.to_str().ok()?;
    for directive in value.split(',') {
        let trimmed = directive.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("max-age") {
                return v.trim().trim_matches('"').parse::<u64>().ok();
            }
        }
    }
    None
}

#[derive(Debug)]
struct CacheEntry {
    cached: Option<CachedPresignedUrl>,
    generation: u64,
    refreshing: bool,
    last_failed_generation: Option<u64>,
    last_failure_until: Option<Instant>,
    last_touched: SystemTime,
}

/// Resolution result returned by a single-flight Leader during 401/403 re-sign.
#[derive(Debug)]
pub enum ResignResolveResult<T> {
    Refreshed {
        direct_url: Url,
        headers: Box<HeaderMap>,
        etag: Option<String>,
        total_length: Option<u64>,
        payload: T,
    },
    /// Upstream origin rejected credentials (401/403): abort waiting Followers in this wave
    /// instead of waking them to stampede the origin serially.
    AuthRejected(T),
    /// Non-caching response (e.g. cancelled or transient): no fresh URL cached.
    NotCached(Option<T>),
}

/// Outcome observed by callers entering [`PresignedUrlCache::resign_on_auth_rejection_wave`].
#[derive(Debug)]
pub enum ResignWaveOutcome<T> {
    /// This caller became Leader and received a payload directly from upstream.
    LeaderPayload(T),
    /// A fresh presigned URL is available (either just refreshed by Leader or reused by Follower).
    Refreshed(CachedPresignedUrl),
    /// The Leader for this `failed_generation` hit an origin 401/403; Followers abort immediately.
    WaveAuthRejected,
    /// Caller cancelled while waiting.
    Cancelled,
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<PresignedCacheKey, CacheEntry>,
}

/// Process-shared single-flight cache for presigned object-storage URLs.
pub struct PresignedUrlCache {
    inner: Mutex<CacheInner>,
    ready: Condvar,
}

impl Default for PresignedUrlCache {
    fn default() -> Self {
        Self::new()
    }
}

impl PresignedUrlCache {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(CacheInner::default()),
            ready: Condvar::new(),
        }
    }

    /// Returns a cached entry only if it has not reached its early-expiry margin.
    pub fn get_fresh(
        &self,
        key: &PresignedCacheKey,
        now: SystemTime,
    ) -> Option<CachedPresignedUrl> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.entries.get_mut(key)?;
        if let Some(cached) = &entry.cached {
            if cached.is_fresh_at(now) {
                entry.last_touched = now;
                return Some(cached.clone());
            }
            entry.cached = None;
        }
        None
    }

    /// Inserts or updates a cached presigned URL, advancing its monotonic generation.
    pub fn put(
        &self,
        key: PresignedCacheKey,
        direct_url: Url,
        headers: &HeaderMap,
        etag: Option<String>,
        total_length: Option<u64>,
        now: SystemTime,
    ) -> CachedPresignedUrl {
        let expires_at = parse_presigned_url_expiry(&direct_url, headers, now);
        self.put_with_expiry(key, direct_url, expires_at, etag, total_length, now)
    }

    /// Inserts or updates a cached presigned URL with an explicit expiry instant.
    pub fn put_with_expiry(
        &self,
        key: PresignedCacheKey,
        direct_url: Url,
        expires_at: SystemTime,
        etag: Option<String>,
        total_length: Option<u64>,
        now: SystemTime,
    ) -> CachedPresignedUrl {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::evict_if_full(&mut guard.entries, &key);
        let entry = guard.entries.entry(key).or_insert_with(|| CacheEntry {
            cached: None,
            generation: 0,
            refreshing: false,
            last_failed_generation: None,
            last_failure_until: None,
            last_touched: now,
        });
        entry.generation = entry.generation.saturating_add(1);
        entry.last_failed_generation = None;
        entry.last_failure_until = None;
        let cached = CachedPresignedUrl {
            direct_url,
            expires_at,
            etag,
            total_length,
            generation: entry.generation,
        };
        entry.cached = Some(cached.clone());
        entry.last_touched = now;
        self.ready.notify_all();
        cached
    }

    /// Clears a cached entry only if its generation matches `generation` (prevents wiping a newer URL).
    pub fn invalidate_if_generation(&self, key: &PresignedCacheKey, generation: u64) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.entries.get_mut(key) {
            if entry.cached.as_ref().map(|c| c.generation) == Some(generation) {
                entry.cached = None;
            }
        }
    }

    /// Clears all cached entries (e.g. when the active proxy route changes).
    pub fn clear(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entries.clear();
        self.ready.notify_all();
    }

    /// Clears cached entries whose `scope` contains `substring` (e.g. retired session fingerprint).
    pub fn invalidate_scope_containing(&self, substring: &str) {
        if substring.is_empty() {
            return;
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entries.retain(|k, _| !k.scope.contains(substring));
        self.ready.notify_all();
    }

    /// Single-flight 401/403 re-sign barrier with wave failure propagation.
    pub fn resign_on_auth_rejection_wave<F, T, E>(
        &self,
        key: &PresignedCacheKey,
        failed_generation: u64,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        resolver: F,
    ) -> Result<ResignWaveOutcome<T>, E>
    where
        F: FnOnce() -> Result<ResignResolveResult<T>, E>,
    {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if cancelled() || paused() {
                return Ok(ResignWaveOutcome::Cancelled);
            }
            let now = SystemTime::now();
            let mono_now = Instant::now();
            if let Some(entry) = guard.entries.get_mut(key) {
                if let Some(cached) = &entry.cached {
                    if cached.generation != failed_generation && cached.is_fresh_at(now) {
                        entry.last_touched = now;
                        return Ok(ResignWaveOutcome::Refreshed(cached.clone()));
                    }
                }
                if entry.last_failed_generation == Some(failed_generation)
                    && entry
                        .last_failure_until
                        .is_some_and(|until| mono_now < until)
                {
                    return Ok(ResignWaveOutcome::WaveAuthRejected);
                }
                if !entry.refreshing {
                    if entry.cached.as_ref().map(|c| c.generation) == Some(failed_generation) {
                        entry.cached = None;
                    }
                    entry.refreshing = true;
                    break;
                }
                let (next_guard, _) = self
                    .ready
                    .wait_timeout(guard, SINGLE_FLIGHT_WAIT_SLICE)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = next_guard;
                continue;
            }
            Self::evict_if_full(&mut guard.entries, key);
            guard.entries.insert(
                key.clone(),
                CacheEntry {
                    cached: None,
                    generation: 0,
                    refreshing: true,
                    last_failed_generation: None,
                    last_failure_until: None,
                    last_touched: now,
                },
            );
            break;
        }
        drop(guard);

        struct RefreshGuard<'a> {
            cache: &'a PresignedUrlCache,
            key: &'a PresignedCacheKey,
        }
        impl Drop for RefreshGuard<'_> {
            fn drop(&mut self) {
                let mut guard = self
                    .cache
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = guard.entries.get_mut(self.key) {
                    entry.refreshing = false;
                }
                self.cache.ready.notify_all();
            }
        }
        let _refresh_guard = RefreshGuard { cache: self, key };

        match resolver() {
            Ok(ResignResolveResult::Refreshed {
                direct_url,
                headers,
                etag,
                total_length,
                payload,
            }) => {
                let _ = self.put(
                    key.clone(),
                    direct_url,
                    &headers,
                    etag,
                    total_length,
                    SystemTime::now(),
                );
                Ok(ResignWaveOutcome::LeaderPayload(payload))
            }
            Ok(ResignResolveResult::AuthRejected(payload)) => {
                let mut guard = self
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = guard.entries.get_mut(key) {
                    entry.last_failed_generation = Some(failed_generation);
                    entry.last_failure_until = Some(Instant::now() + AUTH_FAILURE_WAVE_WINDOW);
                }
                Ok(ResignWaveOutcome::LeaderPayload(payload))
            }
            Ok(ResignResolveResult::NotCached(Some(payload))) => {
                Ok(ResignWaveOutcome::LeaderPayload(payload))
            }
            Ok(ResignResolveResult::NotCached(None)) => Ok(ResignWaveOutcome::Cancelled),
            Err(err) => {
                let mut guard = self
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = guard.entries.get_mut(key) {
                    entry.last_failed_generation = Some(failed_generation);
                    entry.last_failure_until = Some(Instant::now() + Duration::from_secs(2));
                }
                Err(err)
            }
        }
    }

    /// Single-flight fetch-or-resolve: only one caller executes `resolver` for `key` while
    /// concurrent siblings wait cancelably and reuse the resulting presigned URL.
    pub fn resolve_or_wait<F, E>(
        &self,
        key: &PresignedCacheKey,
        cancelled: &(dyn Fn() -> bool + Sync),
        resolver: F,
    ) -> Result<Option<CachedPresignedUrl>, E>
    where
        F: FnOnce() -> Result<Option<(Url, HeaderMap, Option<String>, Option<u64>)>, E>,
    {
        self.single_flight_resolve(key, None, cancelled, resolver)
    }

    /// Single-flight 401/403 re-sign barrier: when a cached direct URL at `failed_generation`
    /// is rejected, only ONE caller clears the stale URL and re-authenticates upstream while
    /// concurrent sibling workers wait for the fresh generation and resume seamlessly.
    pub fn resign_on_auth_rejection<F, E>(
        &self,
        key: &PresignedCacheKey,
        failed_generation: u64,
        cancelled: &(dyn Fn() -> bool + Sync),
        resolver: F,
    ) -> Result<Option<CachedPresignedUrl>, E>
    where
        F: FnOnce() -> Result<Option<(Url, HeaderMap, Option<String>, Option<u64>)>, E>,
    {
        self.single_flight_resolve(key, Some(failed_generation), cancelled, resolver)
    }

    fn single_flight_resolve<F, E>(
        &self,
        key: &PresignedCacheKey,
        failed_generation: Option<u64>,
        cancelled: &(dyn Fn() -> bool + Sync),
        resolver: F,
    ) -> Result<Option<CachedPresignedUrl>, E>
    where
        F: FnOnce() -> Result<Option<(Url, HeaderMap, Option<String>, Option<u64>)>, E>,
    {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if cancelled() {
                return Ok(None);
            }
            let now = SystemTime::now();
            if let Some(entry) = guard.entries.get_mut(key) {
                if let Some(cached) = &entry.cached {
                    let is_newer =
                        failed_generation.is_none_or(|failed| cached.generation != failed);
                    if is_newer && cached.is_fresh_at(now) {
                        entry.last_touched = now;
                        return Ok(Some(cached.clone()));
                    }
                }
                if let Some(failed) = failed_generation {
                    if entry.last_failed_generation == Some(failed)
                        && entry
                            .last_failure_until
                            .is_some_and(|until| Instant::now() < until)
                    {
                        return Ok(None);
                    }
                }
                if !entry.refreshing {
                    // Only the first caller seeing the stale generation invalidates it and re-signs.
                    if let Some(failed) = failed_generation {
                        if entry.cached.as_ref().map(|c| c.generation) == Some(failed) {
                            entry.cached = None;
                        }
                    } else if entry.cached.as_ref().is_some_and(|c| !c.is_fresh_at(now)) {
                        entry.cached = None;
                    }
                    entry.refreshing = true;
                    break;
                }
                let (next_guard, _) = self
                    .ready
                    .wait_timeout(guard, SINGLE_FLIGHT_WAIT_SLICE)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = next_guard;
                // After waking, if the leader finished without caching a fresh replacement
                // (e.g. returned Ok(None) or Err), retry leadership only if no fresh entry exists.
                continue;
            }
            Self::evict_if_full(&mut guard.entries, key);
            guard.entries.insert(
                key.clone(),
                CacheEntry {
                    cached: None,
                    generation: 0,
                    refreshing: true,
                    last_failed_generation: None,
                    last_failure_until: None,
                    last_touched: now,
                },
            );
            break;
        }
        drop(guard);

        struct RefreshGuard<'a> {
            cache: &'a PresignedUrlCache,
            key: &'a PresignedCacheKey,
        }
        impl Drop for RefreshGuard<'_> {
            fn drop(&mut self) {
                let mut guard = self
                    .cache
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = guard.entries.get_mut(self.key) {
                    entry.refreshing = false;
                }
                self.cache.ready.notify_all();
            }
        }
        let _refresh_guard = RefreshGuard { cache: self, key };

        let resolved = match resolver() {
            Ok(Some(v)) => v,
            Ok(None) => {
                if let Some(failed) = failed_generation {
                    let mut guard = self
                        .inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(entry) = guard.entries.get_mut(key) {
                        entry.last_failed_generation = Some(failed);
                        entry.last_failure_until = Some(Instant::now() + AUTH_FAILURE_WAVE_WINDOW);
                    }
                }
                return Ok(None);
            }
            Err(err) => {
                if let Some(failed) = failed_generation {
                    let mut guard = self
                        .inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(entry) = guard.entries.get_mut(key) {
                        entry.last_failed_generation = Some(failed);
                        entry.last_failure_until = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
                return Err(err);
            }
        };
        let (direct_url, headers, etag, total_length) = resolved;
        let now = SystemTime::now();
        let cached = self.put(key.clone(), direct_url, &headers, etag, total_length, now);
        Ok(Some(cached))
    }

    fn evict_if_full(
        entries: &mut HashMap<PresignedCacheKey, CacheEntry>,
        keep: &PresignedCacheKey,
    ) {
        if entries.len() < MAX_CACHE_ENTRIES || entries.contains_key(keep) {
            return;
        }
        if let Some(oldest_key) = entries
            .iter()
            .filter(|(_, e)| !e.refreshing)
            .min_by_key(|(_, e)| e.last_touched)
            .map(|(k, _)| k.clone())
        {
            entries.remove(&oldest_key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn parses_sigv4_sas_cloudfront_cache_control_and_default_ttl() {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600); // 2026-01-01T00:00:00Z
        let empty = HeaderMap::new();

        // AWS SigV4: 600s TTL minus 90s safety margin = +510s.
        let sigv4 = Url::parse(
            "https://bucket.s3.us-west-2.amazonaws.com/a.bin?X-Amz-Date=20260101T000000Z&X-Amz-Expires=600",
        )
        .unwrap();
        assert_eq!(
            parse_presigned_url_expiry(&sigv4, &empty, base),
            base + Duration::from_secs(510)
        );

        // Azure SAS: +3600s minus 90s margin = +3510s.
        let sas = Url::parse(
            "https://acct.blob.core.windows.net/c/a.tif?se=2026-01-01T01%3A00%3A00Z&sig=abc",
        )
        .unwrap();
        assert_eq!(
            parse_presigned_url_expiry(&sas, &empty, base),
            base + Duration::from_secs(3510)
        );

        // CloudFront Expires: +900s minus 90s margin = +810s.
        let cf = Url::parse(&format!(
            "https://d123.cloudfront.net/a.h5?Expires={}&Signature=xyz",
            1_767_225_600 + 900
        ))
        .unwrap();
        assert_eq!(
            parse_presigned_url_expiry(&cf, &empty, base),
            base + Duration::from_secs(810)
        );

        // Cache-Control max-age: 300s minus 90s margin = +210s.
        let plain = Url::parse("https://cdn.example.org/a.bin").unwrap();
        let mut cc_headers = HeaderMap::new();
        cc_headers.insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=300"),
        );
        assert_eq!(
            parse_presigned_url_expiry(&plain, &cc_headers, base),
            base + Duration::from_secs(210)
        );

        // No TTL -> conservative 180s default.
        assert_eq!(
            parse_presigned_url_expiry(&plain, &empty, base),
            base + CONSERVATIVE_DEFAULT_TTL
        );

        // Already within 90s margin -> treated as expired (`now`).
        let expiring_soon = Url::parse(
            "https://bucket.s3.us-west-2.amazonaws.com/a.bin?X-Amz-Date=20260101T000000Z&X-Amz-Expires=60",
        )
        .unwrap();
        assert_eq!(
            parse_presigned_url_expiry(&expiring_soon, &empty, base),
            base
        );
    }

    #[test]
    fn third_party_object_storage_always_strips_credentials() {
        let origin = Url::parse("https://datapool.asf.alaska.edu/granule.h5").unwrap();
        for target in [
            "https://bucket.s3.us-west-2.amazonaws.com/granule.h5?sig=1",
            "https://d1bctmng8vmwga.cloudfront.net/granule.h5?Expires=1",
            "https://mpc.blob.core.windows.net/sentinel/item.tif?se=2026",
            "https://storage.googleapis.com/gem15/tile.tif",
        ] {
            let parsed = Url::parse(target).unwrap();
            assert!(is_third_party_object_storage_host(&parsed));
            assert!(should_strip_credentials_on_redirect(
                &origin,
                &parsed,
                |_, _| true
            ));
        }
        let same_host = Url::parse("https://datapool.asf.alaska.edu/other.h5").unwrap();
        assert!(!should_strip_credentials_on_redirect(
            &origin,
            &same_host,
            |_, _| true
        ));
        let other_host = Url::parse("https://other.example.org/file.bin").unwrap();
        assert!(should_strip_credentials_on_redirect(
            &origin,
            &other_host,
            |_, _| false
        ));
    }

    #[test]
    fn single_flight_403_resign_runs_only_once_across_concurrent_workers() {
        let cache = Arc::new(PresignedUrlCache::new());
        let source = Url::parse("https://datapool.asf.alaska.edu/file.h5").unwrap();
        let key = PresignedCacheKey::new(&source, "earthdata");
        let stale = Url::parse("https://cdn.cloudfront.net/file.h5?v=1").unwrap();
        let fresh = Url::parse("https://cdn.cloudfront.net/file.h5?v=2").unwrap();

        let initial = cache.put(
            key.clone(),
            stale,
            &HeaderMap::new(),
            Some("\"etag-1\"".to_owned()),
            Some(1024),
            SystemTime::now(),
        );
        let resign_calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let cache = Arc::clone(&cache);
            let key = key.clone();
            let fresh = fresh.clone();
            let calls = Arc::clone(&resign_calls);
            handles.push(thread::spawn(move || {
                cache
                    .resign_on_auth_rejection::<_, ()>(&key, initial.generation, &|| false, || {
                        calls.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(40));
                        Ok(Some((
                            fresh,
                            HeaderMap::new(),
                            Some("\"etag-1\"".to_owned()),
                            Some(1024),
                        )))
                    })
                    .unwrap()
                    .unwrap()
            }));
        }
        let results: Vec<CachedPresignedUrl> =
            handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(resign_calls.load(Ordering::SeqCst), 1);
        for res in results {
            assert_eq!(
                res.direct_url.as_str(),
                "https://cdn.cloudfront.net/file.h5?v=2"
            );
            assert_eq!(res.generation, initial.generation + 1);
        }
    }

    #[test]
    fn sas_case_insensitive_and_ttl_capped_at_seven_days() {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        let empty = HeaderMap::new();
        let sas_upper = Url::parse(
            "https://acct.blob.core.windows.net/c/a.tif?SE=2026-01-01T01%3A00%3A00Z&sig=abc",
        )
        .unwrap();
        assert_eq!(
            parse_presigned_url_expiry(&sas_upper, &empty, base),
            base + Duration::from_secs(3510)
        );
        let far_future = Url::parse(&format!(
            "https://d123.cloudfront.net/a.h5?Expires={}",
            1_767_225_600 + 365 * 24 * 3600
        ))
        .unwrap();
        assert_eq!(
            parse_presigned_url_expiry(&far_future, &empty, base),
            base + MAX_PRESIGNED_TTL - EARLY_EXPIRY_MARGIN
        );
        let mut huge_cc = HeaderMap::new();
        huge_cc.insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=999999999"),
        );
        assert_eq!(
            parse_presigned_url_expiry(
                &Url::parse("https://cdn.example.org/a.bin").unwrap(),
                &huge_cc,
                base,
            ),
            base + MAX_PRESIGNED_TTL - EARLY_EXPIRY_MARGIN
        );
    }

    #[test]
    fn resign_wave_propagates_origin_401_without_follower_stampede() {
        let cache = Arc::new(PresignedUrlCache::new());
        let source = Url::parse("https://datapool.asf.alaska.edu/file.h5").unwrap();
        let key = PresignedCacheKey::new(&source, "asf_earthdata:p=1:a=1");
        let stale = Url::parse("https://cdn.cloudfront.net/file.h5?v=1").unwrap();
        let initial = cache.put(
            key.clone(),
            stale,
            &HeaderMap::new(),
            None,
            Some(1024),
            SystemTime::now(),
        );
        let origin_hits = Arc::new(AtomicUsize::new(0));
        let wave_rejects = Arc::new(AtomicUsize::new(0));
        let leader_hits = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..6 {
            let cache = Arc::clone(&cache);
            let key = key.clone();
            let origin_hits = Arc::clone(&origin_hits);
            let wave_rejects = Arc::clone(&wave_rejects);
            let leader_hits = Arc::clone(&leader_hits);
            handles.push(thread::spawn(move || {
                let outcome = cache
                    .resign_on_auth_rejection_wave::<_, u16, ()>(
                        &key,
                        initial.generation,
                        &|| false,
                        &|| false,
                        || {
                            origin_hits.fetch_add(1, Ordering::SeqCst);
                            thread::sleep(Duration::from_millis(40));
                            Ok(ResignResolveResult::AuthRejected(401))
                        },
                    )
                    .unwrap();
                match outcome {
                    ResignWaveOutcome::LeaderPayload(401) => {
                        leader_hits.fetch_add(1, Ordering::SeqCst);
                    }
                    ResignWaveOutcome::WaveAuthRejected => {
                        wave_rejects.fetch_add(1, Ordering::SeqCst);
                    }
                    other => panic!("unexpected wave outcome: {other:?}"),
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(origin_hits.load(Ordering::SeqCst), 1);
        assert_eq!(leader_hits.load(Ordering::SeqCst), 1);
        assert_eq!(wave_rejects.load(Ordering::SeqCst), 5);
    }
}
