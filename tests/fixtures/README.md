# Synthetic correctness fixtures

Deterministic GeoTIFF fixtures for the integration test suite, generated from known synthetic pixel gradients with no external imagery. Regenerate all files with `python3 tests/fixtures/generate.py` (Python standard library only). The generated `.tif` files are checked in, so `cargo test` runs without fixture setup or downloads.

All IFDs are little-endian and pixel-interleaved. Data samples use an integer gradient with `0` as NoData in the southwest quadrant (`x < size / 4` and `y >= 3 * size / 4`); UInt16 fixtures scale sample values by `100`.

| File | Dimensions (base / overviews) | Tile size | Bands & pixel type | CRS & extent | Compression | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| `rgb_nodata.tif` | 64 × 64 / 32 × 32 | 32 × 32 | 3 × UInt8 | EPSG:4326, `[10, 20, 10.064, 20.064]` | None | Baseline RGB geographic fixture |
| `uint16.tif` | 64 × 64 / 32 × 32 | 32 × 32 | 1 × UInt16 | EPSG:4326, `[10, 20, 10.064, 20.064]` | None | Single-band high-bit-depth fixture |
| `projected.tif` | 64 × 64 / 32 × 32 | 32 × 32 | 3 × UInt8 | EPSG:3857, 100 m pixels at `(1113194.9, 2279430.9)` | None | Projected CRS near 10°E, 20°N |
| `rgb_deflate.tif` | 64 × 64 / 32 × 32 | 32 × 32 | 3 × UInt8 | EPSG:4326, `[10, 20, 10.064, 20.064]` | Deflate | Same grid as `rgb_nodata.tif` |
| `rgb_uint16_statistics.tif` | 1792 × 1792 / none | 256 × 256 | 3 × UInt16 | EPSG:4326, 0.001° pixels from `(10, 20.064)` | Deflate | Exercises band statistics and overview-free sampling |
| `mask_16_16.tif` | 32 × 32 / none | 16 × 16 data, 16 × 16 mask | 1 × UInt8 + 1-bit mask | EPSG:4326, 0.001° pixels from `(10, 20.064)` | None | Internal transparency mask: left half valid, right half masked |
| `mask_16_32.tif` | 32 × 32 / none | 16 × 16 data, 32 × 32 mask | 1 × UInt8 + 1-bit mask | EPSG:4326, 0.001° pixels from `(10, 20.064)` | None | Mask tiles larger than data tiles |
| `mask_32_16.tif` | 32 × 32 / none | 32 × 32 data, 16 × 16 mask | 1 × UInt8 + 1-bit mask | EPSG:4326, 0.001° pixels from `(10, 20.064)` | None | Data tiles larger than mask tiles |

Deflate fixtures use stdlib `zlib` at level 9; byte-level reproducibility depends on the system `zlib` implementation and version.

Missing required fixtures must fail tests. Large local imagery regressions belong in `#[ignore]` tests with the required filename stated in the ignore reason.
