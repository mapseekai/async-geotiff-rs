//! Coarse-grid warp approximation.
//!
//! Sample a 32×32 grid in destination pixel space through PROJ once (batched);
//! bilinear-interpolate intermediate dst→src pixel coords; sample source pixels
//! with the chosen kernel.

use ndarray::{Array2, Array3};

use crate::bounds::{Bbox, GeoTransform};
use crate::crs::Crs;
use crate::error::{AgError, AgResult};
use crate::pixel::{ImageData, PixelData};
use crate::warp::resampler::{BandView, Resampling};

const WARP_EDGE_EPSILON_PX: f64 = 1e-9;
const WARP_GRID_SIZE: usize = 32;
const TILE_AFFINE_MAX_ERR_PX: f64 = 0.33;

/// Source-pixel coords `(sc, sr)` for every dst column of dst row `r`,
/// using the warp grid, converted from corner coordinates to sample centers.
fn row_src_coords(
    r: usize,
    dst_height: usize,
    dst_width: usize,
    col_table: &[(usize, usize, f64)],
    grid_src_pixels: &[(f64, f64)],
) -> Vec<(f64, f64)> {
    let gi = (r as f64 + 0.5) * (WARP_GRID_SIZE as f64) / (dst_height as f64);
    let i0 = (gi.floor() as usize).min(WARP_GRID_SIZE - 1);
    let i1 = i0 + 1;
    let di = gi - i0 as f64;
    let row_i0 = i0 * (WARP_GRID_SIZE + 1);
    let row_i1 = i1 * (WARP_GRID_SIZE + 1);
    let mut out = Vec::with_capacity(dst_width);
    for &(j0, j1, dj) in col_table.iter() {
        let p00 = grid_src_pixels[row_i0 + j0];
        let p01 = grid_src_pixels[row_i0 + j1];
        let p10 = grid_src_pixels[row_i1 + j0];
        let p11 = grid_src_pixels[row_i1 + j1];
        let w00 = (1.0 - di) * (1.0 - dj);
        let w01 = (1.0 - di) * dj;
        let w10 = di * (1.0 - dj);
        let w11 = di * dj;
        let sc = p00.0 * w00 + p01.0 * w01 + p10.0 * w10 + p11.0 * w11;
        let sr = p00.1 * w00 + p01.1 * w01 + p10.1 * w10 + p11.1 * w11;
        // GeoTransform uses pixel corners; samplers use integer centers.
        out.push((sc - 0.5, sr - 0.5));
    }
    out
}

/// Reproject all source bands onto a destination rectangle and pixel grid.
///
/// Sampling excludes invalid source pixels. Output pixels without valid support
/// or with unprojectable coordinates are marked invalid. Returns an error for
/// malformed grids, unsupported CRS transformations, or requests exceeding the
/// active resource budget.
pub fn warp(
    src: &ImageData,
    dst_crs: &Crs,
    dst_bbox: Bbox,
    dst_width: usize,
    dst_height: usize,
    resampling: Resampling,
) -> AgResult<ImageData> {
    warp_bands(
        src, None, dst_crs, dst_bbox, dst_width, dst_height, resampling,
    )
}

/// Warp a nonempty list of validated source band indices with independent interpolation validity.
#[allow(clippy::too_many_arguments)]
pub(crate) fn warp_selected(
    src: &ImageData,
    selected: &[usize],
    dst_crs: &Crs,
    dst_bbox: Bbox,
    dst_width: usize,
    dst_height: usize,
    resampling: Resampling,
) -> AgResult<ImageData> {
    warp_bands(
        src,
        Some(selected),
        dst_crs,
        dst_bbox,
        dst_width,
        dst_height,
        resampling,
    )
}

