---
title: Mosaics and STAC
description: Composite overlapping COG assets from MosaicJSON, STAC, or custom MosaicSource implementations with bounded concurrency and HTTP access policies.
weight: 20
---

The default `mosaic` feature provides `MosaicTiler` and the `MosaicSource` trait. A `MosaicSource` maps a tile coordinate to an ordered list of COG assets; `MosaicTiler` opens and warps those assets, reduces overlapping pixels, and renders the composite once. To disable mosaics while keeping `proj`, build with `--no-default-features --features proj`.

## MosaicJSON {#mosaicjson}

Run the bundled example or pass a local MosaicJSON file:

```bash
cargo run --example mosaic_json
cargo run --example mosaic_json -- /path/to/mosaic.json
```

The parser accepts MosaicJSON 0.0.3. Because its quadkey index is defined in `WebMercatorQuad`, querying a MosaicJSON source in `WorldCRS84Quad` returns an error.

Serve a MosaicJSON file under `/mosaic/tiles/...` in the example server:

```bash
ASYNC_GEOTIFF_MOSAIC=/path/to/mosaic.json \
  cargo run --release --example serve
```

## Raster Style 3.0 mosaic configuration {#style}

```rust
let style = TileStyle::from_json(r#"{
  "version": "3.0",
  "extensions": ["https://mapseekai.github.io/raster-style/extensions/raster/mosaic/v1.0.0/schema.json"],
  "renderer": {"type": "rgb", "bidx": [3, 2, 1]},
  "stretch": {"method": "linear", "rescale": [[0, 3000]]},
  "raster:mosaic": {"pixel_selection": "highest", "stage": "before_channels", "rank_channel": 1}
}"#)?;
let tile = mosaic.tile(coord, &style).await?;
```

- `before_channels` merges deduplicated source dependencies before evaluating expressions; `after_channels` evaluates each source first and merges outputs. In the example above, the dependency table is `[1, 2, 3]`, so `rank_channel: 1` compares source band 1; with `after_channels`, it compares the first output (source band 3).
- Ties keep the complete tuple from the earlier source. `mean` and `median` operate over complete valid tuples per channel and avoid intermediate overflow on extreme finite values.
- Asset lists stay server-side in `MosaicSource`, never in JSON or Q3 styles. Source Alpha bands are unsupported and return a capability error. See the [styling guide](/docs/guides/styling/).

Q3 example:

```text
/mosaic/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=rgb&bidx=3&bidx=2&bidx=1&method=linear&rescale=0,3000&extensions=%5B%22https%3A%2F%2Fmapseekai.github.io%2Fraster-style%2Fextensions%2Fraster%2Fmosaic%2Fv1.0.0%2Fschema.json%22%5D&extension_fields=%7B%22raster%3Amosaic%22%3A%7B%22pixel_selection%22%3A%22mean%22%2C%22stage%22%3A%22after_channels%22%7D%7D
```

In the MapLibre viewer, select **mosaic** under **Source** to adjust the merge stage and `rank_channel`.

## Pixel selection and concurrency bounds {#selection}

| Strategy | Behavior |
| --- | --- |
| `First` | First valid pixel wins; stops early once the tile is fully covered. |
| `Highest` | Selects the complete tuple with the maximum `rank_channel`. |
| `Lowest` | Selects the complete tuple with the minimum `rank_channel`. |
| `Mean` | Streaming mean of valid samples; memory is constant in asset count. |
| `Median` | Median of valid samples; retains all contributing images until completion (capped at 256 MiB and bounded by `WorkBudget`). |

Both `bidx` and `rank_channel` are 1-based; `rank_channel` indexes the channel position at the merge stage. Because `First` and extremum ties depend on asset order, return assets in deterministic order from `MosaicSource`.

`MosaicConfig` defaults:

- `chunk_size`: `8` (assets processed concurrently per chunk).
- `reader_capacity`: `256` (maximum open readers retained per `MosaicTiler` pool).
- `max_assets_per_tile`: `64` (hard cap per tile; exceeding it returns an error rather than a partial composite; `0` disables only the count cap).

```rust
use async_geotiff::io::{BlockCache, BlockCacheConfig};
use async_geotiff::mosaic::{HttpAccessPolicy, MosaicConfig, MosaicTiler};

let cache = BlockCache::new(BlockCacheConfig::default());
let config = MosaicConfig {
    chunk_size: 4,
    reader_capacity: 64,
    max_assets_per_tile: 32,
    ..Default::default()
};
let mosaic = MosaicTiler::builder(source)
    .config(config)
    .block_cache(cache)
    .http_policy(HttpAccessPolicy::strict())
    .build();
```

Keep `max_assets_per_tile` enabled for untrusted or low-zoom indexes to prevent fetch amplification.

## STAC source {#stac}

Enable the `stac` feature and set all three startup environment variables (mutually exclusive with `ASYNC_GEOTIFF_MOSAIC`):

```bash
ASYNC_GEOTIFF_STAC_URL=https://earth-search.aws.element84.com/v1 \
ASYNC_GEOTIFF_STAC_COLLECTION=sentinel-2-l2a \
ASYNC_GEOTIFF_STAC_ASSET_KEY=visual \
  cargo run --release --example serve --features stac
```

All three settings are fixed at startup so HTTP requests cannot turn the server into an arbitrary STAC or COG proxy. Open <http://127.0.0.1:8080/maplibre> after startup (the MapLibre viewer defaults to mosaic mode when STAC is configured).

STAC discovery limits and client configuration:

- **Pagination and metadata caps:** Follows same-origin GET/POST pagination in server order with hard limits of **1 MiB** per response, **8 MiB** cumulative responses, **128 pages**, and **8 MiB** asset metadata. Exceeding any limit returns an error rather than partial results.
- **Custom HTTP client:** For custom headers, proxies, or timeouts, pass an unbuilt `reqwest` 0.11 `ClientBuilder` to `StacSource::with_http_client_builder(api_url, builder, collections, asset_key)?`. `StacSource` keeps your settings, replaces the redirect policy with at most 10 same-origin hops (rejecting cross-origin redirects before sending credentials), and omits full URLs from transport errors. `StacSource::new` keeps its existing signature.
- **Deprecated constructors:** `with_http_client` and `with_client` fail at discovery time because an already-built client's redirect policy cannot be replaced; move authentication headers and timeouts into a `ClientBuilder` and call `with_http_client_builder`.

## HTTP asset access policy {#http-policy}

| Policy | Allowed targets | Blocked targets |
| --- | --- | --- |
| Default | Public and private HTTP(S) hosts | Loopback, link-local, and cloud-metadata addresses |
| `HttpAccessPolicy::strict()` | Public HTTPS hosts only | HTTP, private ranges, loopback, link-local, cloud-metadata |
| `HttpAccessPolicy::permissive()` | Any HTTP(S) host (operator-controlled asset lists only) | None |

- The example server allows its own HTTP hostname to serve `/data` assets; all other hosts use the default policy (no environment override). Services accepting untrusted MosaicJSON or STAC inputs should construct `MosaicTiler` directly with `HttpAccessPolicy::strict()`.
- Presigned query strings are redacted from mosaic errors and logs.
- `HttpAccessPolicy` validates target addresses at URL resolution time; it does not replace outbound firewall rules, client timeouts, document-size limits, or application-level log redaction.
