---
title: Cargo features
description: Compile-time feature flags, default settings, and dependency effects for async-geotiff.
weight: 20
---

Compile-time feature flags for `async-geotiff` 0.13. PNG encoding is always compiled; the `serve`, `mosaic_source`, and `mosaic_json` examples require `mosaic`.

| Feature | Default | Effect |
| --- | ---: | --- |
| `proj` | yes | Enables general CRS transforms via system `libproj`. |
| `mosaic` | yes | Enables `MosaicTiler`, `MosaicSource`, MosaicJSON, and async asset fan-out. |
| `webp` | no | Enables lossless WebP encoding via `image`. |
| `jpeg` | no | Enables the low-level JPEG encoder (Raster Style requests currently reject JPEG). |
| `stac` | no | Adds `StacSource` and implies `mosaic`. |
| `perf-tracing` | no | Emits detailed internal timing events. |
| `tokio-console` | no | Enables Tokio Console integration and implies `perf-tracing`. |

Common build commands:

```bash
# Default: proj + mosaic + PNG
cargo build --release

# Minimal build without libproj or mosaics
cargo build --release --no-default-features

# Example server with PNG and lossless WebP
cargo run --release --example serve --features webp

# Example server with STAC mosaic source
cargo run --release --example serve --features stac

# Full test suite across all features
cargo test --all-features --locked
```