#[allow(clippy::too_many_arguments)]
fn warp_bands(
    src: &ImageData,
    selected: Option<&[usize]>,
    dst_crs: &Crs,
    dst_bbox: Bbox,
    dst_width: usize,
    dst_height: usize,
    resampling: Resampling,
) -> AgResult<ImageData> {
    let source_shape = (src.pixels.bands(), src.pixels.height(), src.pixels.width());
    if dst_width == 0
        || dst_height == 0
        || source_shape.0 == 0
        || source_shape.1 == 0
        || source_shape.2 == 0
        || src
            .mask
            .as_ref()
            .is_some_and(|m| m.dim() != (source_shape.1, source_shape.2))
        || ![dst_bbox.xmin, dst_bbox.ymin, dst_bbox.xmax, dst_bbox.ymax]
            .iter()
            .all(|v| v.is_finite())
        || dst_bbox.width() <= 0.0
        || dst_bbox.height() <= 0.0
    {
        return Err(AgError::Warp(
            "invalid source shape, mask, or target grid".into(),
        ));
    }
    let dst_transform = GeoTransform::from_gdal(&[
        dst_bbox.xmin,
        dst_bbox.width() / dst_width as f64,
        0.0,
        dst_bbox.ymax,
        0.0,
        -dst_bbox.height() / dst_height as f64,
    ]);

    let src_inv = src
        .transform
        .inverse()
        .ok_or_else(|| AgError::Warp("src GeoTransform not invertible".into()))?;

    // Fast path: same CRS — SIMD-accelerated crop+resize via
    // fast_image_resize. Only when the tile maps *fully inside* the source
    // image: warp_same_crs_nearest clamps its CropBox to the image and resizes that
    // into the full dst tile, so a boundary tile (mapping partly outside
    // the COG) would stretch the valid strip across the whole tile. Such
    // tiles fall through to the scalar grid path below, which returns
    // transparent fill for out-of-bounds source coords. WARP_EDGE_EPSILON_PX
    // permits only numerical rounding, not a cropped half-pixel halo.
    let origin = src.transform.forward(0.0, 0.0);
    let col_axis = src.transform.forward(1.0, 0.0);
    let row_axis = src.transform.forward(0.0, 1.0);
    let is_north_up = col_axis.0 > origin.0
        && row_axis.1 < origin.1
        && col_axis.1 == origin.1
        && row_axis.0 == origin.0;
    let nearest_pixels =
        if selected.is_none() && resampling == Resampling::Nearest && src.nodata.is_none() {
            match &src.pixels {
                PixelData::U8(pixels) => Some(NearestPixels::U8(pixels)),
                PixelData::U16(pixels) => Some(NearestPixels::U16(pixels)),
                _ => None,
            }
        } else {
            None
        };
    if let Some(pixels) = nearest_pixels.filter(|_| &src.crs == dst_crs && is_north_up) {
        let (lx, ty) = src_inv.forward(dst_bbox.xmin, dst_bbox.ymax);
        let (rx, by) = src_inv.forward(dst_bbox.xmax, dst_bbox.ymin);
        let (x0, x1) = (lx.min(rx), lx.max(rx));
        let (y0, y1) = (ty.min(by), ty.max(by));
        let sw = src.pixels.width() as f64;
        let sh = src.pixels.height() as f64;
        let is_fully_in_bounds = x0 >= -WARP_EDGE_EPSILON_PX
            && y0 >= -WARP_EDGE_EPSILON_PX
            && x1 <= sw + WARP_EDGE_EPSILON_PX
            && y1 <= sh + WARP_EDGE_EPSILON_PX;
        if is_fully_in_bounds {
            return warp_same_crs_nearest(
                src,
                pixels,
                dst_crs,
                dst_bbox,
                dst_width,
                dst_height,
                src_inv,
                dst_transform,
            );
        }
    }

    // Cross-CRS path: coarse 32×32 grid through PROJ + bilinear interpolation
    // of intermediate dst→src pixel coords. The Projector is fetched from a
    // thread-local cache (see `projection::with_cached`) so back-to-back
    // tile requests on the same worker thread skip PROJ context init.
    let grid_src_pixels = source_control_grid(src_inv, &src.crs, dst_crs, dst_bbox)?;

    // -- 方案2 fast path --
    // If the whole-tile mapping is well-approximated by an axis-aligned
    // rectangle in src pixel space (true for 4326↔3857 in mid-latitudes
    // over one XYZ tile), reuse the same-CRS warp_same_crs_nearest SIMD path with a
    // CropBox derived from the grid corners. We accept the path when the
    // max residual at the interior grid samples is below 0.5 src pixels —
    // i.e. sub-pixel error, invisible after resampling.
    if let Some(pixels) = nearest_pixels.filter(|_| &src.crs != dst_crs || is_north_up) {
        if let Some(out) = try_tile_affine(
            src,
            pixels,
            dst_crs,
            dst_bbox,
            dst_width,
            dst_height,
            dst_transform,
            &grid_src_pixels,
            WARP_GRID_SIZE,
        )? {
            return Ok(out);
        }
    }

    // Geometry is shared; selected bands are converted and sampled one at a
    // time to bound source-sized F64 scratch and preserve per-band NoData.
    let all_bands: Vec<_> = (0..src.pixels.bands()).collect();
    let selected_bands = selected.unwrap_or(&all_bands);
    let bands = selected_bands.len();
    let fill = src.nodata.unwrap_or(0.0);
    let (src_h, src_w) = (src.pixels.height(), src.pixels.width());

    // Per-column precomputation: j0/j1/dj table reused for every row.
    // Pixel-center sampling: dst column c spans world width 1/dst_width of the
    // tile; its centre maps to fractional grid index
    // `(c + 0.5) / dst_width * WARP_GRID_SIZE`.
    // Earlier (c / dst_width) put the sample at the pixel corner, causing a
    // 0.5-px global offset versus gdalwarp / rio-tiler.
    let col_table: Vec<(usize, usize, f64)> = (0..dst_width)
        .map(|c| {
            let gj = (c as f64 + 0.5) * (WARP_GRID_SIZE as f64) / (dst_width as f64);
            let j0 = (gj.floor() as usize).min(WARP_GRID_SIZE - 1);
            (j0, j0 + 1, gj - j0 as f64)
        })
        .collect();

    use rayon::prelude::*;
    let is_average = matches!(resampling, Resampling::Average);
    let footprint_corners = matches!(resampling, Resampling::Average | Resampling::Mode)
        .then(|| {
            source_pixel_corners(
                src_inv,
                &src.crs,
                dst_crs,
                dst_transform,
                dst_width,
                dst_height,
            )
        })
        .transpose()?;
    let mercator_pair = (crate::warp::projection::is_epsg(dst_crs, 4326)
        && crate::warp::projection::is_epsg(&src.crs, 3857))
        || (crate::warp::projection::is_epsg(dst_crs, 3857)
            && crate::warp::projection::is_epsg(&src.crs, 4326));
    let coord_rows: Vec<Vec<(f64, f64)>> = (0..dst_height)
        .map(|r| {
            if mercator_pair {
                // Mercator is nonlinear near the poles but affine along each
                // target row. Two exact projections avoid coarse-grid edge holes.
                let mut ends = [
                    dst_transform.forward(0.5, r as f64 + 0.5),
                    dst_transform.forward(dst_width as f64 - 0.5, r as f64 + 0.5),
                ];
                crate::warp::projection::convert_batch(dst_crs, &src.crs, &mut ends)?;
                let [a, b] = ends.map(|(x, y)| src_inv.forward(x, y));
                return Ok((0..dst_width)
                    .map(|c| {
                        let t = c as f64 / (dst_width - 1).max(1) as f64;
                        (a.0 + (b.0 - a.0) * t - 0.5, a.1 + (b.1 - a.1) * t - 0.5)
                    })
                    .collect());
            }
            Ok(row_src_coords(
                r,
                dst_height,
                dst_width,
                &col_table,
                &grid_src_pixels,
            ))
        })
        .collect::<AgResult<_>>()?;
    // Nearest needs only the sampled integer value and its validity, not a
    // source-sized F64 band and numeric mask. Keep interpolation on F64 below.
    if selected.is_some() && resampling == Resampling::Nearest {
        let native = match &src.pixels {
            PixelData::U8(a) => {
                let (pixels, mask) = sample_nearest_native(
                    a,
                    selected_bands,
                    &coord_rows,
                    src.mask.as_ref(),
                    src.nodata,
                    fill.round().clamp(0.0, 255.0) as u8,
                );
                Some((PixelData::U8(pixels), mask))
            }
            PixelData::U16(a) => {
                let (pixels, mask) = sample_nearest_native(
                    a,
                    selected_bands,
                    &coord_rows,
                    src.mask.as_ref(),
                    src.nodata,
                    fill.round().clamp(0.0, 65535.0) as u16,
                );
                Some((PixelData::U16(pixels), mask))
            }
            _ => None,
        };
        if let Some((pixels, mask)) = native {
            return Ok(ImageData {
                pixels,
                mask: Some(mask),
                bbox: dst_bbox,
                crs: dst_crs.clone(),
                transform: dst_transform,
                nodata: None,
            });
        }
    }
    let src_f64 = selected.is_none().then(|| src.pixels.as_f64());
    let needs_numeric_mask =
        src.nodata.is_some() || matches!(src.pixels, PixelData::F32(_) | PixelData::F64(_));
    let joint_mask = src_f64.as_ref().filter(|_| needs_numeric_mask).map(|a| {
        Array2::from_shape_fn((src_h, src_w), |(r, c)| {
            src.mask.as_ref().is_none_or(|m| m[[r, c]])
                && (0..bands).all(|b| {
                    let v = a[[b, r, c]];
                    v.is_finite() && src.nodata.is_none_or(|nd| nd.is_nan() || v != nd)
                })
        })
    });
    let mut out = Array3::<f64>::zeros((bands, dst_height, dst_width));
    let mut mask = Array2::<bool>::from_elem((dst_height, dst_width), true);
    for (output_band, &source_band) in selected_bands.iter().enumerate() {
        let converted = if src_f64.is_some() || matches!(src.pixels, PixelData::F64(_)) {
            None
        } else {
            Some(src.pixels.band_to_f64(source_band))
        };
        let band_view = if let Some(a) = &src_f64 {
            a.index_axis(ndarray::Axis(0), source_band)
        } else if let PixelData::F64(a) = &src.pixels {
            a.index_axis(ndarray::Axis(0), source_band)
        } else {
            converted.as_ref().expect("non-F64 band conversion").view()
        };
        let numeric_mask = (selected.is_some() && needs_numeric_mask).then(|| {
            Array2::from_shape_fn((src_h, src_w), |(r, c)| {
                let v = band_view[[r, c]];
                src.mask.as_ref().is_none_or(|m| m[[r, c]])
                    && v.is_finite()
                    && src.nodata.is_none_or(|nd| nd.is_nan() || v != nd)
            })
        });
        let source_mask = numeric_mask
            .as_ref()
            .or(joint_mask.as_ref())
            .or(src.mask.as_ref());
        let band = match source_mask {
            Some(mask) => BandView::try_new(band_view, mask.view())?,
            None => BandView::unmasked(band_view),
        };
        let mut dst_band = out.index_axis_mut(ndarray::Axis(0), output_band);
        dst_band
            .as_slice_mut()
            .expect("contiguous output band")
            .par_chunks_mut(dst_width)
            .zip(
                mask.as_slice_mut()
                    .expect("contiguous output mask")
                    .par_chunks_mut(dst_width),
            )
            .enumerate()
            .for_each(|(r, (band_row, mask_row))| {
                let coords = &coord_rows[r];
                for (c, &(sc, sr)) in coords.iter().enumerate() {
                    let value = if let Some(corners) = &footprint_corners {
                        let top = r * (dst_width + 1) + c;
                        let bottom = (r + 1) * (dst_width + 1) + c;
                        let footprint = [
                            corners[top],
                            corners[top + 1],
                            corners[bottom + 1],
                            corners[bottom],
                        ];
                        if is_average {
                            resampling.sample_average_polygon(&band, footprint, f64::NAN)
                        } else {
                            resampling.sample_mode_polygon(&band, footprint, (sc, sr), f64::NAN)
                        }
                    } else {
                        resampling.sample_masked(&band, sc, sr, f64::NAN)
                    };
                    mask_row[c] &= value.is_finite();
                    band_row[c] = if value.is_finite() { value } else { fill };
                }
            });
    }

    // Preserve the native display dtype across geometry paths. Otherwise an
    // interpolated U8 RGB image would unexpectedly enter float auto-stretch.
    // Wide integer/F64 sources retain F64 rather than losing bits via F32.
    let pixels = if selected.is_some() && resampling != Resampling::Nearest {
        PixelData::F64(out)
    } else {
        match src.pixels {
            PixelData::U8(_) => PixelData::U8(out.mapv(|v| v.round().clamp(0.0, 255.0) as u8)),
            PixelData::U16(_) => PixelData::U16(out.mapv(|v| v.round().clamp(0.0, 65535.0) as u16)),
            PixelData::F32(_) => PixelData::F32(out.mapv(|v| v as f32)),
            _ => PixelData::F64(out),
        }
    };
    Ok(ImageData {
        pixels,
        mask: Some(mask),
        bbox: dst_bbox,
        crs: dst_crs.clone(),
        transform: dst_transform,
        nodata: if selected.is_some() { None } else { src.nodata },
    })
}

