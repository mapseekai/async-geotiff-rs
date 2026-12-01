//! Shared decoded-block cache.
//!
//! Clone a `BlockCache` handle to share the cache across readers.
//! It caches decoded `async_tiff::Array` tiles under a configurable byte budget
//! using moka's TinyLFU policy.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_tiff::Array;
use tokio::sync::watch;

use crate::error::AgError;

/// Tuning for the decoded-block cache. `max_bytes` bounds total resident
/// pixel memory across all cached blocks (moka evicts via TinyLFU). `ttl` is
/// opt-in; COG data is immutable so the default relies on capacity eviction.
#[derive(Clone, Copy, Debug)]
pub struct BlockCacheConfig {
    /// Resident decoded-pixel byte capacity; defaults to 512 MiB.
    /// Eviction is eventually consistent and does not account for caller-held
    /// clones or decode working buffers. A zero capacity disables retention.
    pub max_bytes: u64,
    /// Optional lifetime of an inserted decoded block. Defaults to `None`,
    /// relying on capacity eviction and immutable source identities.
    pub ttl: Option<Duration>,
}

impl Default for BlockCacheConfig {
    fn default() -> Self {
        Self {
            max_bytes: 512 << 20,
            ttl: None,
        }
    }
}

/// Result of an in-flight block fetch+decode, cloneable so concurrent waiters
/// each get a copy. The error is `Arc`-wrapped because `AgError` is not `Clone`.
pub(crate) type BlockResult = Result<Arc<DecodedBlock>, Arc<AgError>>;

/// A receiver a concurrent caller awaits while another caller fetches the block.
pub(crate) type PendingBlock = watch::Receiver<Option<BlockResult>>;

/// Outcome of [`BlockCache::claim`]: either this caller owns the fetch (and must
/// `resolve` the returned guard), or another caller is already fetching it.
pub(crate) enum Claim {
    Ready(Arc<DecodedBlock>),
    Owned(InflightGuard),
    Pending(PendingBlock),
}

/// Held by the caller that owns a block's fetch+decode. Dropping it without
/// [`resolve`](InflightGuard::resolve) closes the channel, so waiters observe a
/// cancellation and can retry, and the in-flight slot is always cleaned up.
pub(crate) struct InflightGuard {
    key: BlockKey,
    tx: watch::Sender<Option<BlockResult>>,
    inflight: Arc<Mutex<HashMap<BlockKey, PendingBlock>>>,
    resolved: bool,
}

impl InflightGuard {
    /// Publish the fetched+decoded result to any waiters and free the slot.
    pub(crate) fn resolve(mut self, result: BlockResult) {
        let _ = self.tx.send(Some(result));
        self.inflight.lock().unwrap().remove(&self.key);
        self.resolved = true;
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if !self.resolved {
            // Owner gave up (fetch/decode error or task abort): remove the slot;
            // dropping `tx` makes waiters' `changed()` return Err → they retry.
            self.inflight.lock().unwrap().remove(&self.key);
        }
    }
}

// ── BlockKind ───────────────────────────────────────────────────────────────

/// Whether a block carries image data or an alpha/validity mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockKind {
    /// Samples from a data IFD, including any native extra sample bands.
    Data,
    /// Samples from an independent TIFF validity-mask IFD.
    Mask,
}

// ── BlockKey ────────────────────────────────────────────────────────────────

/// Cache key identifying a single decoded TIFF block.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlockKey {
    pub(super) source: Arc<str>,
    /// Overview level index (0 = full resolution).
    pub level: u32,
    /// Data or mask.
    pub kind: BlockKind,
    /// Tile column index.
    pub tx: u32,
    /// Tile row index.
    pub ty: u32,
}

impl BlockKey {
    /// Identify a block by source, overview level, kind, and tile column and row.
    pub fn new(source: &str, level: u32, kind: BlockKind, (tx, ty): (u32, u32)) -> Self {
        Self {
            source: Arc::from(source),
            level,
            kind,
            tx,
            ty,
        }
    }

    /// The source identifier used to distinguish blocks from different datasets.
    pub fn source(&self) -> &str {
        &self.source
    }
}

// ── DecodedBlock ────────────────────────────────────────────────────────────

/// A decoded TIFF block together with its pre-computed resident byte size.
///
/// The weight is computed once at construction time so the moka weigher can
/// call it without re-traversing the array.
pub struct DecodedBlock {
    array: Array,
    weight: u32,
}

