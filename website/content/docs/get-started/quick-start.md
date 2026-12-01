---
title: Quick start
description: Start the example tile server and verify tile rendering against a remote or local COG.
weight: 20
---

Run the bundled Axum example server from a repository checkout to inspect remote or local COGs and verify tile responses.

## Clone and run {#run}

```bash
git clone https://github.com/mapseekai/async-geotiff-rs.git
cd async-geotiff-rs
COG_URL='https://raw.githubusercontent.com/cogeotiff/rio-tiler/0b08b7f35a8b639cee2f35a0cb565034f7b55bfd/tests/fixtures/cog.tif'
cargo run --release --example serve -- "$COG_URL"
```

The pinned 800 KiB `rio-tiler` fixture is a public, range-capable COG for first-run checks. The server binds to `127.0.0.1:8080` by default and logs viewer and tile URLs on startup.

Open a built-in viewer (auto-centers on the dataset):

- <http://127.0.0.1:8080/maplibre>
- <http://127.0.0.1:8080/openlayers>
- <http://127.0.0.1:8080/leaflet>

Request the `0/0/0` tile directly:

```bash
curl --fail --output tile.png \
  'http://127.0.0.1:8080/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=gray&bidx=1'
```

Expected behavior:

- **In-bounds tile:** returns HTTP `200` and writes a PNG to `tile.png`.
- **Out-of-bounds tile:** a valid coordinate outside the source extent returns HTTP `204 No Content` (no synthetic blank PNG). Use a viewer to inspect in-bounds tiles at the dataset's computed center and zoom.

## Browse local files {#local-files}

Omit the URL argument to serve all `data/*.tif` and `data/*.tiff` files with a dataset switcher in the viewers:

```bash
mkdir -p data
cp /path/to/example.tif data/
cargo run --release --example serve
```

## Optional formats {#formats}

PNG is always enabled. Compile with the `webp` feature to enable lossless WebP output:

```bash
cargo run --release --features webp --example serve -- \
  https://example.com/cog.tif
```

`GET /formats` lists only the encoders compiled into the running binary.
