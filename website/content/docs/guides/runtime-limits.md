---
title: Runtime limits and source consistency
description: Default memory budgets, request admission, deadlines, cancellation, mosaic ordering, and pinned object snapshots.
weight: 40
---

Resource limits, cancellation semantics, mosaic ordering, and snapshot consistency contracts enforced by `async-geotiff` 0.13.

## Working memory {#memory}

- **Global and injected budgets:** Default readers, tilers, and mosaic pools share `WorkBudget::global()` (**512 MiB**). Create an isolated budget with `WorkBudget::new(bytes)` and inject clones via `ReaderConfig::work_budget`, `Tiler::with_work_budget`, and `MosaicTiler::builder(...).work_budget(...)`. Inspect accounting via `used_bytes()`, `peak_bytes()`, and `limit_bytes()`.
- **Retry and failure semantics:** Low-level reservations fail immediately with `AgError::ResourceLimit`. Public tile, warp, and mosaic entrypoints release the failed attempt, wait for exclusive admission, and retry once under the original deadline. Direct `CogReader` calls remain fail-fast, and individually oversized requests always fail.
- **Reservation lifetime:** Cloned reservations remain held until their last owner drops, including already-running blocking jobs after caller cancellation and managed response buffers for the buffer lifetime.
- **Scope:** `WorkBudget` bounds active work, not OS RSS. Resident decoded blocks (`BlockCacheConfig::max_bytes`), caller-retained output images, allocator overhead, and TLS/runtime state are accounted separately.
- **Built-in codec bounds:** Default decoders validate output size against declared block shapes (including typed/planar byte arithmetic and JPEG MCU padding) for uncompressed, Deflate/OldDeflate, LZW, ZSTD, and JPEG blocks. Caller-supplied custom codecs are not covered.
- **Background prefetch:** Acquires budget non-blockingly and skips when foreground work holds the allowance.

Per-operation `ReaderConfig::default()` limits (oversized requests, metadata, or arithmetic overflow fail before allocation/fetch):

| Setting | Default |
| --- | ---: |
| Source-window pixels | 16 × 1024 × 1024 |
| Window bytes / compressed fetch batch | 256 MiB |
| Blocks per window | 4096 |
| Declared decoded bytes per block | 64 MiB |
| Cumulative metadata bytes while opening | 8 MiB |
| IFDs | 256 |
| Entries per IFD | 4096 |
| Concurrent foreground windows | 8 |

## Request admission and cancellation {#requests}

- **Admission (`RequestLimiter`):** Shared default allows **64** concurrent public tile calls; excess requests fail immediately with `AgError::Overloaded`. Share custom limiters via `Tiler::with_request_limiter` and `MosaicTilerBuilder::request_limiter`. Internal mosaic asset reads do not consume a second admission slot.
- **Deadlines and cancellation:** Default timeout is **30 s** (covering I/O and permit waits), configurable via `TilerConfig` / `MosaicConfig` (`max_in_flight_requests`, `request_timeout`). `tile_with_options` and single-source `warp_tile_with_options` accept `RequestOptions` with a per-call timeout and cloneable `RequestCancellation`.
  - Calling `cancel()` returns `AgError::Cancelled`.
  - Expiration returns `AgError::DeadlineExceeded`. Any result observed at or after the deadline returns `DeadlineExceeded` (even if an underlying result or transport error is ready); transport errors observed before the deadline retain their original error.
  - Cancellation is cooperative: it halts subsequent pipeline stages and drops pending I/O, but does not preempt running CPU instructions or remote server handlers. Running blocking tasks hold their admission and budget until completion.
  - HTTP client/TLS initialization runs off async workers under a separate bounded limit.
- **Opening outside tile requests:** Direct `CogReader` opens happen outside tile timeouts; wrap them in an application timeout when needed.
- **Example server propagation:** `ASYNC_GEOTIFF_MAX_IN_FLIGHT_REQUESTS` and `ASYNC_GEOTIFF_REQUEST_TIMEOUT_MS` propagate to default COG, lazy local, MosaicJSON, and STAC paths (including dataset lookup/open), replacing the 64-request / 30 s defaults rather than layering on top. Transport connect/read timeouts stay independent. `ASYNC_GEOTIFF_PREFETCH_RING` applies only to single-COG readers (mosaic asset readers keep zero prefetch).
- **Error redaction:** HTTP mosaic asset error labels strip URL userinfo, query strings, and fragments (including policy rejections). Object-store keys keep their original semantics.

## Mosaic ordering and bands {#mosaic}

- **Asset order:** MosaicJSON deduplication preserves first-seen paint order. Prefix lookups traverse matching quadkeys in lexical order while preserving each key's list order.
- **Selection and tuples:** `raster:mosaic` configures `pixel_selection`, `stage`, and 1-based `rank_channel` (`Highest`/`Lowest`). `before_channels` uses deduplicated source dependencies sorted by band number; `after_channels` uses evaluated output channels. Only complete valid tuples participate; `Highest`/`Lowest` preserve the winning source's complete tuple with source order breaking ties.
- **Per-band warp and output:** Dependencies warp independently so unrelated bands' NoData never affects interpolation. Gamma, colormap, and opacity run once after reduction. Calibration other than `none` returns an error (`unscale` is removed). `Tiler::warp_tile` returns compact dependencies (or evaluated channels for `after_channels`), not all source bands.

## Pinned object snapshots {#snapshots}

- **Managed opens (`open_http`, `open_object_store`):** Default to `SnapshotPolicy::RequireValidator`, requiring a strong ETag or immutable object version. Conditional reads and cache keys pin metadata and pixels to that snapshot (including managed `LocalFileSystem` opens); source mutations fail with an error rather than producing mixed-version tiles, while versioned stores may keep serving the pinned version.
- **Opaque readers (`.open(reader)`):** `ObjectReader` does not expose conditional reads, so `.open(reader)` requires explicit `.snapshot_policy(SnapshotPolicy::AssumeImmutable)`. This is a caller guarantee, not verified consistency; use managed opens whenever possible.
- **Backend contract:** Consistency relies on truthful validators and atomic writes; it cannot detect servers reusing validators for modified bytes or non-atomic in-place filesystem writes.
- **Refresh and invalidation:** There is no automatic refresh. Reopen direct readers to pick up a new validator. For mosaics, call `invalidate_source(key, source_id)` or supply a new source version identity; existing reader `Arc`s keep their original snapshot (uncached reads fail if the old version disappears), and new cache keys include validator and size so stale decoded blocks are never reused.
