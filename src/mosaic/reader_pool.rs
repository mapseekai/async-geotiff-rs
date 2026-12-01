//! URL-keyed cache of opened `CogReader`s. Opening a COG = an HTTP range
//! read of the TIFF footer + IFD parse; the same COG is reused by many
//! adjacent tiles, so cache the opened reader keyed by its address.
//!
//! Readers in the pool share one [`BlockCache`] capacity for resident decoded
//! blocks. Readers that reopen the same asset can reuse its cached blocks.
//! Active work uses a separate [`crate::work_budget::WorkBudget`].

use std::sync::Arc;

use object_store::ObjectStore;

use crate::blocking::CpuLimiter;
use crate::error::{AgError, AgResult};
use crate::io::{BlockCache, BlockCacheConfig, CogReader, ReaderConfig};

use super::http_policy::{checked_http_store, HttpAccessPolicy};

/// How a mosaic reaches its assets. The two modes are mutually exclusive per
/// pool: HTTP (each asset key is an HTTP URL, the default) or one
/// caller-injected `object_store` backend (each key is then a *decoded object
/// key* within that single store — single server, single bucket; credentials
/// and endpoint are the caller's concern, never held by the library).
#[non_exhaustive]
#[derive(Clone, Debug, Default)]
pub enum Backend {
    /// Open each asset over HTTP(S); asset keys are full URLs.
    #[default]
    Http,
    /// Open every asset through this `object_store` backend (S3/MinIO/local/…);
    /// asset keys are decoded object keys, e.g. `"scenes/2026/tile.tif"`.
    Store(Arc<dyn ObjectStore>),
}

fn redact_http_url(raw_url: &str) -> String {
    let Ok(mut url) = url::Url::parse(raw_url) else {
        return "<invalid HTTP URL>".into();
    };
    if !matches!(url.scheme(), "http" | "https")
        || url.set_password(None).is_err()
        || url.set_username("").is_err()
    {
        return "<invalid HTTP URL>".into();
    }
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

fn format_open_error(key: &str, is_http: bool, error: &AgError) -> AgError {
    if let Some(resource) = crate::io::snapshot::resource_error(error) {
        return resource;
    }
    if is_http {
        // Transport errors can contain normalized URLs that literal replacement misses.
        AgError::Mosaic(format!(
            "open asset {}: HTTP asset open failed",
            redact_http_url(key)
        ))
    } else {
        AgError::Mosaic(format!("open asset {key}: {error}"))
    }
}

static NEXT_POOL_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Clone)]
pub struct ReaderPool {
    work_budget: crate::work_budget::WorkBudget,
    namespace: u64,
    read_limiter: Arc<tokio::sync::Semaphore>,
    cache: moka::future::Cache<(String, String), Arc<CogReader>>,
    block_cache: BlockCache,
    /// One CPU-job limiter shared by every reader the pool opens, so the whole
    /// mosaic (all assets + their tilers + the final composite render) is bound
    /// to a single CPU budget instead of N independent per-reader semaphores.
    cpu: CpuLimiter,
    backend: Backend,
    /// SSRF guard applied to HTTP asset URLs before they are opened. Ignored
    /// for [`Backend::Store`] (keys there are object keys, not URLs, within a
    /// caller-controlled store).
    http_policy: HttpAccessPolicy,
}

/// Builds a [`ReaderPool`]. Both knobs are optional: the default backend is
/// [`Backend::Http`] and the default block cache is a fresh
/// `BlockCache::new(BlockCacheConfig::default())` private to this pool.
pub struct ReaderPoolBuilder {
    work_budget: crate::work_budget::WorkBudget,
    capacity: u64,
    block_cache: Option<BlockCache>,
    backend: Backend,
    http_policy: HttpAccessPolicy,
}

impl ReaderPoolBuilder {
    /// Share active working-buffer accounting with mosaic/tiler work.
    pub fn work_budget(mut self, budget: crate::work_budget::WorkBudget) -> Self {
        self.work_budget = budget;
        self
    }