impl DecodedBlock {
    /// Wrap `array` and pre-compute its byte weight.
    ///
    /// Weight = element count × bytes-per-element, saturating into `u32`.
    pub fn new(array: Array) -> Self {
        let elems = array.data().len();
        let elem_bytes = array.data_type().map(|dt| dt.size()).unwrap_or(1);
        let weight = elems
            .saturating_mul(elem_bytes)
            .try_into()
            .unwrap_or(u32::MAX);
        Self { array, weight }
    }

    /// Resident byte size of this block (used by moka weigher).
    pub fn weight(&self) -> u32 {
        self.weight
    }

    /// Access the underlying decoded array.
    pub fn array(&self) -> &Array {
        &self.array
    }
}

// ── BlockCache ──────────────────────────────────────────────────────────────

// ── Stats ───────────────────────────────────────────────────────────────────

/// Monotonic counters shared by all clones of a [`BlockCache`].
#[derive(Debug, Default)]
struct Counters {
    /// Probe (`get`) calls that found a live entry.
    hits: AtomicU64,
    /// Probe (`get`) calls that found nothing.
    misses: AtomicU64,
    /// Blocks actually decoded (one per `try_get_with` miss; single-flighted).
    decoded: AtomicU64,
    /// Blocks fetched from the object store. May exceed `decoded` when
    /// concurrent requests fetch the same cold block before either inserts it.
    fetched: AtomicU64,
}

/// Point-in-time snapshot of [`BlockCache`] activity, for metrics/monitoring.
///
/// `hits`/`misses`/`decoded`/`fetched` are monotonic since the cache was
/// created; `entries`/`resident_bytes` are the current (eventually-consistent)
/// cache occupancy. Poll this periodically and export to your metrics backend
/// (e.g. OpenTelemetry gauges/counters):
/// - hit ratio = `hits / (hits + misses)`,
/// - `fetched` counts requested blocks and `decoded` counts successful initializations,
/// - `resident_bytes` vs the configured budget = memory pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockCacheStats {
    /// Probe hits (block already decoded and resident).
    pub hits: u64,
    /// Probe misses (block needed fetch + decode).
    pub misses: u64,
    /// Blocks decoded (single-flighted; ~= unique cold blocks).
    pub decoded: u64,
    /// Blocks requested from the object store, including failed fetches.
    pub fetched: u64,
    /// Current number of cached blocks (eventually consistent).
    pub entries: u64,
    /// Current resident byte size of cached blocks (eventually consistent).
    pub resident_bytes: u64,
}

/// Shared, byte-bounded cache of decoded TIFF blocks.
///
/// `BlockCache` is cheaply cloneable; clones share the same underlying cache
/// (the inner `moka::future::Cache` is `Arc`-backed) **and** the same stats
/// counters.
#[derive(Clone)]
pub struct BlockCache {
    inner: moka::future::Cache<BlockKey, Arc<DecodedBlock>>,
    counters: Arc<Counters>,
    /// In-flight compressed-block fetches, keyed identically to the decoded
    /// cache. Lets concurrent requests for the same cold block coalesce the
    /// network range GET (not just the decode, which moka already single-flights).
    inflight: Arc<Mutex<HashMap<BlockKey, PendingBlock>>>,
}

