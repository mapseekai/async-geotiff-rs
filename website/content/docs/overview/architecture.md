---
title: Architecture
description: Tile processing pipeline, component responsibilities, and concurrency model.
weight: 20
---

`async-geotiff` separates async byte-range I/O from CPU-bound decode, warp, render, and encode work. This page maps each public component to its stage in the tile pipeline and describes how memory and CPU budgets are shared.

```mermaid
flowchart LR
    Client[HTTP client or Rust caller] --> Style[TileStyle]
    Client --> Tiler[Tiler]
    Tiler --> Grid[TileMatrixSet]
    Tiler --> Reader[CogReader]
    Reader --> Store[object_store / HTTP range reads]
    Reader <--> Cache[Shared BlockCache]
    Reader --> CPU[CpuLimiter + spawn_blocking]
    CPU --> Warp[Warp and resampling]
    Warp --> Render[Rescale / colormap / composite]
    Style --> Render
    Render --> Encode[PNG / lossless WebP]
    Encode --> Result[Option&lt;Bytes&gt;]
    Mosaic[MosaicTiler] --> ReaderPool[ReaderPool]
    ReaderPool --> Reader
    Mosaic --> Render
```

## Main components {#components}

| Component | Responsibility |
| --- | --- |
| `CogReader` | Open a COG, read metadata and overviews, fetch and stitch native blocks, and run window or point queries. |
| `BlockCache` | Share decoded native blocks across readers under one byte budget; coalesce concurrent cold fetches. |
| `Tiler` | Compute tile bounds, pick an overview, read the source window, warp if needed, and render encoded bytes. |
| `TileStyle` | Validate Raster Style 3.0 JSON/Q3 inputs and bind render parameters. |
| `MosaicTiler` | Discover assets, open readers through `ReaderPool`, warp each asset, reduce overlapping pixels, and render once. |
| `CpuLimiter` | Cap concurrent CPU-bound blocking tasks across readers and tilers. |

## Tile data flow {#tile-flow}

1. `TileCoord` identifies `(z, x, y)` in a supported `TileMatrixSet`.
2. `Tiler` computes the destination bbox and checks intersection with the source dataset.
3. `Tiler` selects the overview level matching the requested ground resolution.
4. `CogReader` reads missing native blocks via range requests and reuses hits from `BlockCache`.
5. Same-CRS tiles use an affine path; cross-CRS tiles use inverse warping (closed-form for EPSG:4326 <-> EPSG:3857, `proj` feature for other CRS pairs).
6. Source NoData is masked before interpolation. The render pipeline evaluates bands or expressions, applies stretch, gamma, colormap, and opacity, and encodes PNG or lossless WebP. Metadata scale/offset calibration is rejected with an error.

## Concurrency model {#concurrency}

Tokio handles async metadata and byte-range I/O. Decode, stitch, warp, mosaic reduction, render, and encode run in `spawn_blocking` guarded by async semaphores.

- **Shared cache:** Pass one cloned `BlockCache` to both single-COG readers and `MosaicTiler` (via `ReaderPool`) so resident decoded blocks stay under a single byte budget.
- **CPU limiter:** Pass one `CpuLimiter` across non-mosaic `CogReader` and `Tiler` instances. `MosaicTiler` currently uses its own internal limiter and cannot share permits with external `CpuLimiter` instances, so mixed single-COG and mosaic workloads do not share one process-wide CPU cap.
