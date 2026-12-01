---
title: Example HTTP API
description: Routes, Q3 query parameters, extension declarations, and HTTP status codes for examples/serve.rs.
weight: 10
---

HTTP route and parameter reference for `examples/serve.rs`. These endpoints belong only to the example server; the `async-geotiff` crate does not depend on Axum.

## Routes {#routes}

| Method and path | Purpose |
| --- | --- |
| `GET /tiles/{tms}/{z}/{x}/{y}.{ext}` | Render a tile from the active single COG. |
| `GET /mosaic/tiles/{tms}/{z}/{x}/{y}.{ext}` | Render a tile from the configured MosaicJSON or STAC source. |
| `GET /datasets` | List local TIFF files discovered under `data/`. |
| `GET /cache/stats` | Return `BlockCache::stats()` JSON. |
| `GET /formats` | Return output formats compiled into the running binary. |
| `GET /bounds` | Return dataset bounds used by the built-in viewers. |
| `GET`, `HEAD /data/{name}` | Serve a local TIFF from `data/` with HTTP Range support. |

- Supported `{tms}` values: `WebMercatorQuad`, `WorldCRS84Quad`.
- Supported `{ext}` values: `png`, and lossless `webp` when compiled with the `webp` feature.
- Default output tile size: `256 × 256`.

## Raster Style Q3 parameters {#parameters}

Both tile routes require complete Q3 parameters (`version=3.0&type=...`). Unknown fields, legacy parameters, and unsupported capabilities return errors. `dataset`, `mode`, and `_v` are single-value server context keys (not part of the style document); asset URLs are never passed in queries.

| Parameter | Repeatable | Meaning |
| --- | --- | --- |
| `version` / `type` | no | `3.0` and `gray` / `rgb` / `pseudocolor` / `categorized` / `single_color`. |
| `bidx` | yes | 1-based source band indices (RGB requires exactly 3). |
| `expression` | no | 1 expression for gray/pseudocolor, or 3 semicolon-separated expressions for RGB; mutually exclusive with `bidx`. |
| `method` / `rescale` | `rescale` only | `none`, `linear`, `minmax`, `percentile`, `stddev`, `histogram_equalization`, `curve`. |
| `colormap_name` / `colormap` | no | Named color ramp or native exact-value / half-open interval table. |
| `nodata` | no | Finite number or `nan`. |
| `color_formula` | no | Supported Gamma operations applied in order. |
| `opacity` | no | `0`–`1` (default `1`). |
| `resampling` / `reproject` | no | `nearest`, `bilinear`, `cubic`, `cubic_spline`, `lanczos`, `average`. |
| `extensions` | no | Percent-encoded JSON array of exact versioned schema URLs. |
| `extension_fields` | no | Percent-encoded JSON object containing `raster:tile` and/or `raster:mosaic`. |

Extension declarations:

- **Tile 1.0.0** (`https://mapseekai.github.io/raster-style/extensions/raster/tile/v1.0.0/schema.json`): `raster:tile` accepts `tilesize` (`64`, `128`, `256`, `512`, `1024`) and `format` (`png`, or `webp` with `lossless: true`). The style format must match `{ext}` in the path.
- **Mosaic 1.0.0** (`https://mapseekai.github.io/raster-style/extensions/raster/mosaic/v1.0.0/schema.json`): `raster:mosaic` requires `pixel_selection` and `stage`, plus optional 1-based `rank_channel` for `highest`/`lowest`.
- Legacy tile and mosaic short parameters are rejected. Encode literal `+` as `%2B` in raw Q3 and do not pre-decode query fragments. See the [styling guide](/docs/guides/styling/) for full semantics.

## Status codes {#responses}

| Status | Meaning |
| --- | --- |
| `200 OK` | Encoded PNG or lossless WebP bytes. |
| `204 No Content` | Valid tile coordinate outside the source extent or projection domain. |
| `4xx` | Invalid style parameter, unsupported capability, or malformed coordinate. |
| `408 Request Timeout` | Request cancelled (`AgError::Cancelled`). |
| `503 Service Unavailable` | Admission limit reached (`AgError::Overloaded`). |
| `504 Gateway Timeout` | Request deadline exceeded (`AgError::DeadlineExceeded`). |
