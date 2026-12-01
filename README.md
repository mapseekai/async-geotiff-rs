# async-geotiff

[中文文档](https://github.com/mapseekai/async-geotiff-rs/blob/main/README.zh-CN.md) | English | [Documentation](https://async-geotiff-rs.pages.dev/) | [API reference](https://docs.rs/async-geotiff)

Pure-Rust async library for reading Cloud-Optimized GeoTIFFs (COGs) and rendering XYZ map tiles with Raster Style 3.0.

**No GDAL.** Raster I/O uses [`async-tiff`](https://docs.rs/async-tiff) and [`object_store`](https://docs.rs/object_store). General reprojection uses [`proj`](https://docs.rs/proj) (system `libproj`, feature-gated). Affine transforms use [`raffine`](https://docs.rs/raffine), colormaps use [`colorous`](https://docs.rs/colorous), resampling uses [`fast_image_resize`](https://docs.rs/fast_image_resize), and image encoding uses [`image`](https://docs.rs/image).

## Build requirements

- Rust >= 1.92 (matching `rust-version` in `Cargo.toml`).
- Default `proj` feature requires system `libproj` 9.x:
  - macOS: `brew install proj`
  - Debian/Ubuntu: `apt install libproj-dev libsqlite3-dev libtiff-dev clang`
- Build without native PROJ: `cargo build --no-default-features` (keeps same-CRS tiles and the built-in EPSG:4326 <-> EPSG:3857 path).

## Quick start

### As a library

```toml
[dependencies]
async-geotiff = "0.13.0"
```

Default features enable `proj` and `mosaic`. To omit system `libproj` while keeping mosaics:

```toml
[dependencies]
async-geotiff = { version = "0.13.0", default-features = false, features = ["mosaic"] }
```

HTTP serving lives only in `examples/serve.rs`; the library does not depend on Axum. Downstream code uses `CogReader`, `Tiler`, or `MosaicTiler` directly. When reading multiple sources, clone one `BlockCache` handle and assign each reader a distinct `source_id` so all readers share one decoded-block byte budget.

See the [library usage guide](https://async-geotiff-rs.pages.dev/docs/get-started/library-usage/) for a complete example, point queries, and source snapshot consistency.

### Example server

Run from a Git checkout:

```bash
# Serve a remote COG
cargo run --release --example serve -- https://example.com/cog.tif

# Or omit the URL to browse local data/*.tif files
cargo run --release --example serve
```

Open one of the built-in viewers:

- `http://127.0.0.1:8080/maplibre`
- `http://127.0.0.1:8080/openlayers`
- `http://127.0.0.1:8080/leaflet`

Default bind address is `127.0.0.1:8080`. Override with `ASYNC_GEOTIFF_BIND`:

```bash
ASYNC_GEOTIFF_BIND=0.0.0.0:8080 cargo run --release --example serve
```

Request a tile directly:

```bash
curl 'http://127.0.0.1:8080/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=pseudocolor&bidx=1&method=linear&rescale=0,3000&colormap_name=viridis'
```

## Styling and band math

Styles use `raster-style = "=0.4.0"` (protocol 3.0 JSON and Q3 query format). Rust entrypoints are `TileStyle::from_json`, `TileStyle::from_raster_query`, and `TileStyle::from_raster_style`.

```rust
let style = async_geotiff::style::TileStyle::from_json(r#"{
  "version": "3.0",
  "renderer": {"type": "rgb", "bidx": [1, 2, 3]},
  "stretch": {"method": "linear", "rescale": [[0, 3000]]}
}"#)?;
let bytes = tiler.tile(coord, &style).await?;
```

Key rules:

- HTTP requests accept complete Q3 only (`version=3.0&type=...`). Unknown fields, legacy parameters, and unimplemented capabilities return errors.
- Default style is gray band 1 with fixed `[0, 255]` mapping; provide an explicit stretch for high-bit-depth data.
- Band math (`renderer.expression`) supports 1-based `bN` references, parentheses, `+ - * /`, and unary minus. Gray/pseudocolor accept one expression; RGB accepts three semicolon-separated expressions. `expression` and `bidx` are mutually exclusive; referenced NoData and non-finite results render transparent.
- Mosaics declare the Mosaic 1.0.0 schema in `extensions` and add `raster:mosaic` to the same style document, then call `mosaic.tile(coord, &style)`.
- Output formats are PNG and lossless WebP (behind the `webp` feature).

Band math example:

```bash
curl 'http://127.0.0.1:8080/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=gray&expression=(b5-b4)%2F(b5%2Bb4)&method=linear&rescale=-1,1'
```

See the [styling guide](https://async-geotiff-rs.pages.dev/docs/guides/styling/) for full capabilities and migration mapping, [CHANGELOG.md](https://github.com/mapseekai/async-geotiff-rs/blob/main/CHANGELOG.md) for breaking changes, and the [tile API reference](https://async-geotiff-rs.pages.dev/docs/reference/tile-api/) for routes and parameters.

## Optional STAC demo

With the `stac` feature enabled, startup environment variables connect `/mosaic/tiles/...` to a fixed STAC API, collection, and COG asset key:

```bash
ASYNC_GEOTIFF_STAC_URL=https://earth-search.aws.element84.com/v1 \
ASYNC_GEOTIFF_STAC_COLLECTION=sentinel-2-l2a \
ASYNC_GEOTIFF_STAC_ASSET_KEY=visual \
cargo run --example serve --features stac
```

All three variables are required and are mutually exclusive with `ASYNC_GEOTIFF_MOSAIC`. They are read only at startup so HTTP queries cannot turn the demo into an arbitrary proxy. Asset fetches still enforce the default `HttpAccessPolicy` (blocking loopback, link-local, and cloud-metadata addresses).

STAC discovery bounds pagination (1 MiB per response, 8 MiB cumulative responses, 128 pages, 8 MiB asset metadata) and asset count (`MosaicConfig::max_assets_per_tile`). For custom authentication, proxies, or timeouts in Rust, pass a configured `reqwest` 0.11 `ClientBuilder` to `StacSource::with_http_client_builder`; see the [mosaics guide](https://async-geotiff-rs.pages.dev/docs/guides/mosaics/) for details.

## Supported grids and pixel types

- **TileMatrixSets:** `WebMercatorQuad` (EPSG:3857) and `WorldCRS84Quad` (EPSG:4326).
- **Source COG pixel types:** U8, U16, I16, U32, I32, F32, and F64 (normalized to F64 at the read/warp boundary).

## Architecture

```text
Example HTTP request (axum, examples/serve.rs)
  ├─ TMS.tile_bbox(z, x, y)            tile-grid
  ├─ CogReader.read_window              async-tiff + object_store
  │    └─ decoded native blocks from shared BlockCache (one byte budget);
  │       misses coalesced + decoded in semaphore-limited spawn_blocking
  ├─ warp::warp (if src_crs != dst_crs) proj coarse-grid + bilinear
  │    └─ semaphore-limited spawn_blocking (Proj is !Send + !Sync)
  ├─ render pipeline                    ndarray + raster-style
  │    ├─ per-band stretch
  │    ├─ gamma / opacity
  │    └─ gray / RGB / pseudocolor / categorized / single_color
  └─ encode PNG / lossless WebP         image (+ image-webp)
```

Out-of-bounds tiles return `Ok(None)` (mapped to HTTP 204 in the example server).

Module layout:

```text
src/
  error.rs            AgError + AgResult
  bounds.rs           Bbox + GeoTransform (wraps raffine::Affine)
  crs.rs              Crs identifier
  pixel.rs            PixelData + ImageData
  tms.rs              WebMercatorQuad + WorldCRS84Quad
  blocking.rs         CpuLimiter for spawn_blocking concurrency
  request.rs          RequestLimiter, RequestOptions, and cancellation
  work_budget.rs      WorkBudget for active in-flight memory
  io/
    cog.rs            CogReader open/metadata/block-fetch orchestration
    block_cache.rs    shared decoded-block cache (BlockKey/BlockCache)
    decode.rs         semaphore-limited single-block decode helper
    point.rs          CogReader::point queries
    snapshot.rs       SnapshotPolicy and validator enforcement
    stats.rs          embedded statistics and histograms
    window.rs         source tile-range and stitch helpers
  warp/               Projector + Resampling + coarse-grid warp
  render/             colormap, expression, encode, pipeline
  style/              Raster Style JSON/Q3 validation and render plans
  tiler.rs            single-source orchestrator
  mosaic/             MosaicTiler, MosaicSource, MosaicJSON, STAC, HttpAccessPolicy
examples/
  serve.rs            demo entrypoint and viewer wiring
  serve/server.rs     axum routes for the demo server
  maplibre.html       MapLibre viewer
  openlayers.html     OpenLayers viewer
  leaflet.html        Leaflet viewer
```

## Concurrency and performance

CPU-heavy decode, stitch, warp, and render tasks run in `spawn_blocking` behind async semaphores. Configure decode concurrency via `CogReader::builder().max_decode_tasks(n)` (or a shared `CpuLimiter`), and tile warp/render concurrency via `TilerConfig::max_blocking_tasks`. Defaults match host parallelism and clamp zero to one permit.

The shared `BlockCache` defaults to **512 MiB** for resident decoded blocks. Active reads, decode buffers, and other in-flight work are accounted separately by `WorkBudget` (default 512 MiB).

- **Size the cache first.** 512 MiB covers a typical viewport for large RGB COGs; use 1024 MiB for multi-dataset servers or wide pan/zoom workloads.
- **Measure ZSTD vs. DEFLATE on your imagery.** Compression ratio, block size, and storage latency all affect decode cost.
- **Keep `ASYNC_GEOTIFF_MAX_TILE_TASKS` at its default** (available CPU parallelism, fallback 4) unless profiling shows CPU contention; setting it too low adds queueing latency.
- **Single-flight cold fetches.** Concurrent requests for the same uncached block share one fetch and decode. If the owner cancels (e.g. client disconnect), waiters retry with a new claim instead of failing.

See [production operation](https://async-geotiff-rs.pages.dev/docs/guides/production/) for cache and CPU tuning, and [local workload](https://async-geotiff-rs.pages.dev/docs/guides/local-workload/) for reproducible local measurements.

## Observability

The library emits [`tracing`](https://docs.rs/tracing) spans only and has no OpenTelemetry dependency.

**Spans:** `Tiler::tile` and `CogReader::read_window` carry `#[tracing::instrument]` spans (source ID, tile coordinates, overview level, format). Export via `tracing-opentelemetry`:

```rust
use tracing_subscriber::prelude::*;
tracing_subscriber::registry()
    .with(tracing_subscriber::EnvFilter::new("async_geotiff=info"))
    .with(tracing_opentelemetry::layer().with_tracer(tracer))
    .init();
```

**Cache metrics:** Poll `BlockCache::stats()` periodically and export to your metrics backend:

```rust
let s = block_cache.stats(); // BlockCacheStats { hits, misses, decoded, fetched, entries, resident_bytes }
// hit_ratio       = hits / (hits + misses)
// memory_pressure = resident_bytes / configured_budget
```

Record boundary metrics (request rate, latency percentiles, HTTP 204 rate) at the caller site by matching on `Ok(Some)` / `Ok(None)` / `Err`.

## License

MIT; see [LICENSE-MIT](https://github.com/mapseekai/async-geotiff-rs/blob/main/LICENSE-MIT).
