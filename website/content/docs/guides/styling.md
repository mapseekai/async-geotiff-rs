---
title: Styling and band math
description: Configure raster rendering, stretches, band expressions, color formulas, and mosaic selection with Raster Style 3.0.
weight: 10
---

Style parsing uses `raster-style = "=0.4.0"` (protocol `3.0`, Rust 1.92) for `Tiler::tile` and `MosaicTiler::tile`. The SDK validates schema and semantics, and the renderer rejects unsupported capabilities, unknown fields, and duplicate singleton parameters before execution.

## Rust and HTTP inputs {#recipes}

### Rust API

```rust
use async_geotiff::style::TileStyle;

let style = TileStyle::from_json(r#"{
  "version": "3.0",
  "extensions": ["https://mapseekai.github.io/raster-style/extensions/raster/tile/v1.0.0/schema.json"],
  "renderer": {"type": "pseudocolor", "bidx": [1], "colormap_name": "viridis"},
  "stretch": {"method": "linear", "rescale": [[0, 3000]]},
  "raster:tile": {"format": "png", "tilesize": 256}
}"#)?;
```

- Entrypoints: `TileStyle::from_json`, `TileStyle::from_raster_query` (raw Q3 string without leading `?`), and `TileStyle::from_raster_style(&RasterStyle)` (`RasterStyle` is re-exported from `async_geotiff::style`).
- `TileStyle` is immutable: reparse the input to change a style. `raster_style_json()` returns normalized JSON; `format()` and `tilesize()` expose read-only output settings.
- Tile and Mosaic are versioned extensions: declare their exact schema URLs in `extensions` and place settings under `raster:tile` or `raster:mosaic`. Use `raster_style::encode_query` to encode a validated SDK document into Q3.

### HTTP Q3

Single-band pseudocolor:

```text
/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=pseudocolor&bidx=1&method=linear&rescale=0,3000&colormap_name=viridis
```

RGB with one range broadcast to all three outputs:

```text
version=3.0&type=rgb&bidx=1&bidx=2&bidx=3&method=linear&rescale=0,3000
```

- `dataset`, `mode`, and `_v` belong to the example server, not the style document; TMS and tile coordinates stay in the path.
- Pass raw query fragments to `from_raster_query` without pre-decoding: encode `+` as `%2B` and spaces as `%20`. In Q3, `extensions` holds the percent-encoded JSON URL array and `extension_fields` holds the percent-encoded JSON extension object.
- PNG is the default output format. Lossless WebP requires the `webp` feature, the Tile 1.0.0 extension with `raster:tile: {format: "webp", lossless: true}`, and a `.webp` path (path extension and style format must match).

## Renderers, stretch, and resampling {#stretch}

- **Renderers:** `gray`, `rgb`, `pseudocolor`, `categorized`, `single_color`.
- **Stretch methods:** All 7 methods are supported: `none`, `linear`, `minmax`, `percentile`, `stddev`, `histogram_equalization`, and `curve`.
  - `method=none` (or omitted) maps display paths to fixed `[0, 255]` without computing statistics.
  - `method=linear` requires `rescale` (one broadcast range or three per-channel ranges for RGB).
  - `range_policy=clamp|transparent` applies to display paths before color operations.
- **Colormaps and color controls:**
  - Named ramps use pinned `colorous` 256-entry tables: `viridis`, `magma`, `inferno`, `plasma`, `cividis`, `turbo`, `greys`.
  - Native `colormap` objects match exact data values; interval arrays use half-open `[lo, hi)` bounds (including the final interval). With explicit stretch or Gamma, `pseudocolor` indexes 0–255; `categorized` always matches exact data values.
  - `gray` supports `renderer_invert`; `single_color` accepts valid zero and negative values.
  - `opacity` multiplies output Alpha; quantized zero Alpha outputs transparent black.
- **Resampling:**
  - Numeric paths support `nearest`, `bilinear`, `cubic`, `cubic_spline`, `lanczos`, and `average`. Each dependency band is resampled independently while preserving validity masks.
  - `categorized` supports explicit exact-value tables with `nearest` only and always reads the base level (overviews are not guaranteed to preserve categories).
  - `cubic_spline` smooths at integer pixel centers, so it still runs even when the tile grid aligns with the source grid. `cubic`, `cubic_spline`, and `lanczos` preserve finite constant `f64` values near numeric limits without intermediate overflow; non-finite samples remain invalid.
  - Source Alpha bands are rejected before pixel reads.

## Statistical stretch grid {#statistical-grid}

Example Q3 parameters for statistical and curve methods:

```text
method=percentile&percentiles=2,98
method=stddev&stddev=2
method=histogram_equalization
method=curve&curves=[[[0,0],[128,0.5],[255,1]]]
```