fn source_control_grid(
    src_inverse: GeoTransform,
    src_crs: &Crs,
    dst_crs: &Crs,
    dst_bbox: Bbox,
) -> AgResult<Vec<(f64, f64)>> {
    let mut points = Vec::with_capacity((WARP_GRID_SIZE + 1) * (WARP_GRID_SIZE + 1));
    for r in 0..=WARP_GRID_SIZE {
        for c in 0..=WARP_GRID_SIZE {
            points.push((
                dst_bbox.xmin + c as f64 * dst_bbox.width() / WARP_GRID_SIZE as f64,
                dst_bbox.ymax - r as f64 * dst_bbox.height() / WARP_GRID_SIZE as f64,
            ));
        }
    }
    crate::warp::projection::convert_batch_partial(dst_crs, src_crs, &mut points)?;
    for point in &mut points {
        *point = src_inverse.forward(point.0, point.1);
    }
    Ok(points)
}

/// Exact target pixel edges shared by area and categorical footprint sampling.
fn source_pixel_corners(
    src_inverse: GeoTransform,
    src_crs: &Crs,
    dst_crs: &Crs,
    dst_transform: GeoTransform,
    dst_width: usize,
    dst_height: usize,
) -> AgResult<Vec<(f64, f64)>> {
    let corner_count = dst_width
        .checked_add(1)
        .and_then(|w| dst_height.checked_add(1).and_then(|h| w.checked_mul(h)))
        .ok_or_else(|| AgError::Warp("pixel corner dimensions overflow".into()))?;
    let mut points = Vec::with_capacity(corner_count);
    for r in 0..=dst_height {
        for c in 0..=dst_width {
            points.push(dst_transform.forward(c as f64, r as f64));
        }
    }
    if crate::warp::projection::is_epsg(dst_crs, 4326)
        && crate::warp::projection::is_epsg(src_crs, 3857)
    {
        // Area edges at the poles use the finite domain limit, without moving sample centers.
        for (_, latitude) in &mut points {
            if latitude.abs() == 90.0 {
                *latitude = latitude.signum() * 90.0_f64.next_down();
            }
        }
    }
    crate::warp::projection::convert_batch_partial(dst_crs, src_crs, &mut points)?;
    for point in &mut points {
        let (c, r) = src_inverse.forward(point.0, point.1);
        *point = (c - 0.5, r - 0.5);
    }
    Ok(points)
}

fn sample_nearest_native<T: Copy + Default + Into<f64> + Send + Sync>(
    source: &Array3<T>,
    selected: &[usize],
    coords: &[Vec<(f64, f64)>],
    source_mask: Option<&Array2<bool>>,
    nodata: Option<f64>,
    fill: T,
) -> (Array3<T>, Array2<bool>) {
    use rayon::prelude::*;
    let (height, width) = (coords.len(), coords[0].len());
    let (src_h, src_w) = (source.shape()[1], source.shape()[2]);
    let mut output = Array3::from_elem((selected.len(), height, width), fill);
    let mut mask = Array2::from_elem((height, width), true);
    for (b, &source_band) in selected.iter().enumerate() {
        let band = source.index_axis(ndarray::Axis(0), source_band);
        output
            .index_axis_mut(ndarray::Axis(0), b)
            .as_slice_mut()
            .expect("contiguous output band")
            .par_chunks_mut(width)
            .zip(
                mask.as_slice_mut()
                    .expect("contiguous output mask")
                    .par_chunks_mut(width),
            )
            .enumerate()
            .for_each(|(r, (row, mask_row))| {
                for (c, &(sc, sr)) in coords[r].iter().enumerate() {
                    let in_bounds = sc.is_finite()
                        && sr.is_finite()
                        && sc >= -0.5
                        && sr >= -0.5
                        && sc <= (src_w - 1) as f64 + 0.5
                        && sr <= (src_h - 1) as f64 + 0.5;
                    let valid = if in_bounds {
                        let x = sc.clamp(0.0, (src_w - 1) as f64).round() as usize;
                        let y = sr.clamp(0.0, (src_h - 1) as f64).round() as usize;
                        let value = band[[y, x]];
                        let valid = source_mask.is_none_or(|m| m[[y, x]])
                            && nodata.is_none_or(|nd| nd.is_nan() || value.into() != nd);
                        if valid {
                            row[c] = value;
                        }
                        valid
                    } else {
                        false
                    };
                    mask_row[c] &= valid;
                }
            });
    }
    (output, mask)
}

