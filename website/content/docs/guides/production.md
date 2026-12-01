---
title: Production operation
description: Configure shared caches, CPU limits, access patterns, observability, and remote-access security for production services.
weight: 30
---

Operational guidelines for running `async-geotiff` in production services: memory budgets, CPU concurrency boundaries, storage access tuning, observability, and remote asset security.

## Shared cache and memory boundaries {#cache}

`BlockCache` defaults to **512 MiB** for resident decoded blocks. Share one cloned `BlockCache` across readers and mosaics, and assign each distinct COG a stable, unique `source_id` so cache keys never collide.

Memory boundaries differ between resident cache and active work:

- **Resident decoded blocks (`BlockCache`):** Bounded by `BlockCacheConfig::max_bytes` (default 512 MiB). Does not cover total process RSS.
- **Active in-flight work (`WorkBudget`):** Default tile entrypoints share a **512 MiB** `WorkBudget` and a 64-request `RequestLimiter` (both injectable). Covers in-flight compressed bytes, decode/warp buffers, and managed response buffers.
- **Single-COG vs. Mosaic memory:** Single-COG tiles allocate only the source window and output tile. Mosaics add reader pool metadata and reducer state; `Median` retains every contributing warped image until reduction finishes (capped at 256 MiB and bounded by `WorkBudget`).
- **Process RSS:** Completed caller-owned images, allocator overhead, and TLS/runtime state sit outside library budgets. Size containers with representative load tests; see [runtime limits and source consistency](/docs/guides/runtime-limits/) for defaults, bounded retries, cancellation, and snapshots.

Poll `BlockCache::stats()` for `hits`, `misses`, `decoded`, `fetched`, `entries`, and `resident_bytes` to track hit ratio, fetch-to-decode amplification, and cache pressure (`resident_bytes / max_bytes`).

## CPU concurrency boundaries {#cpu}

Decode, stitch, warp, mosaic reduction, render, and encode run in `spawn_blocking` behind `CpuLimiter`. Defaults match host parallelism and clamp zero to one permit.

- **Single-COG (`CogReader` and `Tiler`):** Share one caller-owned `CpuLimiter` across non-mosaic readers and tilers. `Tiler::new` inherits its reader's limiter:

```rust
use std::sync::Arc;

use async_geotiff::CpuLimiter;
use async_geotiff::io::CogReader;
use async_geotiff::tiler::Tiler;

let cpu = CpuLimiter::new(8);
let reader = Arc::new(
    CogReader::builder()
        .source_id("scene-a")
        .cpu_limiter(cpu.clone())
        .open_http("https://example.com/a.tif")
        .await?,
);
let tiler = Tiler::new(reader);
```

- **Mosaic (`MosaicTiler`):** Shares one internal limiter across its asset reads and final render, and currently has no builder hook to join an external `CpuLimiter`. A single process-wide numeric CPU cap across mixed single-COG and mosaic traffic is not supported; use external request concurrency for coarse backpressure.
- **Example server note:** The command-line default COG uses separate reader-decode and tiler-render limiters; lazy local datasets share one `AppState` limiter sized to `max(ASYNC_GEOTIFF_MAX_DECODE_TASKS, ASYNC_GEOTIFF_MAX_TILE_TASKS)`; `MosaicTiler` uses its own internal limiter. Treat those environment variables as component-level tuning.
- **Sizing rule:** Do not lower concurrency preemptively. Measure P95 latency and CPU contention first; an overly small permit count adds queueing latency to every tile.

## Access pattern tuning {#access-patterns}

- Increase `BlockCache` capacity (e.g., to 1024 MiB) for multi-dataset servers or wide pan/zoom workloads.
- Prefer ZSTD-compressed COGs over DEFLATE when read latency is critical.
- Set `ASYNC_GEOTIFF_PREFETCH_RING=0` in the example server (default is `1`) if extra object-store GETs are undesirable.
- Keep `MosaicConfig::max_assets_per_tile` bounded for untrusted or low-zoom indexes.

## Observability {#observability}

- **Traces:** `Tiler::tile` and `CogReader::read_window` emit `tracing` spans. Wire `tracing-opentelemetry` in the host application when OTLP export is needed (the crate does not depend on OpenTelemetry).
- **Metrics:** Record request count, latency percentiles, error rate, and `Ok(None)` rate at the HTTP or application boundary; poll `BlockCache::stats()` separately.

## Remote access security {#security}

- Pass `HttpAccessPolicy::strict()` to `MosaicTiler` when mosaic or STAC inputs are untrusted.
- Configure credentials on the `object_store` instance rather than embedding secrets in asset identifiers.
- Avoid logging raw presigned URLs in application middleware outside the library.
