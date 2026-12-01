---
title: Releases and crates.io
description: Crate package contents, pre-release verification commands, publication steps, and 0.12 to 0.13 upgrade notes.
weight: 40
---

Packaging scope, verification commands, crates.io publication workflow, and upgrade notes for `async-geotiff` (Rust import name: `async_geotiff`).

## Package contents {#contents}

`Cargo.toml` defines an explicit `include` list for the `.crate` archive:

- **Included:** library sources (`src/`), examples and HTML viewers (`examples/`), integration tests and synthetic fixtures (`tests/`), resampler microbenchmark (`benches/resampler_bench.rs`), manifests, READMEs, `CHANGELOG.md`, and `LICENSE-MIT`. Tests and fixtures ship together because tests and examples embed fixture bytes.
- **Excluded:** `website/`, `scripts/`, agent instructions, local imagery (`data/`), and generated outputs (`target/`).

## Pre-release verification {#verify}

Before tagging a release:

1. Update `Cargo.toml`, `Cargo.lock`, `CHANGELOG.md`, and both English and Chinese website pages.
2. Run the five Cargo feature test configurations (including all-target and doc tests), viewer tests, and the strict Hugo production build.
3. Inspect and dry-run the registry archive:

```sh
cargo +stable package --list --locked
cargo +stable publish --dry-run --locked
```

The `.crate` archive is written under `target/package/`. Add `--allow-dirty` only for local inspection before committing; omit it when publishing. `docs.rs` builds with default features disabled (avoiding native `libproj`) while documenting mosaics, STAC, and image encoders; downstream applications still receive the standard default features.

## Publish {#publish}

Commit the release changes and push the matching tag:

```sh
git tag v0.13.0
git push origin main v0.13.0
```

- **GitHub Release and docs:** The `Release` workflow verifies the tag against `Cargo.toml`, installs native dependencies, runs tests, builds the `.crate` archive, attaches it to a GitHub Release, and triggers Cloudflare Pages deployment of the exact commit's documentation. Pushing a tag alone does not upload to crates.io.
- **crates.io upload (CLI):** Using a crates.io account with a verified email and a publish-scoped token:

```sh
cargo login
cargo +stable publish --locked
```

- **crates.io upload (GitHub Actions):** Set the repository secret `CARGO_REGISTRY_TOKEN`, dispatch the `Release` workflow on the matching version tag with `publish_to_crates_io` enabled. Never place tokens in commands, logs, or committed files.

Published crate versions are immutable; verify archive contents and version numbers before uploading. See the [Cargo publishing guide](https://doc.rust-lang.org/cargo/reference/publishing.html).

## Upgrade from 0.12 to 0.13 {#migration}

- **Raster Style:** Remains `raster-style = "=0.4.0"` (protocol 3.0 / Q3).
- **STAC custom HTTP clients:** Replace `StacSource::with_http_client` (now returns an error) with `StacSource::with_http_client_builder`, passing an unbuilt `reqwest` 0.11 `ClientBuilder`. See [mosaics](/docs/guides/mosaics/) for redirect and header rules.
- **Fixes included in 0.13.0:** Independent mask tile grids, polar geographic bounds, Alpha point queries, exact-grid `cubic_spline` resampling, extreme finite `f64` resampling, `Histogram::quantile` overflow handling, and example-server timeout/admission propagation.