/// 方案2 — Whole-tile affine approximation for cross-CRS warps.
///
/// Returns `Ok(Some(...))` and short-circuits when the cross-CRS mapping
/// over this tile is well-approximated by an axis-aligned rectangle in src
/// pixel space (the common case for 4326↔3857 within one XYZ tile away
/// from the poles). Returns `Ok(None)` and lets the caller fall through to
/// the per-pixel scalar sampler when the approximation fails.
///
/// Validates the rectangular approximation against the control grid; this
/// is a bounded approximation, not a claim of exact GDAL transformer parity.
#[allow(clippy::too_many_arguments)]
fn try_tile_affine(
    src: &ImageData,
    nearest: NearestPixels<'_>,
    dst_crs: &Crs,
    dst_bbox: Bbox,
    dst_width: usize,
    dst_height: usize,
    dst_transform: GeoTransform,
    grid_src_pixels: &[(f64, f64)],
    grid_size: usize,
) -> AgResult<Option<ImageData>> {
    let idx = |i: usize, j: usize| i * (grid_size + 1) + j;
    let p00 = grid_src_pixels[idx(0, 0)];
    let p0n = grid_src_pixels[idx(0, grid_size)];
    let pn0 = grid_src_pixels[idx(grid_size, 0)];
    let pnn = grid_src_pixels[idx(grid_size, grid_size)];

    // Crop/resize only represents increasing, axis-aligned source axes.
    // A bilinear four-corner fit can be exact for shear and still be an
    // incorrect model for the rectangular crop actually sent to resize.
    if !grid_src_pixels
        .iter()
        .all(|&(x, y)| x.is_finite() && y.is_finite())
        || p0n.0 <= p00.0
        || pn0.1 <= p00.1
    {
        return Ok(None);
    }

    // Compare every control point with the axis-aligned rectangle actually
    // supplied to resize, rather than with a potentially sheared quadrilateral.
    let mut max_err2 = 0.0_f64;
    for i in 0..=grid_size {
        let di = i as f64 / grid_size as f64;
        for j in 0..=grid_size {
            let dj = j as f64 / grid_size as f64;
            let predict_x = p00.0 + (p0n.0 - p00.0) * dj;
            let predict_y = p00.1 + (pn0.1 - p00.1) * di;
            let actual = grid_src_pixels[idx(i, j)];
            let dx = predict_x - actual.0;
            let dy = predict_y - actual.1;
            let err2 = dx * dx + dy * dy;
            if err2 > max_err2 {
                max_err2 = err2;
            }
        }
    }
    if max_err2.sqrt() > TILE_AFFINE_MAX_ERR_PX {
        return Ok(None);
    }

    // Additionally check the mapping is axis-aligned (no shear/rotation):
    // along the top edge the src_y should be ~constant; along the left edge
    // the src_x should be ~constant.
    let top_y_drift = (p00.1 - p0n.1).abs();
    let left_x_drift = (p00.0 - pn0.0).abs();
    if top_y_drift > TILE_AFFINE_MAX_ERR_PX || left_x_drift > TILE_AFFINE_MAX_ERR_PX {
        return Ok(None);
    }

    // Build the CropBox: src-pixel bbox of the 4 corner mappings.
    let min_x = p00.0.min(p0n.0).min(pn0.0).min(pnn.0);
    let max_x = p00.0.max(p0n.0).max(pn0.0).max(pnn.0);
    let min_y = p00.1.min(p0n.1).min(pn0.1).min(pnn.1);
    let max_y = p00.1.max(p0n.1).max(pn0.1).max(pnn.1);
    if max_x <= min_x || max_y <= min_y {
        return Ok(None);
    }

    let src_h = src.pixels.height() as f64;
    let src_w = src.pixels.width() as f64;

    // Boundary correctness: if the tile maps partly outside the source
    // image, clamping the CropBox to the image and resizing it into the
    // full dst tile stretches the valid strip across the whole tile
    // (smeared edges on COG-perimeter tiles at deep zoom). Fall back to the
    // scalar sampler, which returns transparent fill for out-of-bounds src
    // coords. Only floating-point rounding tolerance is allowed here:
    // clamping a half-pixel halo would change the extent being resized.
    if min_x < -WARP_EDGE_EPSILON_PX
        || min_y < -WARP_EDGE_EPSILON_PX
        || max_x > src_w + WARP_EDGE_EPSILON_PX
        || max_y > src_h + WARP_EDGE_EPSILON_PX
    {
        return Ok(None);
    }

    let crop_left = min_x.max(0.0);
    let crop_top = min_y.max(0.0);
    let crop_right = max_x.min(src_w);
    let crop_bottom = max_y.min(src_h);
    let crop_w = (crop_right - crop_left).max(1e-9);
    let crop_h = (crop_bottom - crop_top).max(1e-9);

    let pixels = nearest.resize(dst_width, dst_height, (crop_left, crop_top, crop_w, crop_h))?;

    tracing::debug!(
        max_err_px = max_err2.sqrt(),
        crop = ?(crop_left, crop_top, crop_w, crop_h),
        "cross-CRS subtile-affine fast path"
    );

    let mask = resample_mask_nearest(
        src.mask.as_ref(),
        (crop_left, crop_top, crop_w, crop_h),
        dst_width,
        dst_height,
    )?;

    Ok(Some(ImageData {
        pixels,
        mask,
        bbox: dst_bbox,
        crs: dst_crs.clone(),
        transform: dst_transform,
        nodata: src.nodata,
    }))
}

/// Nearest-neighbor crop and resize for an in-bounds, north-up, same-CRS grid.
#[allow(clippy::too_many_arguments)]
fn warp_same_crs_nearest(
    src: &ImageData,
    nearest: NearestPixels<'_>,
    dst_crs: &Crs,
    dst_bbox: Bbox,
    dst_width: usize,
    dst_height: usize,
    src_inv: GeoTransform,
    dst_transform: GeoTransform,
) -> AgResult<ImageData> {
    let (left_px, top_px) = src_inv.forward(dst_bbox.xmin, dst_bbox.ymax);
    let (right_px, bottom_px) = src_inv.forward(dst_bbox.xmax, dst_bbox.ymin);
    let crop_left = left_px.min(right_px).max(0.0);
    let crop_top = top_px.min(bottom_px).max(0.0);
    let crop_w = (right_px - left_px).abs();
    let crop_h = (bottom_px - top_px).abs();

    let src_h = src.pixels.height();
    let src_w = src.pixels.width();
    if src_w == 0 || src_h == 0 || crop_w <= 0.0 || crop_h <= 0.0 {
        return Err(AgError::Warp("empty crop or source".into()));
    }

    let crop_right = (crop_left + crop_w).min(src_w as f64);
    let crop_bottom = (crop_top + crop_h).min(src_h as f64);
    let crop_w_clamped = (crop_right - crop_left).max(1e-9);
    let crop_h_clamped = (crop_bottom - crop_top).max(1e-9);

    let pixels = nearest.resize(
        dst_width,
        dst_height,
        (crop_left, crop_top, crop_w_clamped, crop_h_clamped),
    )?;

    let mask = resample_mask_nearest(
        src.mask.as_ref(),
        (crop_left, crop_top, crop_w_clamped, crop_h_clamped),
        dst_width,
        dst_height,
    )?;

    Ok(ImageData {
        pixels,
        mask,
        bbox: dst_bbox,
        crs: dst_crs.clone(),
        transform: dst_transform,
        nodata: src.nodata,
    })
}

#[derive(Clone, Copy)]
enum NearestPixels<'a> {
    U8(&'a Array3<u8>),
    U16(&'a Array3<u16>),
}

impl NearestPixels<'_> {
    fn resize(
        self,
        width: usize,
        height: usize,
        crop: (f64, f64, f64, f64),
    ) -> AgResult<PixelData> {
        use fast_image_resize as fr;

        let options = fr::ResizeOptions::new()
            .resize_alg(fr::ResizeAlg::Nearest)
            .crop(crop.0, crop.1, crop.2, crop.3);
        match self {
            Self::U8(pixels) => {
                resize_bands(pixels, fr::PixelType::U8, width, height, &options).map(PixelData::U8)
            }
            Self::U16(pixels) => resize_bands(pixels, fr::PixelType::U16, width, height, &options)
                .map(PixelData::U16),
        }
    }
}

/// Resample an `Array2<bool>` validity mask through the same crop+resize
/// transform as the data bands, using `fast_image_resize`'s nearest-neighbour
/// SIMD path on a u8 (0/255) representation. Returns `None` when `src_mask`
/// is `None`; this is the helper that closes the "mask dropped on fast
/// path" correctness gap between the SIMD warp and the scalar fallback.
fn resample_mask_nearest(
    src_mask: Option<&ndarray::Array2<bool>>,
    crop: (f64, f64, f64, f64),
    dst_width: usize,
    dst_height: usize,
) -> AgResult<Option<ndarray::Array2<bool>>> {
    use fast_image_resize as fr;
    let Some(mask) = src_mask else {
        return Ok(None);
    };
    let (h, w) = mask.dim();
    let bytes: Vec<u8> = mask.iter().map(|&v| if v { 255u8 } else { 0u8 }).collect();
    let src_img = fr::images::Image::from_vec_u8(w as u32, h as u32, bytes, fr::PixelType::U8)
        .map_err(|e| AgError::Warp(format!("mask resize src: {e}")))?;
    let mut dst_img =
        fr::images::Image::new(dst_width as u32, dst_height as u32, fr::PixelType::U8);
    // Always nearest for masks — bilinear/cubic smudges sharp boundaries.
    let mask_opts = fr::ResizeOptions::new()
        .resize_alg(fr::ResizeAlg::Nearest)
        .crop(crop.0, crop.1, crop.2, crop.3);
    let mut resizer = fr::Resizer::new();
    resizer
        .resize(&src_img, &mut dst_img, Some(&mask_opts))
        .map_err(|e| AgError::Warp(format!("mask resize: {e}")))?;
    let dst_bytes = dst_img.into_vec();
    let bools: Vec<bool> = dst_bytes.iter().map(|&v| v != 0).collect();
    let out = ndarray::Array2::from_shape_vec((dst_height, dst_width), bools)
        .map_err(|e| AgError::Warp(format!("mask reshape: {e}")))?;
    Ok(Some(out))
}