- Percentiles use linear interpolation over sorted samples; standard deviation is population deviation; histogram equalization uses the empirical CDF without binning.
- Curve points use `[data_value, normalized_output]` (one broadcast curve or three RGB curves; percent-encode JSON in Q3 URLs).
- **Bound grid:** `Tiler` and `MosaicTiler` evaluate statistics on a fixed **1024 × 1024 EPSG:4326 grid** spanning the full source footprint (or union footprint of a fixed mosaic). Rows are north-up with equally spaced lon/lat centers, inheriting coverage and validity masks. Overview selection is fixed from each source's full extent at this grid size, independent of tile zoom, and runs the same resampling, NoData, expression, tuple validity, and mosaic stages. Statistics never use single-tile samples or unverified embedded GDAL summaries.
- **Sampling and edge cases:** Omitted `statistics` uses dataset/mosaic scope, `sample` accuracy, and at most 1,000,000 row-major evenly spaced grid cells. `statistics={"scope":"dataset","accuracy":"exact"}` visits all cells of this bound grid (not every native-resolution pixel). NoData samples are discarded without replacement; empty statistics render transparent; a constant range maps to `0.5`.
- **Caching and limits:** Resolved plans are shared across tiles and keyed by reader instance/order plus normalized style (up to 2 cached plans bound retained CDF storage). Overview reads and median buffers observe existing CPU and memory budgets and error if exceeded.
- **Mosaic and low-level rules:** `quadkey_zoom=0` MosaicJSON provides a fixed collection for statistics; partitioned MosaicJSON fails explicitly (flattening would drop coverage masks and regional paint order). Custom `MosaicSource` implementations must return an equivalent full-footprint asset set from `statistics_assets()`. Low-level `render(ImageData, ...)` requires a pre-resolved plan for statistical methods; use `Tiler` or `MosaicTiler` to bind it.

## Expressions and color formulas {#expressions}

### Band math expressions

Supports decimal literals, parentheses, unary minus, `+ - * /`, and 1-based `bN` references. RGB separates three channel expressions with `;`.

```text
version=3.0&type=gray&expression=(b5-b4)%2F(b5%2Bb4)&method=linear&rescale=-1,1
```

- `expression` and `bidx` are mutually exclusive; expressions can combine with supported Gamma operations.
- Verify band assignments in asset metadata (the NDVI example above assumes band 5 is NIR and band 4 is red).
- Invalid inputs, division by zero, and non-finite results render transparent.
- Input size is bounded by both the SDK and the arithmetic parser.

### Color formulas {#color-formulas}

`effects.color_formula` supports Gamma operations evaluated in array order:

```text
version=3.0&type=gray&bidx=1&color_formula=gamma%20rgb%202
```

## Mosaic extension {#mosaic}

With the default `mosaic` feature enabled, declare the official Mosaic 1.0.0 schema URL in `extensions` and add `raster:mosaic`:

```json
"raster:mosaic": {"pixel_selection": "highest", "stage": "after_channels", "rank_channel": 1}
```

- All five methods (`first`, `highest`, `lowest`, `mean`, `median`) support `before_channels` and `after_channels`.
- Call `mosaic.tile(coord, &style).await?` (or `tile_with_options(coord, &style, &options)` for deadlines and cancellation).
- `rank_channel` is 1-based and applies only to `highest` and `lowest`: `before_channels` indexes deduplicated source dependencies sorted by source band number; `after_channels` indexes output channel order.
- Only complete valid tuples from a single source participate (channels are never mixed across sources). Gamma, colormaps, and opacity run once after merging. Source Alpha bands remain unsupported.
- Asset lists stay outside the style (supplied by MosaicJSON, STAC, or a custom `MosaicSource`); see the [mosaics guide](/docs/guides/mosaics/).

## Unsupported capabilities {#unsupported}

Requests using any of the following fail explicitly before execution:

- External statistics snapshots (`statistics.ref`), `viewport` scope, partitioned MosaicJSON statistical stretches, and unbound dynamic STAC statistical stretches.
- Metadata calibration other than `none`, `index`, continuous `color_mapping`, and source palettes.
- `mode` resampling, terrain rendering, source Alpha bands, functions/conditionals/scientific notation in expressions.
- Color formula operations other than Gamma, third-party extensions, JPEG, and lossy WebP.

## Migration summary {#migration}

Removed APIs: `from_query`, `from_pairs`, `ValidatedTileStyle`, `compile_validated`, mutable `TileStyle` fields, `Stretch`, `ColourDefinition`, `Colour`, `lut_from_stops`, and the standalone mosaic selection argument. `TileStyle::default()` is gray band 1 with fixed `[0, 255]` mapping. HTTP requires `version=3.0&type=...`; all viewers emit Q3 only.

| Legacy input | Raster Style 3.0 input |
| --- | --- |
| `bidx=1&colormap_name=viridis&rescale=0,3000` | Add `version=3.0&type=pseudocolor&method=linear` |
| Three identical RGB `rescale` ranges | One broadcast `rescale`; set `type=rgb` and three `bidx` values |
| Omitted stretch (auto-`stddev` for non-U8) | Fixed `[0, 255]`; pass an explicit stretch when needed |
| Continuous stops in `colormap` | Not interchangeable: native arrays are interval tables (`color_mapping` unsupported) |
| `stretch=percent&pc=2,98` | `method=percentile&percentiles=2,98` |
