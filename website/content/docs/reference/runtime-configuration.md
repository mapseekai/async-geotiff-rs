---
title: Example server configuration
description: Environment variables and runtime behavior of the bundled Axum server (examples/serve.rs).
weight: 30
---

Environment variables accepted by `cargo run --example serve`. These settings apply only to the example server, not to the library crate. Invalid numeric values fail at startup instead of being silently clamped.

| Variable | Default | Meaning |
| --- | --- | --- |
| `ASYNC_GEOTIFF_BIND` | `127.0.0.1:8080` | HTTP bind socket address. |
| `ASYNC_GEOTIFF_BLOCK_CACHE_MB` | `512` | Shared decoded-block cache capacity in MiB (positive integer). |
| `ASYNC_GEOTIFF_MAX_DECODE_TASKS` | available parallelism | Max concurrent decode/stitch CPU tasks (positive integer). |
| `ASYNC_GEOTIFF_MAX_TILE_TASKS` | available parallelism | Max concurrent tile warp/render CPU tasks (positive integer). |
| `ASYNC_GEOTIFF_MAX_IN_FLIGHT_REQUESTS` | `64` | Shared tile request admission cap (positive integer). |
| `ASYNC_GEOTIFF_REQUEST_TIMEOUT_MS` | `30000` | Tile request timeout in ms, including dataset lookup/open (positive integer). |
| `ASYNC_GEOTIFF_PREFETCH_RING` | `1` | Native-block rings prefetched for single-COG readers (`0` disables). |
| `ASYNC_GEOTIFF_SLOW_TILE_MS` | unset | Emit a slow-tile warning above this positive millisecond threshold. |
| `ASYNC_GEOTIFF_MOSAIC` | unset | Path to a MosaicJSON file loaded at startup. |
| `ASYNC_GEOTIFF_STAC_URL` | unset | Fixed STAC API URL (requires `stac` feature and the next two variables). |
| `ASYNC_GEOTIFF_STAC_COLLECTION` | unset | Fixed STAC collection ID. |
| `ASYNC_GEOTIFF_STAC_ASSET_KEY` | unset | Fixed STAC COG asset key. |
| `ASYNC_GEOTIFF_TOKIO_CONSOLE` | off | Enable Tokio Console with `1`, `true`, `yes`, or `on` (`tokio-console` feature). |
| `RUST_LOG` | `async_geotiff=debug,warn` | Tracing filter for the example server. |

## Behavior notes {#behavior}

- **Mosaic vs. STAC:** `ASYNC_GEOTIFF_MOSAIC` and the three `ASYNC_GEOTIFF_STAC_*` variables are mutually exclusive; all three STAC variables must be set together. `MosaicConfig` fields (such as `max_assets_per_tile`) are not exposed as environment variables.
- **CPU limiters:** `ASYNC_GEOTIFF_MAX_DECODE_TASKS` and `ASYNC_GEOTIFF_MAX_TILE_TASKS` are component-level tuning controls, not a single process-wide cap. The CLI default COG uses separate decode and tile limiters; lazy `?dataset=` readers share one limiter sized to the larger value; `MosaicTiler` uses its own internal limiter.
- **Admission, timeouts, and status codes:** `ASYNC_GEOTIFF_MAX_IN_FLIGHT_REQUESTS` and `ASYNC_GEOTIFF_REQUEST_TIMEOUT_MS` apply across default COG, lazy `?dataset=`, MosaicJSON, and STAC routes (replacing the library 64-request / 30 s defaults). Overload, cancellation, and deadline errors map to `503`, `408`, and `504` respectively, including through mosaic opens and wrapped TIFF errors. See [runtime limits](/docs/guides/runtime-limits/) for deadline precedence and cooperative cancellation details.
- **Prefetch and redaction:** `ASYNC_GEOTIFF_PREFETCH_RING` applies only to single-COG readers (mosaic asset readers keep zero prefetch). HTTP mosaic error labels strip URL userinfo, query strings, and fragments; object-store keys retain their original semantics.

## Example {#example}

```bash
ASYNC_GEOTIFF_BIND=0.0.0.0:8080 \
ASYNC_GEOTIFF_BLOCK_CACHE_MB=1024 \
ASYNC_GEOTIFF_MAX_DECODE_TASKS=8 \
ASYNC_GEOTIFF_MAX_TILE_TASKS=8 \
ASYNC_GEOTIFF_PREFETCH_RING=0 \
ASYNC_GEOTIFF_SLOW_TILE_MS=500 \
RUST_LOG=async_geotiff=info \
  cargo run --release --example serve -- https://example.com/cog.tif
```