    /// Use a caller-supplied shared [`BlockCache`], so the pool's decoded
    /// blocks live in (and are bounded by) the same cache the caller can
    /// observe via [`BlockCache::stats`] and share with other readers
    /// (entries remain isolated by pool namespace).
    pub fn block_cache(mut self, block_cache: BlockCache) -> Self {
        self.block_cache = Some(block_cache);
        self
    }

    /// How assets are opened — see [`Backend`]. With [`Backend::Store`], each
    /// key passed to [`ReaderPool::get_or_open`] is a *decoded object key*
    /// within that single store (e.g. `"scenes/2026/tile.tif"`), not an HTTP
    /// URL. The library never holds credentials — wire them into the store.
    pub fn backend(mut self, backend: Backend) -> Self {
        self.backend = backend;
        self
    }

    /// SSRF policy for HTTP asset URLs — see [`HttpAccessPolicy`]. The default
    /// ([`HttpAccessPolicy::default`]) blocks loopback and link-local (the
    /// cloud-metadata endpoint) while allowing private ranges and plaintext
    /// HTTP for internal object stores.
    pub fn http_policy(mut self, policy: HttpAccessPolicy) -> Self {
        self.http_policy = policy;
        self
    }

    pub fn build(self) -> ReaderPool {
        ReaderPool {
            work_budget: self.work_budget,
            namespace: NEXT_POOL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            read_limiter: Arc::new(tokio::sync::Semaphore::new(8)),
            cache: moka::future::Cache::new(self.capacity),
            block_cache: self
                .block_cache
                .unwrap_or_else(|| BlockCache::new(BlockCacheConfig::default())),
            cpu: CpuLimiter::default(),
            backend: self.backend,
            http_policy: self.http_policy,
        }
    }
}

impl ReaderPool {
    /// Start building a pool that keeps at most `capacity` opened readers.
    pub fn builder(capacity: u64) -> ReaderPoolBuilder {
        ReaderPoolBuilder {
            work_budget: crate::work_budget::WorkBudget::global(),
            capacity,
            block_cache: None,
            backend: Backend::Http,
            http_policy: HttpAccessPolicy::default(),
        }
    }

    /// The shared block cache backing this pool.
    pub fn block_cache(&self) -> &BlockCache {
        &self.block_cache
    }

    /// The shared CPU-job limiter backing every reader in this pool. The mosaic
    /// final render acquires from it too, so all CPU work shares one budget.
    pub fn cpu_limiter(&self) -> &CpuLimiter {
        &self.cpu
    }

    /// Forget the cached reader so the next open discovers a fresh validator.
    /// Existing reader handles remain pinned to their original snapshot.
    pub async fn invalidate(&self, key: &str, source_id: &str) {
        self.cache
            .invalidate(&(key.to_owned(), source_id.to_owned()))
            .await;
    }

