---
title: What is async-geotiff?
description: Supported formats, core capabilities, and non-goals of async-geotiff.
weight: 10
---

`async-geotiff` is a pure-Rust library for reading Cloud-Optimized GeoTIFFs (COGs) and rendering styled XYZ map tiles. It fetches only the byte ranges intersecting a requested tile, decodes native TIFF blocks, reprojects when needed, applies Raster Style 3.0, and encodes the output image.

## Supported scope {#capabilities}

- Async COG reads over HTTPS or any caller-configured `object_store` backend.
- Shared, byte-bounded caching of decoded native TIFF blocks.
- `WebMercatorQuad` (EPSG:3857) and `WorldCRS84Quad` (EPSG:4326) tile grids.
- Source pixel types: U8, U16, I16, U32, I32, F32, and F64.
- Resampling kernels: nearest, bilinear, cubic, cubic-spline, Lanczos, and average.
- Raster Style 3.0 rendering: rescaling, colormaps, RGB composition, color formulas, and arithmetic band math.
- PNG encoding by default; lossless WebP behind the `webp` feature.
- Multi-asset mosaics via MosaicJSON, STAC, or custom asset sources.

## Scope and boundaries {#boundaries}

- **No GDAL runtime:** TIFF I/O uses `async-tiff` and `object_store`. System `libproj` (default `proj` feature) is used only for CRS pairs without a built-in transform.
- **No web framework in the crate:** The Axum HTTP server and MapLibre, OpenLayers, and Leaflet viewers live under `examples/`. Library callers depend only on `CogReader`, `Tiler`, or `MosaicTiler`.
- **No credential management:** For S3, GCS, MinIO, or private stores, configure authentication on the `object_store` instance before passing it to the library.
- **No telemetry backend:** The crate emits `tracing` spans and exposes `BlockCache::stats()`. Exporters (OpenTelemetry, Prometheus, logs) are wired by the host application.

> [!NOTE]
> A tile outside the dataset extent or projection domain returns `Ok(None)`. The example server maps `Ok(None)` to `204 No Content`.