impl BlockCache {
    /// Build a new cache honoring `config`.
    pub fn new(config: BlockCacheConfig) -> Self {
        let mut builder = moka::future::Cache::builder()
            .max_capacity(config.max_bytes)
            .weigher(|_k: &BlockKey, v: &Arc<DecodedBlock>| v.weight());
        if let Some(ttl) = config.ttl {
            builder = builder.time_to_live(ttl);
        }
        Self {
            inner: builder.build(),
            counters: Arc::new(Counters::default()),
            inflight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Claim the right to fetch+decode `key`, or get a handle to await whoever
    /// already claimed it. The first caller for a cold block receives
    /// [`Claim::Owned`]; concurrent callers receive [`Claim::Pending`] and avoid
    /// issuing a duplicate network fetch.
    pub(crate) async fn claim(&self, key: &BlockKey) -> Claim {
        let guard = {
            let mut map = self.inflight.lock().unwrap();
            if let Some(rx) = map.get(key) {
                return Claim::Pending(rx.clone());
            }
            let (tx, rx) = watch::channel(None);
            map.insert(key.clone(), rx);
            InflightGuard {
                key: key.clone(),
                tx,
                inflight: Arc::clone(&self.inflight),
                resolved: false,
            }
        };
        // A prior owner may have completed since the caller's initial probe.
        // Recheck only after reserving the slot, so no other owner can race us.
        if let Some(block) = self.inner.get(key).await {
            guard.resolve(Ok(Arc::clone(&block)));
            Claim::Ready(block)
        } else {
            Claim::Owned(guard)
        }
    }

    /// Await an in-flight block another caller is fetching.
    ///
    /// Returns `Ok(Some(block))` on success, `Ok(None)` when the owner aborted
    /// without publishing (caller should retry with a fresh `claim`), or `Err`
    /// for decode errors forwarded by the owner.
    pub(crate) async fn await_pending(
        mut rx: PendingBlock,
    ) -> Result<Option<Arc<DecodedBlock>>, Arc<AgError>> {
        loop {
            if let Some(result) = rx.borrow_and_update().clone() {
                return result.map(Some);
            }
            if rx.changed().await.is_err() {
                return Ok(None);
            }
        }
    }

    /// Snapshot the cache's activity counters and current occupancy.
    ///
    /// Cheap and non-blocking; intended to be polled periodically by a metrics
    /// exporter. `entries`/`resident_bytes` come from moka and are eventually
    /// consistent.
    pub fn stats(&self) -> BlockCacheStats {
        BlockCacheStats {
            hits: self.counters.hits.load(Ordering::Relaxed),
            misses: self.counters.misses.load(Ordering::Relaxed),
            decoded: self.counters.decoded.load(Ordering::Relaxed),
            fetched: self.counters.fetched.load(Ordering::Relaxed),
            entries: self.inner.entry_count(),
            resident_bytes: self.inner.weighted_size(),
        }
    }

    /// Count the blocks in an outgoing fetch.
    pub(crate) fn record_fetched(&self, block_count: u64) {
        self.counters
            .fetched
            .fetch_add(block_count, Ordering::Relaxed);
    }

    /// Return the cached block for `key`, calling `init` exactly once when
    /// there is no live entry (concurrent requests are coalesced).
    ///
    /// # Errors
    ///
    /// Returns the original initializer error in an `Arc` shared by concurrent
    /// callers. A failed initializer leaves the key vacant so a later call can retry.
    pub async fn try_get_with(
        &self,
        key: BlockKey,
        init: impl Future<Output = Result<DecodedBlock, AgError>>,
    ) -> Result<Arc<DecodedBlock>, Arc<AgError>> {
        // The init future runs only on a miss (moka single-flights it), so
        // counting here counts actual decodes, deduped across concurrent races.
        let counters = self.counters.as_ref();
        self.inner
            .try_get_with(key, async move {
                let v = init.await.map(Arc::new);
                if v.is_ok() {
                    counters.decoded.fetch_add(1, Ordering::Relaxed);
                }
                v
            })
            .await
    }

    /// Existence check that does NOT touch the hit/miss counters. Used by the
    /// background prefetcher, whose probes would otherwise skew the cache
    /// stats that operators tune capacity against.
    pub(crate) fn peek(&self, key: &BlockKey) -> bool {
        self.inner.contains_key(key)
    }

    /// Probe the cache without populating it. Records a hit or miss.
    pub async fn get(&self, key: &BlockKey) -> Option<Arc<DecodedBlock>> {
        let hit = self.inner.get(key).await;
        let counter = if hit.is_some() {
            &self.counters.hits
        } else {
            &self.counters.misses
        };
        counter.fetch_add(1, Ordering::Relaxed);
        hit
    }

    /// Flush pending internal tasks and return the number of live entries.
    ///
    /// `moka`'s `entry_count` is eventually consistent; calling
    /// `run_pending_tasks` first makes it deterministic in unit tests.
    ///
    /// Intended for tests and diagnostics only; do not call on hot paths.
    pub async fn flush_and_count(&self) -> u64 {
        self.inner.run_pending_tasks().await;
        self.inner.entry_count()
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use async_tiff::metadata::{cache::ReadaheadMetadataCache, TiffMetadataReader};
    use async_tiff::reader::ObjectReader;
    use async_tiff::{DataType, TIFF};
    use object_store::local::LocalFileSystem;
    use object_store::path::Path;

    use super::*;
    use crate::error::AgError;
    use crate::io::block_cache::BlockCacheConfig;

    /// Open the checked-in UInt16 fixture and decode tile (0, 0).
    ///
    /// This is the only public path to an `async_tiff::Array` since
    /// `Array::try_new` is `pub(crate)` in async-tiff 0.3.x.
    ///
    /// A missing required fixture must fail the test.
    async fn sample_array() -> Array {
        let tif = std::env::current_dir()
            .unwrap()
            .join("tests/fixtures/uint16.tif");
        let fs = Arc::new(LocalFileSystem::new());
        let reader = ObjectReader::new(fs, Path::from_filesystem_path(&tif).unwrap());
        let md_cache = ReadaheadMetadataCache::new(reader.clone());
        let mut md = TiffMetadataReader::try_open(&md_cache).await.unwrap();
        let ifds = md.read_all_ifds(&md_cache).await.unwrap();
        let tiff = TIFF::new(ifds, md.endianness());
        let ifd = &tiff.ifds()[0];
        let tile = ifd.fetch_tile(0, 0, &reader).await.unwrap();
        tile.decode(&Default::default()).unwrap()
    }

    fn make_key(source: &str) -> BlockKey {
        BlockKey::new(source, 0, BlockKind::Data, (0, 0))
    }

    fn default_cache() -> BlockCache {
        BlockCache::new(BlockCacheConfig::default())
    }

    // ── Test 1 ──────────────────────────────────────────────────────────────

    /// `DecodedBlock::weight` must equal the raw byte count of the array data.
    ///
    /// We verify this two independent ways:
    ///  (a) `weight == elements × dtype_size` (the formula under test)
    ///  (b) `weight == TypedArray::as_ref().len()` (the actual byte buffer)
    ///
    /// With a UInt16 fixture the multiply is exercised: dropping the
    /// `× dtype.size()` factor would make (a) half of (b) and the test fails.
    #[tokio::test]
    async fn decoded_block_weight_is_byte_size() {
        let array = sample_array().await;

        // Verify we got a non-trivial UInt16 tile.
        assert_eq!(
            array.data_type(),
            Some(DataType::UInt16),
            "fixture must be UInt16 for this test to be meaningful"
        );
        let elems = array.data().len();
        assert!(elems > 0, "fixture tile must contain data");

        let block = DecodedBlock::new(array.clone());

        // (a) formula: elements × bytes-per-element
        let expected_via_formula = elems
            .saturating_mul(DataType::UInt16.size())
            .try_into()
            .unwrap_or(u32::MAX);
        assert_eq!(block.weight(), expected_via_formula);

        // (b) raw byte view (different code path)
        let raw_bytes: &[u8] = array.data().as_ref();
        assert_eq!(block.weight() as usize, raw_bytes.len());
    }

    // ── Test 2 ──────────────────────────────────────────────────────────────

    /// Two `try_get_with` calls with the same key must share one `Arc` and
    /// call the init closure exactly once.
    #[tokio::test]
    async fn same_key_returns_same_arc_and_decodes_once() {
        let cache = default_cache();
        let key = make_key("aot");
        let calls = Arc::new(AtomicUsize::new(0));

        let array_a = sample_array().await;
        let array_b = sample_array().await;

        let calls_a = Arc::clone(&calls);
        let a = cache
            .try_get_with(key.clone(), async move {
                calls_a.fetch_add(1, Ordering::SeqCst);
                Ok::<_, AgError>(DecodedBlock::new(array_a))
            })
            .await
            .unwrap();

        let calls_b = Arc::clone(&calls);
        let b = cache
            .try_get_with(key, async move {
                calls_b.fetch_add(1, Ordering::SeqCst);
                Ok::<_, AgError>(DecodedBlock::new(array_b))
            })
            .await
            .unwrap();

        assert!(Arc::ptr_eq(&a, &b), "both lookups must return the same Arc");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "init must be called exactly once"
        );
    }

    // ── Test 3 ──────────────────────────────────────────────────────────────

    /// Two keys differing only in `source` must produce distinct `Arc`s, each
    /// carrying data that matches the weight of its own array.
    #[tokio::test]
    async fn distinct_sources_do_not_collide() {
        let cache = default_cache();

        let array1 = sample_array().await;
        let array2 = sample_array().await;
        let expected_weight = DecodedBlock::new(array1.clone()).weight();

        let key1 = make_key("source-a");
        let key2 = make_key("source-b");

        let b1 = cache
            .try_get_with(
                key1,
                async move { Ok::<_, AgError>(DecodedBlock::new(array1)) },
            )
            .await
            .unwrap();

        let b2 = cache
            .try_get_with(
                key2,
                async move { Ok::<_, AgError>(DecodedBlock::new(array2)) },
            )
            .await
            .unwrap();

        assert!(
            !Arc::ptr_eq(&b1, &b2),
            "different sources must not alias the same Arc"
        );
        // Both tiles come from the same fixture so their weights should match.
        assert_eq!(b2.weight(), expected_weight, "second block weight mismatch");

        assert_eq!(
            cache.flush_and_count().await,
            2,
            "cache should hold 2 entries"
        );
    }

    #[tokio::test]
    async fn claim_dedups_and_await_pending_receives_result() {
        let array = sample_array().await;
        let cache = default_cache();
        let key = make_key("inflight");

        // First claim owns the fetch; a concurrent claim is pending.
        let guard = match cache.claim(&key).await {
            Claim::Owned(g) => g,
            Claim::Pending(_) | Claim::Ready(_) => panic!("first claim must own the fetch"),
        };
        let pending = match cache.claim(&key).await {
            Claim::Pending(rx) => rx,
            Claim::Owned(_) | Claim::Ready(_) => panic!("second concurrent claim must be pending"),
        };

        let block = Arc::new(DecodedBlock::new(array));
        guard.resolve(Ok(Arc::clone(&block)));

        // The waiter receives the exact Arc the owner produced.
        let got = BlockCache::await_pending(pending).await.unwrap().unwrap();
        assert!(
            Arc::ptr_eq(&got, &block),
            "waiter must get the owner's block"
        );

        // Slot is freed after resolve → a later claim owns again.
        assert!(
            matches!(cache.claim(&key).await, Claim::Owned(_)),
            "resolved slot must be freed for re-claim"
        );
    }

    #[tokio::test]
    async fn dropped_guard_cancels_waiters_and_frees_slot() {
        let cache = default_cache();
        let key = make_key("inflight-drop");
        let guard = match cache.claim(&key).await {
            Claim::Owned(g) => g,
            Claim::Pending(_) | Claim::Ready(_) => unreachable!(),
        };
        let pending = match cache.claim(&key).await {
            Claim::Pending(rx) => rx,
            Claim::Owned(_) | Claim::Ready(_) => unreachable!(),
        };
        // Owner gives up without resolving (e.g. fetch error / task abort).
        drop(guard);
        assert!(
            BlockCache::await_pending(pending).await.unwrap().is_none(),
            "waiter must observe Ok(None) when owner drops (signal to retry)"
        );
        assert!(
            matches!(cache.claim(&key).await, Claim::Owned(_)),
            "cancelled slot must be freed for re-claim"
        );
    }

    #[tokio::test]
    async fn pending_claim_receives_original_error() {
        let cache = default_cache();
        let key = make_key("failed-decode");
        let Claim::Owned(owner) = cache.claim(&key).await else {
            panic!("first claim must own the fetch");
        };
        let Claim::Pending(waiter) = cache.claim(&key).await else {
            panic!("second claim must be pending");
        };
        let error = Arc::new(AgError::ResourceLimit("decode budget".into()));
        owner.resolve(Err(Arc::clone(&error)));

        let received = BlockCache::await_pending(waiter).await.err().unwrap();
        assert!(Arc::ptr_eq(&error, &received));
    }

    #[tokio::test]
    async fn claim_rechecks_after_stale_miss() {
        let cache = default_cache();
        let key = make_key("race");
        assert!(cache.get(&key).await.is_none());
        // Another request completes between our initial probe and claim.
        let array = sample_array().await;
        cache
            .try_get_with(key.clone(), async move { Ok(DecodedBlock::new(array)) })
            .await
            .unwrap();
        assert!(
            !matches!(cache.claim(&key).await, Claim::Owned(_)),
            "stale miss must not own a duplicate fetch"
        );
    }

    #[tokio::test]
    async fn stats_track_hits_misses_decode_and_fetch() {
        let array = sample_array().await;
        let cache = BlockCache::new(BlockCacheConfig::default());
        let key = make_key("s1");

        // Initial probe → miss.
        assert!(cache.get(&key).await.is_none());
        // Decode + insert (one decode).
        cache
            .try_get_with(key.clone(), async move {
                Ok::<_, AgError>(DecodedBlock::new(array))
            })
            .await
            .unwrap();
        // Two probes → two hits.
        assert!(cache.get(&key).await.is_some());
        assert!(cache.get(&key).await.is_some());
        // A probe for an absent key → miss.
        assert!(cache.get(&make_key("absent")).await.is_none());
        cache.record_fetched(3);

        // `entries`/`resident_bytes` are eventually consistent in moka; flush
        // pending tasks so they reflect the single insert deterministically.
        let _ = cache.flush_and_count().await;
        let s = cache.stats();
        assert_eq!(s.hits, 2, "hits");
        assert_eq!(s.misses, 2, "misses");
        assert_eq!(s.decoded, 1, "decoded once (single-flight init)");
        assert_eq!(s.fetched, 3, "fetched");
        assert_eq!(s.entries, 1, "one cached entry");
        assert!(s.resident_bytes > 0, "resident bytes after one insert");

        // Stats are shared across clones.
        assert_eq!(cache.clone().stats().hits, 2, "clone shares counters");
    }
}