    /// Get the cached reader for `key`, opening it on first use. In HTTP mode
    /// `key` is an HTTP URL; in object_store mode it is a decoded object key
    /// within the injected store. Concurrent first-opens for
    /// the same `key` are coalesced by moka. The caller-supplied `source_id` is
    /// the immutable source version for this COG. Change it when bytes change.
    /// Cache identities also include the key and a private pool namespace;
    /// sharing a BlockCache shares its memory budget, not cross-pool entries.
    /// All readers share the pool's single [`BlockCache`] and [`CpuLimiter`].
    pub async fn get_or_open(&self, key: &str, source_id: &str) -> AgResult<Arc<CogReader>> {
        // Fast path: hits dominate in steady state (adjacent tiles reuse the
        // same COG), including its caller-supplied immutable version.
        let cache_key = (key.to_owned(), source_id.to_owned());
        if let Some(reader) = self.cache.get(&cache_key).await {
            return Ok(reader);
        }
        self.cache
            .try_get_with(cache_key, async {
                let config = ReaderConfig {
                    work_budget: self.work_budget.clone(),
                    redact_transport_errors: matches!(self.backend, Backend::Http),
                    source_id: format!(
                        "pool:{}:{}:{source_id}:{key}",
                        self.namespace,
                        source_id.len()
                    ),
                    block_cache: self.block_cache.clone(),
                    cpu_limiter: Some(self.cpu.clone()),
                    read_limiter: Some(self.read_limiter.clone()),
                    ..ReaderConfig::default()
                };
                let builder = CogReader::builder().reader_config(config);
                let reader = match &self.backend {
                    Backend::Store(store) => {
                        builder.open_object_store(Arc::clone(store), key).await?
                    }
                    Backend::Http => {
                        let store = checked_http_store(key, &self.http_policy).await?;
                        // Complete URL, including encoded path and credentials,
                        // is the store base; no path reconstruction is needed.
                        builder.open_object_store(store, "").await.map_err(|e| {
                            // Transport errors may embed a normalized signed URL.
                            crate::io::snapshot::resource_error(&e)
                                .unwrap_or_else(|| AgError::Mosaic("HTTP asset read failed".into()))
                        })?
                    }
                };
                Ok::<_, AgError>(Arc::new(reader))
            })
            .await
            .map_err(|e: Arc<AgError>| {
                format_open_error(key, matches!(self.backend, Backend::Http), e.as_ref())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_open_preserves_request_control_errors() {
        for error in [
            AgError::Overloaded,
            AgError::DeadlineExceeded,
            AgError::Cancelled,
        ] {
            for http in [false, true] {
                let recovered =
                    format_open_error("https://example.com/data.tif?token=secret", http, &error);
                assert_eq!(
                    std::mem::discriminant(&recovered),
                    std::mem::discriminant(&error)
                );
                assert_eq!(recovered.to_string(), error.to_string());
            }
        }
    }

    #[test]
    fn http_open_error_redacts_credentials_and_normalized_transport_urls() {
        for (input, expected) in [
            ("https://audit-user:audit-password@example.com/x.tif", "https://example.com/x.tif"),
            ("https://example.com/x.tif?token=audit-query", "https://example.com/x.tif"),
            ("https://audit-user:audit-password@example.com/x.tif?token=audit-query#audit-fragment", "https://example.com/x.tif"),
            ("https://audit%2Duser:audit%2Dpassword@example.com/x.tif", "https://example.com/x.tif"),
        ] {
            assert_eq!(redact_http_url(input), expected);
            assert_eq!(format_open_error(input, true, &AgError::Tiff(input.into())).to_string(),
                format!("mosaic: open asset {expected}: HTTP asset open failed"));
        }
        let key = "https://audit-user:audit-password@EXAMPLE.com:443/a/../x.tif?token=audit-query#audit-fragment";
        assert_eq!(redact_http_url(key), "https://example.com/x.tif");
        let normalized = url::Url::parse(key).unwrap().to_string();
        assert_ne!(normalized, key);
        let inner = AgError::Mosaic(format!("request failed at {normalized}"));
        let error = format_open_error(key, true, &inner);
        for text in [error.to_string(), format!("{error:?}")] {
            for secret in [
                "audit-user",
                "audit-password",
                "audit-query",
                "audit-fragment",
            ] {
                assert!(!text.contains(secret), "credential leaked: {text}");
            }
            assert!(text.contains("https://example.com/x.tif"));
        }
        for invalid in ["", "?token=audit-query", "https://audit-password@[bad"] {
            assert_eq!(redact_http_url(invalid), "<invalid HTTP URL>");
        }
        let limit = format_open_error(
            key,
            true,
            &AgError::ResourceLimit("budget exhausted".into()),
        );
        assert!(matches!(limit, AgError::ResourceLimit(_)));
    }

    #[test]
    fn store_open_errors_preserve_object_key_semantics() {
        let key = "scenes/a?not-a-query#not-a-fragment.tif";
        let error = format_open_error(key, false, &AgError::Tiff("missing object".into()));
        assert!(error.to_string().contains(key));
        assert!(error.to_string().contains("missing object"));
    }

    #[tokio::test]
    async fn open_failure_redacts_query_string() {
        // The query string (where presigned credentials live) must not appear
        // in the error text; the path part must, for diagnosability. Use a
        // permissive policy so this exercises the connect-failure path (the
        // SSRF guard has its own tests in `super::ssrf`).
        let pool = ReaderPool::builder(8)
            .http_policy(HttpAccessPolicy::permissive())
            .build();
        let msg = match pool
            .get_or_open("http://127.0.0.1:1/nope.tif?X-Amz-Signature=s3cr3t", "n")
            .await
        {
            Err(e) => e.to_string(),
            Ok(_) => panic!("unreachable URL must fail"),
        };
        assert!(
            !msg.contains("s3cr3t"),
            "credentials leaked into error: {msg}"
        );
        assert!(msg.contains("nope.tif"), "path missing from error: {msg}");
    }

    #[tokio::test]
    async fn open_failure_is_mosaic_error() {
        let pool = ReaderPool::builder(8)
            .http_policy(HttpAccessPolicy::permissive())
            .build();
        let result = pool
            .get_or_open("http://127.0.0.1:1/nope.tif", "nope")
            .await;
        match result {
            Err(AgError::Mosaic(_)) => {}
            Err(other) => {
                panic!("expected AgError::Mosaic, got a different error variant: {other}")
            }
            Ok(_) => panic!("expected error opening unreachable URL, but got Ok"),
        }
    }

    #[tokio::test]
    async fn default_policy_blocks_loopback_asset() {
        use futures::FutureExt;

        // Default pool policy must reject a loopback asset URL (SSRF guard)
        // before ever attempting to connect, as a redacted Mosaic error.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/x.tif?X-Amz-Signature=s3cr3t",
            listener.local_addr().unwrap()
        );
        let pool = ReaderPool::builder(8).build();
        let msg = match pool.get_or_open(&url, "n").await {
            Err(AgError::Mosaic(msg)) => msg,
            Err(other) => panic!("expected a redacted Mosaic error, got {other}"),
            Ok(_) => panic!("loopback asset must be rejected by default policy"),
        };
        assert!(
            listener.accept().now_or_never().is_none(),
            "blocked asset reached the listener"
        );
        assert!(msg.contains("HTTP asset open failed"));
        assert!(!msg.contains("s3cr3t"), "credentials leaked: {msg}");
    }

    #[tokio::test]
    async fn injected_store_is_used() {
        use object_store::local::LocalFileSystem;

        // The key is a *decoded object key* (not an HTTP URL). HTTP mode would
        // fail to open it; success here proves the injected store path is taken.
        let key = "tests/fixtures/rgb_nodata.tif";
        let store = Arc::new(LocalFileSystem::new_with_prefix(".").unwrap());
        let pool = ReaderPool::builder(8)
            .backend(Backend::Store(store))
            .build();
        let reader = pool
            .get_or_open(key, key)
            .await
            .expect("store-backed open must succeed");
        assert!(
            reader.wgs84_bounds().is_ok(),
            "store-opened reader must expose bounds"
        );
    }

    #[tokio::test]
    async fn reader_identity_includes_source_version() {
        let store = Arc::new(object_store::local::LocalFileSystem::new_with_prefix(".").unwrap());
        let pool = ReaderPool::builder(8)
            .backend(Backend::Store(store))
            .build();
        let key = "tests/fixtures/rgb_nodata.tif";
        let first = pool.get_or_open(key, "version1").await.unwrap();
        let second = pool.get_or_open(key, "version2").await.unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
    }

    #[tokio::test]
    async fn failed_open_can_retry_and_concurrent_opens_share_the_reader() {
        use object_store::{limit::LimitStore, memory::InMemory, path::Path, ObjectStoreExt};
        use std::pin::pin;

        let store = Arc::new(LimitStore::new(InMemory::new(), 1));
        let pool = ReaderPool::builder(1)
            .backend(Backend::Store(store.clone()))
            .build();
        let path = Path::from("asset.tif");
        let open = || pool.get_or_open(path.as_ref(), "version");
        assert!(matches!(open().await, Err(AgError::Mosaic(_))));
        let bytes =
            bytes::Bytes::from_static(include_bytes!("../../tests/fixtures/rgb_nodata.tif"));
        store.put(&path, bytes.into()).await.unwrap();

        // An unread body holds the only store permit so both opens remain pending.
        let body = store.get(&path).await.unwrap();
        let mut first = pin!(open());
        let mut second = pin!(open());
        assert!(futures::poll!(first.as_mut()).is_pending());
        assert!(futures::poll!(second.as_mut()).is_pending());
        drop(body);

        let (first, second) = tokio::try_join!(first, second).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert!(Arc::ptr_eq(&first, &open().await.unwrap()));
    }

    #[tokio::test]
    async fn redirect_cannot_escape_validated_host() {
        use axum::{response::Redirect, routing::get, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let hits = Arc::new(AtomicUsize::new(0));
        let capture = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/start",
                get(move || async move { Redirect::temporary(&format!("http://{addr}/blocked")) }),
            )
            .route(
                "/blocked",
                get(move || {
                    let hits = capture.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        "bad"
                    }
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let pool = ReaderPool::builder(1)
            .http_policy(HttpAccessPolicy::default().allow_host("localhost"))
            .build();
        assert!(pool
            .get_or_open(
                &format!("http://localhost:{}/start", addr.port()),
                "redirect"
            )
            .await
            .is_err());
        server.abort();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "redirect contacted blocked destination"
        );
    }

    #[tokio::test]
    async fn shared_cache_isolates_independent_pools() {
        let cache = BlockCache::new(BlockCacheConfig::default());
        let store = Arc::new(object_store::local::LocalFileSystem::new_with_prefix(".").unwrap());
        for _ in 0..2 {
            let pool = ReaderPool::builder(1)
                .backend(Backend::Store(store.clone()))
                .block_cache(cache.clone())
                .build();
            pool.get_or_open("tests/fixtures/rgb_nodata.tif", "same-id")
                .await
                .unwrap()
                .read_window(0, 0, 0, 16, 16)
                .await
                .unwrap();
        }
        assert_eq!(
            cache.stats().fetched,
            2,
            "independent pools must not assume source IDs share a namespace"
        );
    }

    #[tokio::test]
    async fn invalidation_opens_a_new_snapshot_without_reusing_old_blocks() {
        use object_store::{path::Path, ObjectStoreExt};
        let store = Arc::new(object_store::memory::InMemory::new());
        let path = Path::from("changing.tif");
        let mut bytes = include_bytes!("../../tests/fixtures/rgb_nodata.tif").to_vec();
        store.put(&path, bytes.clone().into()).await.unwrap();
        let pool = ReaderPool::builder(2)
            .backend(Backend::Store(store.clone()))
            .build();
        let old = pool.get_or_open(path.as_ref(), "logical").await.unwrap();
        let old_pixel = old.read_window(0, 0, 0, 1, 1).await.unwrap();
        let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let entry_count = u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()) as usize;
        let entry = (0..entry_count)
            .map(|i| ifd + 2 + 12 * i)
            .find(|&i| u16::from_le_bytes(bytes[i..i + 2].try_into().unwrap()) == 324)
            .unwrap();
        let offsets = u32::from_le_bytes(bytes[entry + 8..entry + 12].try_into().unwrap()) as usize;
        let pixel = u32::from_le_bytes(bytes[offsets..offsets + 4].try_into().unwrap()) as usize;
        bytes[pixel] = 150;
        store.put(&path, bytes.into()).await.unwrap();
        assert!(Arc::ptr_eq(
            &old,
            &pool.get_or_open(path.as_ref(), "logical").await.unwrap()
        ));
        assert!(old.read_window(0, 32, 0, 1, 1).await.is_err());
        pool.invalidate(path.as_ref(), "logical").await;
        let fresh = pool.get_or_open(path.as_ref(), "logical").await.unwrap();
        assert!(!Arc::ptr_eq(&old, &fresh));
        let new_pixel = fresh.read_window(0, 0, 0, 1, 1).await.unwrap();
        assert_ne!(old_pixel.pixels.to_f64(), new_pixel.pixels.to_f64());
    }
}
