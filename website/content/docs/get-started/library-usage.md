---
title: Library usage
description: Open a COG, render tiles, run point queries, share block caches, and use low-level sampling APIs from Rust.
weight: 30
---

Integrate `async-geotiff` directly in Rust applications without the example HTTP server. This page covers dependency setup, tile rendering, point queries, shared caching, and low-level resampling and histogram APIs.

## Add the dependency {#setup}

```bash
cargo new async-geotiff-demo
cd async-geotiff-demo
```

```toml
[dependencies]
async-geotiff = "0.14.0"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

To omit system `libproj` while keeping mosaic APIs, set `default-features = false, features = ["mosaic"]` (general CRS transforms are then disabled). For a local checkout, replace `version` with `path = "../async-geotiff-rs"`.

## Render one tile {#render-one-tile}

```rust
use std::sync::Arc;

use async_geotiff::io::CogReader;
use async_geotiff::style::TileStyle;
use async_geotiff::tiler::Tiler;
use async_geotiff::tms::{TileCoord, TileMatrixSet};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = "https://raw.githubusercontent.com/cogeotiff/rio-tiler/0b08b7f35a8b639cee2f35a0cb565034f7b55bfd/tests/fixtures/cog.tif";
    let reader = Arc::new(
        CogReader::builder()
            .source_id(url)
            .open_http(url)
            .await?,
    );
    let tiler = Tiler::new(reader);
    let style = TileStyle::from_raster_query(
        "version=3.0&type=pseudocolor&bidx=1&colormap_name=viridis&method=linear&rescale=0,3000",
    )?;
    let coord = TileCoord {
        tms: TileMatrixSet::WebMercatorQuad,
        z: 0,
        x: 0,
        y: 0,
    };

    if let Some(bytes) = tiler.tile(coord, &style).await? {
        std::fs::write("tile.png", bytes)?;
    } else {
        eprintln!("tile is outside the dataset or projection domain");
    }
    Ok(())
}
```

`TileStyle::from_raster_query` takes the same Q3 query string used by the example HTTP server (without a leading `?`).

For unstyled raster access:

- `CogReader::read_window` returns an owned `ImageData`.
- `Tiler::warp_tile` returns `Option<ImageData>` (`None` when the read window is empty or the tile falls outside the projection domain; a `Some(ImageData)` may still have an all-invalid mask). Callers can move the pixels and mask directly into downstream processing.

## Point queries and geographic bounds {#point-and-bounds}

- **`CogReader::point(x, y, &coord_crs, bidx)`** samples the nearest pixel in `coord_crs` without rendering and returns `None` outside the image. Band indices are 1-based and match `read_window` output; an empty selection returns all output bands in order.
- **Alpha and mask handling:** Without an independent TIFF mask, the first Alpha sample is promoted to the validity mask and removed from returned bands (so RGBA COGs expose RGB to point queries). With an independent mask, native bands are preserved and that mask is used. Masked pixels return `Some(PointValue { valid: false, .. })` instead of a band-selection error. Raster Style's separate restriction on Alpha sources still applies during rendering.
- **`wgs84_bounds()`** returns the geographic envelope used for dataset metadata. When a projected footprint covers a pole, the envelope includes that pole and spans `[-180, 180]` longitude. Because an envelope can extend beyond valid pixels, check pixel values or masks for exact coverage.

## Share memory and CPU budgets {#shared-budgets}

When opening multiple COGs, share one `BlockCache` and assign each reader a stable, unique `source_id`:

```rust
use async_geotiff::io::{BlockCache, BlockCacheConfig, CogReader};

let cache = BlockCache::new(BlockCacheConfig::default());

let first = CogReader::builder()
    .source_id("scene-a")
    .block_cache(cache.clone())
    .open_http("https://example.com/a.tif")
    .await?;

let second = CogReader::builder()
    .source_id("scene-b")
    .block_cache(cache)
    .open_http("https://example.com/b.tif")
    .await?;
```

Readers sharing a `BlockCache` share its default **512 MiB** resident decoded-block budget. Reuse a `source_id` only for the same logical COG because `source_id` is part of the cache key.

## Low-level sampling, cache, and histogram APIs {#sample-band}

- **Resampling kernels (`async_geotiff::warp::resampler`):** Build `BandView::try_new(values.view(), mask.view())?` once per band (returns `AgError::Warp` on shape mismatch) and pass `&band` to `Resampling::sample_masked`, `sample_average`, `sample_average_polygon`, or `sample_mode`. Without a mask, use `BandView::unmasked(values.view())` or call `Resampling::sample` directly.
- **Direct cache access (`BlockCache::try_get_with`):** Inspect the returned `Arc<AgError>` with `as_ref()`. Concurrent waiters on the same key receive the same error (including its underlying source if present), and a failed initializer leaves the key available for retry.
- **Embedded histograms (`io::stats::Histogram::quantile`):** Accepts `u64` bin counts (including directly constructed histograms) and accumulates without `u64` overflow. The 100th percentile returns the upper edge of the last nonempty bin, excluding trailing empty bins even when preceding counts are large. Embedded histograms are separate from Raster Style statistics.
