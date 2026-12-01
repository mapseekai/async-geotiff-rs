---
title: Library usage
description: Open a COG and render a tile directly from Rust.
weight: 30
---

Add the crates.io dependency to your application:

```bash
cargo new async-geotiff-demo
cd async-geotiff-demo
```

```toml
[dependencies]
async-geotiff = "0.13.0"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

To avoid the system `libproj` dependency while retaining the mosaic APIs used
by the example server, set `default-features = false, features = ["mosaic"]` on
the dependency. General CRS transformations will then be unavailable.
For local development, replace the version with
`path = "../async-geotiff-rs"`, adjusting the path to your checkout.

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
    let style = TileStyle::from_raster_query("version=3.0&type=pseudocolor&bidx=1&colormap_name=viridis&method=linear&rescale=0,3000")?;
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

`TileStyle::from_raster_query` accepts the same query string used by the example HTTP
server, without the leading `?`. Save the example as `src/main.rs`, then run
`cargo run`. The pinned URL is a small, range-capable test COG; replace it
after verifying the integration.

## Point queries and geographic bounds {#point-and-bounds}

`CogReader::point(x, y, &coord_crs, bidx)` returns a nearest-pixel value without
rendering. Coordinates use `coord_crs`; a point outside the image returns `None`.
Band indices are one-based and refer to the bands returned by `read_window`.
An empty selection returns all of those bands in their existing order.

When no independent TIFF mask is present, the first Alpha sample is promoted
to the validity mask and removed from the returned bands. Thus ordinary RGBA
data exposes RGB to point queries. With an independent mask, the reader keeps
its native bands and uses that mask instead. A masked pixel returns
`Some(PointValue { valid: false, .. })`, rather than a band-selection error.
Raster Style's separate restriction on Alpha sources still applies to rendering.

`wgs84_bounds()` gives the geographic envelope used for dataset statistics.
When a projected footprint contains a pole, the envelope includes that pole
and spans `[-180, 180]` longitude. An envelope can include space outside the
actual image; query pixels or use their validity mask to determine coverage.

The low-level `io::stats::Histogram::quantile` API accepts public `u64` bin counts and
accumulates them without `u64` overflow, including directly constructed
histograms. The 100th percentile is the upper edge of the last nonempty bin,
excluding trailing empty bins even when their preceding counts are very large.
These embedded histograms are not the statistics used by Raster Style.

## Share memory and CPU budgets {#shared-budgets}

For multiple COGs, create one block cache and give every reader a stable,
distinct source ID:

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

A call to `CogReader::read_window` returns an owned `ImageData`.
`Tiler::warp_tile` returns `Option<ImageData>`. It returns `None` when the read
window is empty or the tile falls outside the projection's valid domain. A valid
window can yield an image whose mask marks every pixel invalid.
You can move the pixels and mask directly into the next processing stage.

Readers with the same cache share its default 512 MiB budget for resident
decoded blocks. Reuse a source ID only for the same logical COG because the ID
is part of the cache key.

When calling `BlockCache::try_get_with` directly, inspect the returned
`Arc<AgError>` with `as_ref()`. Concurrent callers waiting on the same
initializer receive the same error, including its source if present. A failed
initializer leaves the key available for retry.

## Sample a raster band {#sample-band}

For the low-level kernels under `async_geotiff::warp::resampler`, construct
`BandView::try_new(values.view(), mask.view())?` once per band. It returns
`AgError::Warp` if the values and mask have different row or column counts.
Pass `&band` to `Resampling::sample_masked`, `sample_average`,
`sample_average_polygon`, or `sample_mode`. For values without a mask, use
`BandView::unmasked(values.view())` or call `Resampling::sample` directly for
point sampling.
