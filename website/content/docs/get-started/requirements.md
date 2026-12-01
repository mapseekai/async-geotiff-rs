---
title: Requirements
description: Rust toolchain, system libproj, and optional Hugo documentation build prerequisites.
weight: 10
---

Build and runtime prerequisites for the `async-geotiff` crate, its examples, and the Hugo documentation site.

## Library and examples {#library}

- Rust >= 1.92 (matches `rust-version` in `Cargo.toml`).
- System `libproj` 9.x (required by the default `proj` feature).
- Git (when building from a repository checkout).

Install `libproj`:

```bash
# macOS
brew install proj

# Debian / Ubuntu
sudo apt install libproj-dev libsqlite3-dev libtiff-dev clang
```

Other platforms: install `libproj` via the platform package manager, or build without native PROJ (no Windows-specific install script is provided).

To omit `libproj` and keep same-CRS tiles plus the built-in EPSG:4326 <-> EPSG:3857 path:

```bash
cargo build --no-default-features
```

## Documentation site {#documentation}

Building `website/` requires Go >= 1.27 and Hugo Extended >= 0.165.0 (`hugo version` must include `extended`):

```bash
go version
hugo version
```

The Rust crate has no dependency on Go or Hugo.