/// Per-band loop driving `fast_image_resize`, parallelised over bands via
/// rayon. Each thread gets its own `Resizer` (cheap to construct), so RGB
/// or RGBA tiles see a 3-4x speedup on multi-core machines.
#[allow(clippy::too_many_arguments)]
fn resize_bands<T: bytemuck::Pod + Default + Send + Sync>(
    src_arr: &Array3<T>,
    pixel_type: fast_image_resize::PixelType,
    dst_width: usize,
    dst_height: usize,
    options: &fast_image_resize::ResizeOptions,
) -> AgResult<Array3<T>> {
    use fast_image_resize as fr;
    use ndarray::Axis;
    use rayon::prelude::*;
    let bands = src_arr.shape()[0];
    let src_h = src_arr.shape()[1];
    let src_w = src_arr.shape()[2];
    let dst_band_len = dst_width
        .checked_mul(dst_height)
        .ok_or_else(|| AgError::Warp("resize destination dimensions overflow".into()))?;
    if dst_band_len == 0 {
        return Err(AgError::Warp("empty resize destination".into()));
    }
    let output_len = bands
        .checked_mul(dst_band_len)
        .ok_or_else(|| AgError::Warp("resize output dimensions overflow".into()))?;
    let mut output = vec![T::default(); output_len];

    // Run each band's fast_image_resize call in parallel; each rayon worker
    // owns its own Resizer (construction is microseconds, plenty cheaper
    // than the SIMD convolution it amortises across).
    output
        .par_chunks_mut(dst_band_len)
        .enumerate()
        .try_for_each(|(b, dst_band)| -> AgResult<()> {
            let band = src_arr.index_axis(Axis(0), b);
            let fallback;
            let src_pixels = if let Some(contiguous) = band.as_slice() {
                contiguous
            } else {
                fallback = band.iter().copied().collect::<Vec<T>>();
                &fallback
            };
            let src_img = fr::images::ImageRef::new(
                src_w as u32,
                src_h as u32,
                bytemuck::cast_slice(src_pixels),
                pixel_type,
            )
            .map_err(|e| AgError::Warp(format!("fast_image_resize src: {e}")))?;
            let mut dst_img = fr::images::Image::from_slice_u8(
                dst_width as u32,
                dst_height as u32,
                bytemuck::cast_slice_mut(dst_band),
                pixel_type,
            )
            .map_err(|e| AgError::Warp(format!("fast_image_resize dst: {e}")))?;
            let mut local = fr::Resizer::new();
            local
                .resize(&src_img, &mut dst_img, Some(options))
                .map_err(|e| AgError::Warp(format!("fast_image_resize: {e}")))?;
            Ok(())
        })?;
    Array3::from_shape_vec((bands, dst_height, dst_width), output)
        .map_err(|e| AgError::Warp(format!("resize output reshape: {e}")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn mode_warp_uses_exact_rotated_and_sheared_footprints() {
        for (values, transform, bbox) in [
            (
                [9., 2., 9., 3., 1., 4., 9., 5., 9.],
                [0., 1., 1., 0., -1., 1.],
                Bbox::new(2., -1., 4., 1.),
            ),
            (
                [9., 1., 9., 2., 1., 9., 2., 9., 9.],
                [0., 1., 1. / 3., 0., 0., 1.],
                Bbox::new(1., 0., 2., 3.),
            ),
        ] {
            let src = ImageData {
                pixels: PixelData::F64(Array3::from_shape_vec((1, 3, 3), values.to_vec()).unwrap()),
                mask: None,
                nodata: None,
                crs: Crs::epsg(3857),
                transform: GeoTransform::from_gdal(&transform),
                bbox: Bbox::new(0., -3., 6., 3.),
            };
            let out = warp(&src, &src.crs, bbox, 1, 1, Resampling::Mode).unwrap();
            assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 1.);
            assert!(out.mask.unwrap()[[0, 0]]);
        }
    }

    #[test]
    fn native_selected_nearest_matches_f64_for_nodata_masks_and_projection() {
        let values = Array3::from_shape_fn((3, 4, 5), |(b, r, c)| (b * 40 + r * 5 + c) as u16);
        for strided in [false, true] {
            let values = if strided {
                values.clone().permuted_axes([0, 2, 1])
            } else {
                values.clone()
            };
            for pixels in [
                PixelData::U8(values.mapv(|v| v as u8)),
                PixelData::U16(values.clone()),
            ] {
                for nodata in [
                    None,
                    Some(0.),
                    Some(47.),
                    Some(47.5),
                    Some(-1.),
                    Some(f64::NAN),
                    Some(f64::INFINITY),
                ] {
                    for masked in [false, true] {
                        let (h, w) = (pixels.height(), pixels.width());
                        let src = ImageData {
                            pixels: pixels.clone(),
                            mask: masked
                                .then(|| Array2::from_shape_fn((h, w), |(r, c)| (r + c) % 3 != 0)),
                            nodata,
                            crs: Crs::epsg(3857),
                            bbox: Bbox::new(0., 0., w as f64, h as f64),
                            transform: GeoTransform::from_gdal(&[0., 1., 0., h as f64, 0., -1.]),
                        };
                        let reference = ImageData {
                            pixels: PixelData::F64(src.pixels.to_f64()),
                            ..src.clone()
                        };
                        for (crs, bbox) in [
                            (
                                src.crs.clone(),
                                Bbox::new(-0.5, -0.5, w as f64 + 0.5, h as f64 + 0.5),
                            ),
                            (
                                Crs::epsg(4326),
                                Bbox::new(-0.00001, -0.00001, 0.00006, 0.00006),
                            ),
                        ] {
                            let actual = warp_selected(
                                &src,
                                &[2, 0, 2],
                                &crs,
                                bbox,
                                16,
                                16,
                                Resampling::Nearest,
                            )
                            .unwrap();
                            let expected = warp_selected(
                                &reference,
                                &[2, 0, 2],
                                &crs,
                                bbox,
                                16,
                                16,
                                Resampling::Nearest,
                            )
                            .unwrap();
                            let max = if matches!(pixels, PixelData::U8(_)) {
                                255.
                            } else {
                                65535.
                            };
                            let expected = expected
                                .pixels
                                .to_f64()
                                .mapv(|v| v.round().clamp(0., max) as u16 as f64);
                            assert_eq!(actual.pixels.to_f64(), expected);
                            assert_eq!(
                                actual.mask,
                                warp_selected(
                                    &reference,
                                    &[2, 0, 2],
                                    &crs,
                                    bbox,
                                    16,
                                    16,
                                    Resampling::Nearest
                                )
                                .unwrap()
                                .mask
                            );
                            assert!(actual.nodata.is_none());
                        }
                    }
                }
            }
        }
    }

    use super::*;
    use ndarray::Array3;

    #[test]
    fn average_warp_integrates_rotated_pixel_footprint() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::F64(Array3::from_shape_fn((1, 3, 3), |(_, r, c)| {
            if r == 1 && c == 1 {
                100.0
            } else {
                10.0
            }
        }));
        src.transform = GeoTransform::from_gdal(&[-1.0, 0.5, 0.5, 0.5, 0.5, -0.5]);
        let out = warp(
            &src,
            &src.crs,
            Bbox::new(0.0, 0.0, 1.0, 1.0),
            1,
            1,
            Resampling::Average,
        )
        .unwrap();
        assert!((out.pixels.to_f64()[[0, 0, 0]] - 55.0).abs() < 1e-9);
    }

    #[test]
    fn boundary_warp_samples_pixel_centers() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::F64(Array3::from_shape_fn((1, 4, 4), |(_, r, c)| {
            (r * 40 + c * 10) as f64
        }));
        // One extra column forces the scalar path. The first four columns
        // still have exactly the source pixel centers.
        for kernel in [Resampling::Nearest, Resampling::Bilinear] {
            let out = warp(&src, &src.crs, Bbox::new(0.0, 0.0, 5.0, 4.0), 5, 4, kernel).unwrap();
            let values = out.pixels.to_f64();
            assert_eq!(values[[0, 0, 0]], 0.0, "{kernel:?}");
            assert_eq!(values[[0, 3, 3]], 150.0, "{kernel:?}");
            assert!(out.mask.as_ref().unwrap()[[3, 3]]);
            assert!(!out.mask.as_ref().unwrap()[[0, 4]]);
        }
    }

    #[test]
    fn warp_rejects_empty_target_grid() {
        let src = dummy_src(Crs::epsg(3857));
        assert!(warp(&src, &src.crs, src.bbox, 0, 4, Resampling::Nearest).is_err());
    }

    #[test]
    fn average_single_pixel_covers_source() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::F64(Array3::from_shape_fn((1, 4, 4), |(_, r, c)| {
            (r * 4 + c) as f64
        }));
        let out = warp(&src, &src.crs, src.bbox, 1, 1, Resampling::Average).unwrap();
        assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 7.5);
    }

    #[test]
    fn mercator_polar_coverage_matches_source_for_every_kernel() {
        let radius = 6_378_137.0;
        let extent = std::f64::consts::PI * radius;
        let polar_extent = radius
            * (std::f64::consts::FRAC_PI_4 + 89.9_f64.to_radians() * 0.5)
                .tan()
                .ln();
        for (north, polar_valid) in [(extent, false), (polar_extent, true)] {
            let mut src = dummy_src(Crs::epsg(3857));
            src.pixels = PixelData::F64(Array3::from_elem((1, 16, 16), 200.0));
            src.bbox = Bbox::new(-extent, -north, extent, north);
            src.transform =
                GeoTransform::from_gdal(&[-extent, extent / 8.0, 0.0, north, 0.0, -north / 8.0]);
            for kernel in [
                Resampling::Nearest,
                Resampling::Bilinear,
                Resampling::Cubic,
                Resampling::CubicSpline,
                Resampling::Lanczos,
                Resampling::Average,
                Resampling::Mode,
            ] {
                let out = warp(
                    &src,
                    &Crs::epsg(4326),
                    Bbox::new(-180.0, -90.0, 0.0, 90.0),
                    256,
                    256,
                    kernel,
                )
                .unwrap();
                let values = out.pixels.to_f64();
                for row in [0, 255] {
                    for col in 0..256 {
                        assert_eq!(
                            out.mask.as_ref().unwrap()[[row, col]],
                            polar_valid,
                            "{kernel:?}, pixel {col},{row}, extent {north}"
                        );
                        if polar_valid {
                            assert!((values[[0, row, col]] - 200.0).abs() < 1e-9);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn average_warp_preserves_integer_halfway_rounding() {
        for pixels in [
            PixelData::U8(Array3::from_shape_vec((1, 1, 8), vec![0, 0, 0, 3, 3, 1, 3, 2]).unwrap()),
            PixelData::U16(
                Array3::from_shape_vec((1, 1, 8), vec![0, 0, 0, 3, 3, 1, 3, 2]).unwrap(),
            ),
        ] {
            let mut src = dummy_src(Crs::epsg(3857));
            src.pixels = pixels;
            src.bbox = Bbox::new(0.0, 0.0, 8.0, 1.0);
            src.transform = GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 1.0, 0.0, -1.0]);
            let out = warp(&src, &src.crs, src.bbox, 1, 1, Resampling::Average).unwrap();
            assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 2.0);
            assert!(out.mask.unwrap()[[0, 0]]);
        }
    }

    #[test]
    fn average_warp_keeps_large_finite_samples_valid() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::F64(Array3::from_elem((1, 4, 4), 1e308));
        let out = warp(&src, &src.crs, src.bbox, 1, 1, Resampling::Average).unwrap();
        assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 1e308);
        assert!(out.mask.unwrap()[[0, 0]]);
    }

    #[test]
    fn convolution_warp_keeps_extreme_finite_samples_valid() {
        for kernel in [
            Resampling::Cubic,
            Resampling::CubicSpline,
            Resampling::Lanczos,
        ] {
            for value in [f64::MAX, -f64::MAX] {
                let mut src = dummy_src(Crs::epsg(3857));
                src.pixels = PixelData::F64(Array3::from_elem((1, 4, 4), value));
                let out = warp(&src, &src.crs, src.bbox, 1, 1, kernel).unwrap();
                assert!(out.mask.unwrap()[[0, 0]], "{kernel:?}, {value}");
                approx::assert_relative_eq!(
                    out.pixels.to_f64()[[0, 0, 0]],
                    value,
                    max_relative = 1e-14
                );
            }
        }
    }

    #[test]
    fn convolution_warp_rejects_true_signed_overflow() {
        for kernel in [Resampling::Cubic, Resampling::Lanczos] {
            for sign in [-1.0, 1.0] {
                let mut src = dummy_src(Crs::epsg(3857));
                src.pixels = PixelData::F64(Array3::from_shape_fn((1, 4, 4), |(_, _, c)| {
                    sign * if c == 1 || c == 2 {
                        f64::MAX
                    } else {
                        -f64::MAX
                    }
                }));
                // Negative lobes subtract negative MAX values, so the true
                // interpolated magnitude exceeds MAX despite finite inputs.
                let out = warp(&src, &src.crs, src.bbox, 1, 1, kernel).unwrap();
                assert!(!out.mask.unwrap()[[0, 0]], "{kernel:?}, sign {sign}");
            }
        }
    }

    #[test]
    fn interpolated_valid_support_sets_output_mask() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::F64(Array3::from_elem((1, 4, 4), 100.0));
        src.mask = Some(Array2::from_shape_fn((4, 4), |(_, c)| c != 0));
        let out = warp(
            &src,
            &src.crs,
            Bbox::new(0.25, 2.0, 1.25, 3.0),
            1,
            1,
            Resampling::Bilinear,
        )
        .unwrap();
        assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 100.0);
        assert!(out.mask.unwrap()[[0, 0]]);
    }

    #[test]
    fn zero_weight_nan_neighbor_does_not_pollute_warp() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::F32(Array3::from_shape_fn((1, 4, 4), |(_, _, c)| {
            if c == 1 {
                f32::NAN
            } else {
                100.0
            }
        }));
        let out = warp(&src, &src.crs, src.bbox, 4, 4, Resampling::Bilinear).unwrap();
        assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 100.0);
    }

    #[test]
    fn boundary_nearest_does_not_resize_clipped_extent() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::U8(Array3::from_shape_fn((1, 4, 4), |(_, _, c)| c as u8));
        let out = warp(
            &src,
            &src.crs,
            Bbox::new(-0.5, 0.0, 4.5, 4.0),
            5,
            4,
            Resampling::Nearest,
        )
        .unwrap();
        assert_eq!(
            out.pixels.to_f64().slice(ndarray::s![0, 0, ..]).to_vec(),
            vec![0.0, 1.0, 2.0, 3.0, 3.0]
        );
    }

    #[test]
    fn warp_rejects_mask_shape_mismatch() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.mask = Some(Array2::from_elem((1, 1), true));
        assert!(warp(&src, &src.crs, src.bbox, 4, 4, Resampling::Nearest).is_err());
    }

    #[cfg(feature = "proj")]
    #[test]
    fn warp_keeps_valid_part_of_projection_domain() {
        let mut src = dummy_src(Crs::epsg(3413));
        src.pixels = PixelData::F64(Array3::from_elem((1, 4, 4), 100.0));
        src.transform = GeoTransform::from_gdal(&[-2e6, 1e6, 0.0, 2e6, 0.0, -1e6]);
        let out = warp(
            &src,
            &Crs::epsg(4326),
            Bbox::new(-10.0, 80.0, 10.0, 100.0),
            10,
            10,
            Resampling::Nearest,
        )
        .unwrap();
        assert!(out.mask.unwrap().iter().any(|&v| v));
    }

    #[test]
    fn flipped_source_preserves_world_orientation() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::U8(Array3::from_shape_fn((1, 4, 4), |(_, _, c)| c as u8 * 10));
        src.transform = GeoTransform::from_gdal(&[4.0, -1.0, 0.0, 4.0, 0.0, -1.0]);
        let out = warp(&src, &src.crs, src.bbox, 4, 4, Resampling::Nearest).unwrap();
        assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 30.0);
        assert_eq!(out.pixels.to_f64()[[0, 0, 3]], 0.0);
    }

    #[test]
    fn nearest_warp_preserves_wide_numeric_precision() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::U32(Array3::from_elem((1, 4, 4), 16_777_217));
        let out = warp(&src, &src.crs, src.bbox, 4, 4, Resampling::Nearest).unwrap();
        assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 16_777_217.0);
    }

    #[test]
    fn bilinear_warp_excludes_invalid_neighbors() {
        for numeric_nodata in [false, true] {
            let mut src = dummy_src(Crs::epsg(3857));
            src.pixels = PixelData::F32(Array3::from_shape_fn((1, 4, 4), |(_, _, c)| {
                if c == 0 {
                    -9999.0
                } else {
                    100.0
                }
            }));
            if numeric_nodata {
                src.nodata = Some(-9999.0);
            } else {
                src.mask = Some(Array2::from_shape_fn((4, 4), |(_, c)| c != 0));
            }
            // Source center-index coordinate 0.75: nearest is valid, but
            // interpolation still overlaps the invalid first column.
            let out = warp(
                &src,
                &src.crs,
                Bbox::new(0.75, 2.0, 1.75, 3.0),
                1,
                1,
                Resampling::Bilinear,
            )
            .unwrap();
            assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 100.0);
            assert!(out.mask.unwrap()[[0, 0]]);
        }
    }

    #[test]
    fn interior_and_boundary_paths_use_same_kernel() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::U8(Array3::from_shape_fn((1, 4, 4), |(_, _, c)| {
            if c == 1 {
                100
            } else {
                0
            }
        }));
        for kernel in [
            Resampling::Bilinear,
            Resampling::Cubic,
            Resampling::CubicSpline,
            Resampling::Lanczos,
            Resampling::Average,
        ] {
            let interior = warp(&src, &src.crs, src.bbox, 8, 8, kernel).unwrap();
            let boundary =
                warp(&src, &src.crs, Bbox::new(0.0, 0.0, 5.0, 4.0), 10, 8, kernel).unwrap();
            assert!(
                (interior.pixels.to_f64()[[0, 3, 3]] - boundary.pixels.to_f64()[[0, 3, 3]]).abs()
                    < 1e-9,
                "{kernel:?}"
            );
        }
    }

    #[test]
    fn scalar_warp_preserves_native_display_dtype() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::U8(Array3::from_elem((3, 4, 4), 100));
        let out = warp(&src, &src.crs, src.bbox, 8, 8, Resampling::Bilinear).unwrap();
        assert!(
            matches!(out.pixels, PixelData::U8(_)),
            "U8 styles must not acquire float auto-stretch semantics"
        );
    }

    #[test]
    fn sheared_source_uses_spatial_sampling() {
        let mut src = dummy_src(Crs::epsg(3857));
        src.pixels = PixelData::U8(Array3::from_shape_fn((1, 4, 8), |(_, r, c)| {
            (r * 10 + c) as u8
        }));
        src.transform = GeoTransform::from_gdal(&[0.0, 1.0, 1.0, 4.0, 0.0, -1.0]);
        let out = warp(
            &src,
            &src.crs,
            Bbox::new(4.0, 0.0, 8.0, 4.0),
            4,
            4,
            Resampling::Nearest,
        )
        .unwrap();
        assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 4.0);
        assert_eq!(out.pixels.to_f64()[[0, 3, 0]], 31.0);
    }

    fn identity_resize_options() -> fast_image_resize::ResizeOptions {
        fast_image_resize::ResizeOptions::new().resize_alg(fast_image_resize::ResizeAlg::Nearest)
    }

    #[test]
    fn resize_bands_preserves_native_multiband_values() {
        let options = identity_resize_options();

        let u8_src = Array3::from_shape_fn((2, 3, 4), |(b, y, x)| (b * 40 + y * 4 + x) as u8);
        let u8_out =
            resize_bands(&u8_src, fast_image_resize::PixelType::U8, 4, 3, &options).unwrap();
        assert_eq!(u8_out, u8_src);

        let u16_src = Array3::from_shape_fn((2, 3, 4), |(b, y, x)| (b * 1000 + y * 40 + x) as u16);
        let u16_out =
            resize_bands(&u16_src, fast_image_resize::PixelType::U16, 4, 3, &options).unwrap();
        assert_eq!(u16_out, u16_src);

        let f32_src = Array3::from_shape_fn((2, 3, 4), |(b, y, x)| {
            b as f32 * 100.0 + y as f32 * 10.0 + x as f32 + 0.25
        });
        let f32_out =
            resize_bands(&f32_src, fast_image_resize::PixelType::F32, 4, 3, &options).unwrap();
        assert_eq!(f32_out, f32_src);
    }

    #[test]
    fn resize_bands_accepts_non_standard_layout() {
        let src = Array3::from_shape_fn((2, 2, 3), |(b, y, x)| (b * 20 + y * 3 + x) as u8)
            .permuted_axes([0, 2, 1]);
        assert!(!src.is_standard_layout());

        let out = resize_bands(
            &src,
            fast_image_resize::PixelType::U8,
            src.shape()[2],
            src.shape()[1],
            &identity_resize_options(),
        )
        .unwrap();

        assert_eq!(out, src);
    }

    fn dummy_src(crs: Crs) -> ImageData {
        ImageData {
            pixels: PixelData::F64(Array3::<f64>::zeros((1, 4, 4))),
            mask: None,
            bbox: Bbox::new(0.0, 0.0, 4.0, 4.0),
            crs,
            transform: GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 4.0, 0.0, -1.0]),
            nodata: None,
        }
    }

    #[test]
    fn nearest_fast_paths_preserve_integer_bands_and_mask() {
        let mut src = dummy_src(Crs::epsg(4326));
        let mut corners = [
            (src.bbox.xmin, src.bbox.ymin),
            (src.bbox.xmax, src.bbox.ymax),
        ];
        crate::warp::mercator::lonlat_to_mercator(&mut corners);
        let [(west, south), (east, north)] = corners;
        let mercator = Bbox::new(west, south, east, north);
        for pixels in [
            PixelData::U8(Array3::from_shape_fn((2, 4, 4), |(b, r, c)| {
                (b * 16 + r * 4 + c) as u8
            })),
            PixelData::U16(Array3::from_shape_fn((2, 4, 4), |(b, r, c)| {
                (b * 1024 + r * 4 + c) as u16
            })),
        ] {
            src.pixels = pixels;
            for mask in [None, Some(Array2::from_shape_fn((4, 4), |(r, c)| r != c))] {
                src.mask = mask;
                for (crs, bbox) in [(src.crs.clone(), src.bbox), (Crs::epsg(3857), mercator)] {
                    let out = warp(&src, &crs, bbox, 4, 4, Resampling::Nearest).unwrap();
                    assert_eq!(out.crs, crs);
                    assert_eq!(
                        std::mem::discriminant(&out.pixels),
                        std::mem::discriminant(&src.pixels)
                    );
                    assert_eq!(out.pixels.to_f64(), src.pixels.to_f64());
                    // The scalar fallback always builds a mask.
                    assert_eq!(out.mask, src.mask);
                }
            }
        }
    }

    /// Average over a cross-CRS tile that extends outside the source.
    /// The kernel must preserve valid source values and F64 precision.
    #[test]
    fn average_cross_crs_scalar_path_box_mean() {
        // 8×8 ramp: pixel (y,x) = y*8+x, range [0, 63].
        let arr = Array3::<f64>::from_shape_fn((1, 8, 8), |(_, y, x)| (y * 8 + x) as f64);
        let src = ImageData {
            pixels: PixelData::F64(arr),
            mask: None,
            // EPSG:4326 bbox covering lon 0–8°, lat 0–8°.
            bbox: Bbox::new(0.0, 0.0, 8.0, 8.0),
            crs: Crs::epsg(4326),
            transform: GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 8.0, 0.0, -1.0]),
            nodata: None,
        };

        // Dst bbox in EPSG:3857 covering roughly lon −1°..15°, lat 0°..9°.
        // This deliberately extends outside the source image on both x-edges,
        // forcing try_tile_affine to return None (out-of-bounds guard).
        //   lon −1° ≈ −111_195 m,  lon 15° ≈ 1_669_792 m
        //   lat  0° = 0 m,          lat  9° ≈ 1_003_750 m
        let dst_bbox = Bbox::new(-111_195.0, 0.0, 1_669_792.0, 1_003_750.0);
        let out = warp(&src, &Crs::epsg(3857), dst_bbox, 4, 4, Resampling::Average).unwrap();

        // F64 source precision must be retained.
        assert!(
            matches!(out.pixels, PixelData::F64(_)),
            "expected scalar fallback (F64 output) but got a different variant"
        );

        // ── Box-mean invariant ───────────────────────────────────────────────
        // Every finite output value must lie in the source value range [0, 63].
        // Out-of-bounds src coords yield fill = nodata.unwrap_or(0.0) = 0.0,
        // which is already inside [0, 63].
        let vals: Vec<f64> = out.pixels.as_f64().iter().copied().collect();
        for &v in vals.iter() {
            assert!(
                (0.0..=63.0).contains(&v),
                "avg {v} out of source range [0, 63]"
            );
        }
        // Guard against silent degradation to fill/constant: at least one
        // interior pixel must be a genuine mid-range average.
        let interior = vals
            .iter()
            .copied()
            .filter(|&v| v > 5.0 && v < 58.0)
            .count();
        assert!(
            interior > 0,
            "expected interior averaged values; got none (averaging may be broken)"
        );
        assert_eq!(out.pixels.height(), 4);
        assert_eq!(out.pixels.width(), 4);
    }

    #[test]
    fn mode_downsample_preserves_class_not_mean() {
        // 4x4 single band: left half class 1, right half class 9.
        let a =
            ndarray::Array3::from_shape_fn((1, 4, 4), |(_, _, c)| if c < 2 { 1.0 } else { 9.0 });
        let src = ImageData {
            pixels: PixelData::F64(a),
            mask: None,
            crs: Crs::epsg(3857),
            transform: GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 4.0, 0.0, -1.0]),
            nodata: None,
            bbox: Bbox::new(0.0, 0.0, 4.0, 4.0),
        };
        // Downsample 4x4 → 2x2, same CRS. Each output pixel covers a pure
        // 2x2 block (all class 1 or all class 9) → mean (5.0) must NEVER appear.
        let out = warp(&src, &Crs::epsg(3857), src.bbox, 2, 2, Resampling::Mode).unwrap();
        // Preserve F64 categorical values.
        // Value assertions below establish the majority semantics.
        assert!(
            matches!(out.pixels, PixelData::F64(_)),
            "expected F64 categorical output"
        );
        let f = out.pixels.to_f64();
        for v in f.iter() {
            assert!(
                *v == 1.0 || *v == 9.0,
                "mode produced a non-class value {v}"
            );
        }
    }

    /// Cross-CRS categorical output contains only original source classes.
    #[test]
    fn mode_cross_crs_preserves_class() {
        // 16×8 single-band categorical source in EPSG:4326:
        //   left 8 columns (lon 0–4°) = class 1
        //   right 8 columns (lon 4–8°) = class 9
        // Warped cross-CRS to EPSG:3857 at 4×4 resolution.
        //
        // The dst bbox is the proper EPSG:3857 rectangle for lon 1–7°, lat 1–7°
        // (a strict subset of the source), so every grid corner projects back
        // inside the 16×8 source pixel space and `try_tile_affine` *would*
        // return Some(…) for other resamplers — but Mode bypasses it.
        //
        // lon 1° in EPSG:3857 ≈    111 319 m
        // lon 7° in EPSG:3857 ≈    779 236 m
        // lat 1° in EPSG:3857 ≈    111 325 m
        // lat 7° in EPSG:3857 ≈    781 863 m
        let arr =
            Array3::<f64>::from_shape_fn((1, 8, 16), |(_, _, x)| if x < 8 { 1.0 } else { 9.0 });
        let src = ImageData {
            pixels: PixelData::F64(arr),
            mask: None,
            // lon 0–8°, lat 0–8° in EPSG:4326.
            // GeoTransform: origin at top-left (lon=0, lat=8), 0.5° per pixel.
            bbox: Bbox::new(0.0, 0.0, 8.0, 8.0),
            crs: Crs::epsg(4326),
            transform: GeoTransform::from_gdal(&[0.0, 0.5, 0.0, 8.0, 0.0, -1.0]),
            nodata: None,
        };
        // Dst bbox in EPSG:3857 covering lon 1–7°, lat 1–7° — fully inside src.
        let dst_bbox = Bbox::new(111_319.0, 111_325.0, 779_236.0, 781_863.0);
        let fill = src.nodata.unwrap_or(0.0); // 0.0
        let out = warp(&src, &Crs::epsg(3857), dst_bbox, 4, 4, Resampling::Mode).unwrap();

        assert_eq!(out.pixels.height(), 4);
        assert_eq!(out.pixels.width(), 4);

        // ── Path oracle ──────────────────────────────────────────────────────
        // Preserve the source precision.
        // This trips the moment the bypass is removed (Mode silently takes fr).
        assert!(
            matches!(out.pixels, PixelData::F64(_)),
            "expected F64 categorical output; \
             the `if !matches!(resampling, Resampling::Mode)` bypass may be missing"
        );

        // ── Value oracle ─────────────────────────────────────────────────────
        // Every non-fill output pixel must be exactly one of the two class
        // values. An fr/Nearest path could blend across the class boundary and
        // produce values strictly between 1.0 and 9.0.
        let vals: Vec<f64> = out.pixels.as_f64().iter().copied().collect();
        for &v in vals.iter() {
            if v == fill {
                continue; // edge/nodata fill is acceptable
            }
            assert!(
                v == 1.0 || v == 9.0,
                "mode produced inter-class value {v} (expected only 1.0 or 9.0)"
            );
        }

        // Guard: both classes must appear in the output (not all fill).
        let has_class1 = vals.contains(&1.0);
        let has_class9 = vals.contains(&9.0);
        assert!(has_class1, "class 1 absent from Mode cross-CRS output");
        assert!(has_class9, "class 9 absent from Mode cross-CRS output");
    }

    #[test]
    fn average_cross_crs_downsample_within_source_range() {
        let arr = Array3::<f64>::from_shape_fn((1, 8, 8), |(_, y, x)| (y * 8 + x) as f64);
        let src = ImageData {
            pixels: PixelData::F64(arr),
            mask: None,
            bbox: Bbox::new(0.0, 0.0, 8.0, 8.0),
            crs: Crs::epsg(4326),
            transform: GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 8.0, 0.0, -1.0]),
            nodata: None,
        };
        let out = warp(&src, &Crs::epsg(3857), src.bbox, 4, 4, Resampling::Average).unwrap();
        assert_eq!(out.pixels.height(), 4);
        assert_eq!(out.pixels.width(), 4);
        let vals: Vec<f64> = out.pixels.as_f64().iter().copied().collect();
        for &v in vals.iter() {
            assert!((0.0..=63.0).contains(&v), "avg {v} out of source range");
        }
        // Guard against silent degradation to fill/constant: at least one
        // interior pixel must be a genuine mid-range average.
        let interior = vals
            .iter()
            .copied()
            .filter(|&v| v > 5.0 && v < 58.0)
            .count();
        assert!(
            interior > 0,
            "expected interior averaged values; got none (averaging may be broken)"
        );
    }
}
