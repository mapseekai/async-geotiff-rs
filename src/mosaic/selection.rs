//! Raster Style whole-tuple pixel-selection reducer.

use ndarray::{Array2, Array3};
use std::borrow::Cow;
use std::marker::PhantomData;

use crate::error::{AgError, AgResult};
use crate::pixel::{ImageData, PixelData};

/// Strategy for combining overlapping pixels from multiple mosaic assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelSelection {
    /// First valid pixel by paint order wins; short-circuits once tile is fully covered.
    First,
    /// Per-pixel maximum on the configured ranking channel across ALL assets (global extremum). Reads
    /// every asset — does NOT short-circuit on full coverage, since a
    /// not-yet-read overlapping asset can still hold a higher value. Matches
    /// rio-tiler, where only `FirstMethod` sets `exit_when_filled`.
    Highest,
    /// Per-pixel minimum on the configured ranking channel across ALL assets (global extremum). Reads
    /// every asset — does NOT short-circuit (see [`Self::Highest`]).
    Lowest,
    /// Per-pixel mean over all valid asset samples; all assets are read (no
    /// short-circuit). Memory is O(1) in the number of assets (streaming mean).
    Mean,
    /// Per-pixel median over all valid asset samples; all assets are read (no
    /// short-circuit). **Memory is O(assets)**: every fed image is retained as
    /// `bands × h × w` f64 plus its mask until `finish`. With many assets per
    /// tile this grows unboundedly — bound the asset count in your
    /// `MosaicSource` if tiles can be covered by arbitrarily many COGs.
    Median,
}

impl PixelSelection {
    /// `true` if this method can stop once every pixel is valid.
    ///
    /// Only `First` qualifies: once every pixel has a value, paint order
    /// guarantees later assets cannot change the result. `Highest`/`Lowest`
    /// need a global extremum, so an already-covered pixel can still be
    /// overwritten by a later asset — they must read everything.
    fn exits_when_filled(self) -> bool {
        matches!(self, Self::First)
    }
}

/// Accumulates per-asset images into one composite.
pub enum EmptyReducer {}

pub enum NonEmptyReducer {}

pub struct Reducer<State = EmptyReducer> {
    method: PixelSelection,
    rank_channel: usize,
    /// `(bands, h, w)` accumulator — `None` until first feed.
    /// First/Highest/Lowest: the running result. Mean: the running **mean**.
    acc: Option<Array3<f64>>,
    /// `(h, w)` validity of `acc`, `true = valid`.
    acc_mask: Option<Array2<bool>>,
    /// Mean only: the number of valid tuples at each pixel.
    count: Option<Array2<u32>>,
    /// Median only: every fed image's `(bands,h,w)` + mask.
    stack: Vec<(Array3<f64>, Array2<bool>)>,
    /// First only: pixels still invalid, for O(1) [`Self::is_done`]. `usize::MAX`
    /// until the first feed sizes it.
    remaining_invalid: usize,
    bbox: Option<crate::bounds::Bbox>,
    crs: Option<crate::crs::Crs>,
    transform: Option<crate::bounds::GeoTransform>,
    _state: PhantomData<State>,
}

#[inline(always)]
const fn linear_offset(band: usize, plane: usize, pixel: usize) -> usize {
    band * plane + pixel
}

impl Reducer<EmptyReducer> {
    pub fn new(method: PixelSelection) -> Self {
        Self {
            method,
            rank_channel: 0,
            acc: None,
            acc_mask: None,
            count: None,
            stack: Vec::new(),
            remaining_invalid: usize::MAX,
            bbox: None,
            crs: None,
            transform: None,
            _state: PhantomData,
        }
    }

    /// Raster Style uses finite, complete tuples and an explicit ranking channel.
    pub(crate) fn with_rank_channel(method: PixelSelection, rank_channel: usize) -> Self {
        Self {
            rank_channel,
            ..Self::new(method)
        }
    }

    pub fn feed(mut self, image: ImageData) -> AgResult<Reducer<NonEmptyReducer>> {
        self.feed_impl(image)?;
        Ok(Reducer {
            method: self.method,
            rank_channel: self.rank_channel,
            acc: self.acc,
            acc_mask: self.acc_mask,
            count: self.count,
            stack: self.stack,
            remaining_invalid: self.remaining_invalid,
            bbox: self.bbox,
            crs: self.crs,
            transform: self.transform,
            _state: PhantomData,
        })
    }
}

impl<State> Reducer<State> {
    /// Feed one warped asset image (already on the destination tile grid).
    ///
    /// Pixels are widened to f64 here (8× the footprint of u8 imagery, like
    /// rio-tiler) so every selection method reduces over one numeric type;
    /// the composite is narrowed back at render time. The validity mask
    /// combines the asset mask, NoData and finiteness across the entire tuple.
    fn feed_impl(&mut self, image: ImageData) -> AgResult<()> {
        let shape = (
            image.pixels.bands(),
            image.pixels.height(),
            image.pixels.width(),
        );
        let previous = self
            .acc
            .as_ref()
            .or_else(|| self.stack.first().map(|(a, _)| a));
        if shape.0 == 0
            || shape.1 == 0
            || shape.2 == 0
            || image
                .mask
                .as_ref()
                .is_some_and(|m| m.dim() != (shape.1, shape.2))
            || previous.is_some_and(|a| a.dim() != shape)
            || self.bbox.is_some_and(|bbox| bbox != image.bbox)
            || self.crs.as_ref().is_some_and(|crs| crs != &image.crs)
            || self.transform.is_some_and(|tr| {
                [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)]
                    .iter()
                    .any(|&(c, r)| tr.forward(c, r) != image.transform.forward(c, r))
            })
        {
            return Err(AgError::Mosaic(
                "assets must have matching nonempty shapes, masks, CRS and pixel grids".into(),
            ));
        }
        if self.rank_channel >= shape.0 {
            return Err(AgError::query(
                "/raster:mosaic/rank_channel",
                "outside the input tuple",
            ));
        }
        let retains_pixels = match self.method {
            PixelSelection::Median => true,
            PixelSelection::Mean => false,
            _ => self.acc.is_none(),
        };
        let arr = if retains_pixels {
            Cow::Owned(image.pixels.into_f64())
        } else {
            image.pixels.as_f64()
        };
        // Normalize whole-tuple validity once for every selection method.
        let mask = Array2::from_shape_fn((shape.1, shape.2), |(r, c)| {
            image.mask.as_ref().is_none_or(|mask| mask[[r, c]])
                && (0..shape.0).all(|b| {
                    let v = arr[[b, r, c]];
                    v.is_finite() && image.nodata.is_none_or(|nd| nd.is_nan() || v != nd)
                })
        });
        if self.bbox.is_none() {
            self.bbox = Some(image.bbox);
            self.crs = Some(image.crs);
            self.transform = Some(image.transform);
        }
        match self.method {
            PixelSelection::First => self.feed_first(arr, mask),
            PixelSelection::Highest => self.feed_extreme(arr, mask, true),
            PixelSelection::Lowest => self.feed_extreme(arr, mask, false),
            PixelSelection::Mean => self.feed_mean(&arr, &mask),
            PixelSelection::Median => self.stack.push((arr.into_owned(), mask)),
        }
        Ok(())
    }

    fn feed_first(&mut self, arr: Cow<'_, Array3<f64>>, mask: Array2<bool>) {
        match (&mut self.acc, &mut self.acc_mask) {
            (None, _) => {
                // Seed `remaining_invalid` from the first asset so `is_done`
                // is O(1) thereafter (decremented as holes fill).
                self.remaining_invalid = mask.iter().filter(|&&v| !v).count();
                self.acc_mask = Some(mask);
                self.acc = Some(arr.into_owned());
            }
            (Some(acc), Some(acc_mask)) => {
                let (bands, h, w) = acc.dim();
                let plane = h * w;
                if let (Some(acc), Some(acc_mask), Some(arr), Some(mask)) = (
                    acc.as_slice_mut(),
                    acc_mask.as_slice_mut(),
                    arr.as_slice(),
                    mask.as_slice(),
                ) {
                    for i in 0..plane {
                        if !acc_mask[i] && mask[i] {
                            for b in 0..bands {
                                let offset = linear_offset(b, plane, i);
                                acc[offset] = arr[offset];
                            }
                            acc_mask[i] = true;
                            self.remaining_invalid = self.remaining_invalid.saturating_sub(1);
                        }
                    }
                } else {
                    for y in 0..h {
                        for x in 0..w {
                            if !acc_mask[[y, x]] && mask[[y, x]] {
                                for b in 0..bands {
                                    acc[[b, y, x]] = arr[[b, y, x]];
                                }
                                acc_mask[[y, x]] = true;
                                self.remaining_invalid = self.remaining_invalid.saturating_sub(1);
                            }
                        }
                    }
                }
            }
            _ => unreachable!("acc and acc_mask set together"),
        }
    }

    /// Update each band's running mean using the pixel's shared tuple count.
    fn feed_mean(&mut self, arr: &Array3<f64>, mask: &Array2<bool>) {
        let (bands, h, w) = arr.dim();
        let mean = self.acc.get_or_insert_with(|| Array3::zeros((bands, h, w)));
        let count = self.count.get_or_insert_with(|| Array2::zeros((h, w)));
        let acc_mask = self
            .acc_mask
            .get_or_insert_with(|| Array2::from_elem((h, w), false));

        if let (Some(mean), Some(count), Some(acc_mask), Some(arr), Some(mask)) = (
            mean.as_slice_mut(),
            count.as_slice_mut(),
            acc_mask.as_slice_mut(),
            arr.as_slice(),
            mask.as_slice(),
        ) {
            let plane = h * w;
            for (i, &valid) in mask.iter().enumerate() {
                if !valid {
                    continue;
                }
                let next_count = count[i] + 1;
                count[i] = next_count;
                acc_mask[i] = true;
                for b in 0..bands {
                    let offset = linear_offset(b, plane, i);
                    mean[offset] = running_mean(mean[offset], arr[offset], next_count);
                }
            }
        } else {
            for ((y, x), &valid) in mask.indexed_iter() {
                if !valid {
                    continue;
                }
                let next_count = count[[y, x]] + 1;
                count[[y, x]] = next_count;
                acc_mask[[y, x]] = true;
                for b in 0..bands {
                    let index = [b, y, x];
                    mean[index] = running_mean(mean[index], arr[index], next_count);
                }
            }
        }
    }

    fn feed_extreme(&mut self, arr: Cow<'_, Array3<f64>>, mask: Array2<bool>, want_high: bool) {
        match (&mut self.acc, &mut self.acc_mask) {
            (None, _) => {
                self.acc_mask = Some(mask);
                self.acc = Some(arr.into_owned());
            }
            (Some(acc), Some(acc_mask)) => {
                let (bands, h, w) = acc.dim();
                let plane = h * w;
                if let (Some(acc), Some(acc_mask), Some(arr), Some(mask)) = (
                    acc.as_slice_mut(),
                    acc_mask.as_slice_mut(),
                    arr.as_slice(),
                    mask.as_slice(),
                ) {
                    for i in 0..plane {
                        if !mask[i] {
                            continue;
                        }
                        // Compare on the configured channel; replace the whole tuple.
                        let replace = if !acc_mask[i] {
                            true
                        } else if want_high {
                            arr[self.rank_channel * plane + i] > acc[self.rank_channel * plane + i]
                        } else {
                            arr[self.rank_channel * plane + i] < acc[self.rank_channel * plane + i]
                        };
                        if replace {
                            for b in 0..bands {
                                let offset = linear_offset(b, plane, i);
                                acc[offset] = arr[offset];
                            }
                            acc_mask[i] = true;
                        }
                    }
                } else {
                    for y in 0..h {
                        for x in 0..w {
                            if !mask[[y, x]] {
                                continue;
                            }
                            // Compare on the configured channel; replace the whole tuple.
                            let replace = if !acc_mask[[y, x]] {
                                true
                            } else if want_high {
                                arr[[self.rank_channel, y, x]] > acc[[self.rank_channel, y, x]]
                            } else {
                                arr[[self.rank_channel, y, x]] < acc[[self.rank_channel, y, x]]
                            };
                            if replace {
                                for b in 0..bands {
                                    acc[[b, y, x]] = arr[[b, y, x]];
                                }
                                acc_mask[[y, x]] = true;
                            }
                        }
                    }
                }
            }
            _ => unreachable!("acc and acc_mask set together"),
        }
    }

    /// `true` when the method can short-circuit (tile fully covered).
    ///
    /// O(1): only `First` exits-when-filled, and it tracks `remaining_invalid`
    /// incrementally as holes fill, so no full mask scan is needed.
    pub fn is_done(&self) -> bool {
        // `remaining_invalid` is `usize::MAX` until the first feed sizes it.
        self.method.exits_when_filled() && self.remaining_invalid == 0
    }
}

impl Reducer<NonEmptyReducer> {
    pub fn feed(&mut self, image: ImageData) -> AgResult<()> {
        self.feed_impl(image)
    }

    /// Collapse the fed assets into one image, preserving the composite mask.
    #[must_use]
    pub fn finish(self) -> ImageData {
        let (data, mask) = match self.method {
            PixelSelection::Median => aggregate_median(&self.stack),
            PixelSelection::First
            | PixelSelection::Highest
            | PixelSelection::Lowest
            | PixelSelection::Mean => (
                self.acc.expect("first feed initializes the accumulator"),
                self.acc_mask.expect("first feed initializes the mask"),
            ),
        };
        ImageData {
            pixels: PixelData::F64(data),
            mask: Some(mask),
            bbox: self.bbox.expect("first feed records asset bounds"),
            crs: self.crs.expect("first feed records asset CRS"),
            transform: self.transform.expect("first feed records the pixel grid"),
            nodata: None,
        }
    }
}

// Convex combinations avoid overflowing an intermediate sum of finite values.
fn running_mean(mean: f64, value: f64, count: u32) -> f64 {
    if count == 1 {
        return value;
    }
    let n = f64::from(count);
    if mean.signum() == value.signum() {
        mean + (value - mean) / n
    } else {
        mean * ((n - 1.0) / n) + value / n
    }
}

fn midpoint(lo: f64, hi: f64) -> f64 {
    if lo.signum() == hi.signum() {
        lo + (hi - lo) / 2.0
    } else {
        lo / 2.0 + hi / 2.0
    }
}

/// Per-pixel median across the stack, skipping invalid samples per pixel.
/// Uses `select_nth_unstable_by` (quickselect, O(n)) rather than a full sort.
fn aggregate_median(stack: &[(Array3<f64>, Array2<bool>)]) -> (Array3<f64>, Array2<bool>) {
    let (bands, h, w) = stack[0].0.dim();
    let mut out = Array3::<f64>::zeros((bands, h, w));
    let mut out_mask = Array2::from_elem((h, w), false);
    let mut buf: Vec<f64> = Vec::with_capacity(stack.len());
    let slices: Option<Vec<(&[f64], &[bool])>> = stack
        .iter()
        .map(|(arr, mask)| Some((arr.as_slice()?, mask.as_slice()?)))
        .collect();
    if let Some(slices) = slices {
        let plane = h * w;
        let out = out
            .as_slice_mut()
            .expect("freshly allocated median output is contiguous");
        let out_mask = out_mask
            .as_slice_mut()
            .expect("freshly allocated median mask is contiguous");
        for i in 0..plane {
            if !slices.iter().any(|(_, mask)| mask[i]) {
                continue;
            }
            out_mask[i] = true;
            for b in 0..bands {
                buf.clear();
                let offset = linear_offset(b, plane, i);
                for (arr, mask) in &slices {
                    if mask[i] {
                        buf.push(arr[offset]);
                    }
                }
                let len = buf.len();
                let mid = len / 2;
                // Quickselect only positions the needed rank(s).
                let (_, hi, _) = buf.select_nth_unstable_by(mid, f64::total_cmp);
                let hi_val = *hi;
                out[offset] = if len % 2 == 1 {
                    hi_val
                } else {
                    let (_, lo, _) = buf.select_nth_unstable_by(mid - 1, f64::total_cmp);
                    midpoint(*lo, hi_val)
                };
            }
        }
    } else {
        for y in 0..h {
            for x in 0..w {
                let any_valid = stack.iter().any(|(_, m)| m[[y, x]]);
                if !any_valid {
                    continue;
                }
                out_mask[[y, x]] = true;
                for b in 0..bands {
                    buf.clear();
                    for (arr, m) in stack {
                        if m[[y, x]] {
                            buf.push(arr[[b, y, x]]);
                        }
                    }
                    let len = buf.len();
                    let mid = len / 2;
                    // Quickselect only positions the needed rank(s).
                    let (_, hi, _) = buf.select_nth_unstable_by(mid, f64::total_cmp);
                    let hi_val = *hi;
                    out[[b, y, x]] = if len % 2 == 1 {
                        hi_val
                    } else {
                        let (_, lo, _) = buf.select_nth_unstable_by(mid - 1, f64::total_cmp);
                        midpoint(*lo, hi_val)
                    };
                }
            }
        }
    }
    (out, out_mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bounds::{Bbox, GeoTransform};
    use crate::crs::Crs;

    fn image_from_arrays(pixels: Array3<f64>, mask: Option<Array2<bool>>) -> ImageData {
        ImageData {
            pixels: PixelData::F64(pixels),
            mask,
            bbox: Bbox::new(0.0, 0.0, 1.0, 1.0),
            crs: Crs::epsg(3857),
            transform: GeoTransform::from_gdal(&[0.0, 1.0, 0.0, 1.0, 0.0, -1.0]),
            nodata: None,
        }
    }

    fn img(vals: &[f64], valid: &[bool]) -> ImageData {
        // 1 band, 1 row, N cols
        let n = vals.len();
        let arr = Array3::from_shape_vec((1, 1, n), vals.to_vec()).unwrap();
        let mask = Array2::from_shape_vec((1, n), valid.to_vec()).unwrap();
        image_from_arrays(arr, Some(mask))
    }

    fn reduce(method: PixelSelection, images: impl IntoIterator<Item = ImageData>) -> ImageData {
        let mut images = images.into_iter();
        let mut reducer = Reducer::new(method).feed(images.next().unwrap()).unwrap();
        for image in images {
            reducer.feed(image).unwrap();
        }
        reducer.finish()
    }

    #[test]
    fn retained_f64_inputs_reuse_their_pixel_buffers() {
        for method in [
            PixelSelection::First,
            PixelSelection::Highest,
            PixelSelection::Lowest,
            PixelSelection::Median,
        ] {
            let first = img(&[1.0], &[true]);
            let first_pointer = first.pixels.as_f64().as_ptr();
            let mut reducer = Reducer::new(method).feed(first).unwrap();
            if method == PixelSelection::Median {
                let second = img(&[2.0], &[true]);
                let second_pointer = second.pixels.as_f64().as_ptr();
                reducer.feed(second).unwrap();
                assert_eq!(reducer.stack[0].0.as_ptr(), first_pointer);
                assert_eq!(reducer.stack[1].0.as_ptr(), second_pointer);
            } else {
                assert_eq!(reducer.finish().pixels.as_f64().as_ptr(), first_pointer);
            }
        }
    }

    #[test]
    fn numeric_nodata_without_mask_does_not_occupy_mosaic() {
        for method in [
            PixelSelection::First,
            PixelSelection::Highest,
            PixelSelection::Lowest,
            PixelSelection::Mean,
            PixelSelection::Median,
        ] {
            for nd in [-9999.0, f64::NAN] {
                let mut first = img(&[nd], &[true]);
                first.mask = None;
                first.nodata = Some(nd);
                let out = reduce(method, [first, img(&[100.0], &[true])]);
                assert_eq!(out.pixels.to_f64()[[0, 0, 0]], 100.0, "{method:?}");
                assert!(out.mask.unwrap()[[0, 0]]);
            }
        }
    }

    #[test]
    fn incompatible_asset_grid_returns_error() {
        for method in [
            PixelSelection::First,
            PixelSelection::Highest,
            PixelSelection::Lowest,
            PixelSelection::Mean,
            PixelSelection::Median,
        ] {
            let mut reducer = Reducer::new(method).feed(img(&[1.0], &[true])).unwrap();
            let mut shifted = img(&[2.0], &[true]);
            shifted.transform = shifted.transform.translated(1.0, 0.0);
            assert!(reducer.feed(shifted).is_err(), "{method:?}");
        }
    }

    #[test]
    fn all_invalid_assets_keep_a_fully_invalid_mask() {
        let image = img(&[f64::NAN, 42.0], &[true, false]);
        for method in [
            PixelSelection::First,
            PixelSelection::Highest,
            PixelSelection::Lowest,
            PixelSelection::Mean,
            PixelSelection::Median,
        ] {
            let reducer = Reducer::new(method).feed(image.clone()).unwrap();
            assert!(!reducer.is_done(), "{method:?}");
            assert_eq!(
                reducer.finish().mask.unwrap(),
                Array2::from_elem((1, 2), false),
                "{method:?}"
            );
        }
    }

    fn assert_reduction(method: PixelSelection, images: &[ImageData], expected: &[f64]) {
        let out = reduce(method, images.iter().cloned());
        let actual = out.pixels.to_f64();
        assert_eq!(actual.len(), expected.len());
        for (&actual, &expected) in actual.iter().zip(expected) {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
        assert!(out.mask.unwrap().iter().all(|&valid| valid));
    }

    #[test]
    fn slice_reducers_preserve_multiband_mask_tie_and_nan_semantics() {
        let shape = (2, 1, 3);
        let images = vec![
            image_from_arrays(
                Array3::from_shape_vec(shape, vec![1.0, 5.0, 4.0, 10.0, 50.0, f64::NAN]).unwrap(),
                Some(Array2::from_shape_vec((1, 3), vec![true, false, true]).unwrap()),
            ),
            image_from_arrays(
                Array3::from_shape_vec(shape, vec![1.0, 7.0, 3.0, 99.0, 70.0, 30.0]).unwrap(),
                Some(Array2::from_shape_vec((1, 3), vec![true, true, false]).unwrap()),
            ),
            image_from_arrays(
                Array3::from_shape_vec(
                    shape,
                    vec![2.0, 6.0, f64::INFINITY, 20.0, 60.0, f64::INFINITY],
                )
                .unwrap(),
                None,
            ),
        ];

        for (method, expected) in [
            (PixelSelection::First, [1.0, 7.0, 10.0, 70.0]),
            (PixelSelection::Highest, [2.0, 7.0, 20.0, 70.0]),
            (PixelSelection::Lowest, [1.0, 6.0, 10.0, 60.0]),
            (PixelSelection::Mean, [4.0 / 3.0, 6.5, 43.0, 65.0]),
            (PixelSelection::Median, [1.0, 6.5, 20.0, 65.0]),
        ] {
            let out = reduce(method, images.iter().cloned());
            assert_eq!(
                out.mask.unwrap().into_raw_vec_and_offset().0,
                [true, true, false]
            );
            let pixels = out.pixels.to_f64();
            for (index, expected) in expected.into_iter().enumerate() {
                assert!(
                    (pixels[[index / 2, 0, index % 2]] - expected).abs() < 1e-12,
                    "{method:?}: valid tuple component {index}"
                );
            }
        }

        let tied = reduce(PixelSelection::Highest, images.into_iter().take(2));
        assert_eq!(tied.pixels.to_f64()[[1, 0, 0]], 10.0);
    }

    #[test]
    fn non_standard_layout_falls_back_to_indexed_reduction() {
        let pixels = ndarray::arr3(&[
            [[0.0, 1.0], [2.0, 3.0], [4.0, 5.0]],
            [[6.0, f64::NAN], [8.0, -9999.0], [10.0, 11.0]],
        ])
        .permuted_axes([0, 2, 1]);
        let mask = ndarray::arr2(&[[true, true], [true, true], [false, true]]).reversed_axes();
        assert!(pixels.as_slice().is_none() && mask.as_slice().is_none());
        let mut first = image_from_arrays(pixels, Some(mask));
        first.nodata = Some(-9999.0);
        let mut images = [
            first,
            image_from_arrays(Array3::from_elem((2, 2, 3), 9.0), None),
        ];
        assert_reduction(
            PixelSelection::First,
            &images,
            &[0.0, 2.0, 9.0, 9.0, 9.0, 5.0, 6.0, 8.0, 9.0, 9.0, 9.0, 11.0],
        );
        let expected = [4.5, 5.5, 9.0, 9.0, 9.0, 7.0, 7.5, 8.5, 9.0, 9.0, 9.0, 10.0];
        assert_reduction(PixelSelection::Mean, &images, &expected);
        assert_reduction(PixelSelection::Median, &images, &expected);

        images.reverse();
        assert_reduction(PixelSelection::Highest, &images, &[9.0; 12]);
        assert_reduction(
            PixelSelection::Lowest,
            &images,
            &[0.0, 2.0, 9.0, 9.0, 9.0, 5.0, 6.0, 8.0, 9.0, 9.0, 9.0, 11.0],
        );
        assert_reduction(PixelSelection::Mean, &images, &expected);
    }

    #[test]
    fn first_fills_holes_in_order_and_short_circuits() {
        let mut r = Reducer::new(PixelSelection::First)
            .feed(img(&[1.0, 0.0], &[true, false]))
            .unwrap();
        assert!(!r.is_done()); // pixel 1 still invalid
        r.feed(img(&[9.0, 2.0], &[true, true])).unwrap();
        assert!(r.is_done()); // all valid now
        let out = r.finish();
        let d = out.pixels.to_f64();
        assert_eq!(d[[0, 0, 0]], 1.0); // first asset wins (not overwritten)
        assert_eq!(d[[0, 0, 1]], 2.0); // filled from second
    }

    #[test]
    fn highest_takes_max_lowest_takes_min() {
        let mut hi = Reducer::new(PixelSelection::Highest)
            .feed(img(&[1.0], &[true]))
            .unwrap();
        hi.feed(img(&[5.0], &[true])).unwrap();
        hi.feed(img(&[3.0], &[true])).unwrap();
        assert_eq!(hi.finish().pixels.to_f64()[[0, 0, 0]], 5.0);

        let mut lo = Reducer::new(PixelSelection::Lowest)
            .feed(img(&[4.0], &[true]))
            .unwrap();
        lo.feed(img(&[2.0], &[true])).unwrap();
        assert_eq!(lo.finish().pixels.to_f64()[[0, 0, 0]], 2.0);
    }

    #[test]
    fn mean_and_median_skip_invalid_and_never_short_circuit() {
        let mut me = Reducer::new(PixelSelection::Mean)
            .feed(img(&[2.0], &[true]))
            .unwrap();
        me.feed(img(&[6.0], &[true])).unwrap();
        me.feed(img(&[100.0], &[false])).unwrap(); // ignored
        assert!(!me.is_done()); // stack family: no short-circuit
        assert_eq!(me.finish().pixels.to_f64()[[0, 0, 0]], 4.0);

        let mut md = Reducer::new(PixelSelection::Median)
            .feed(img(&[1.0], &[true]))
            .unwrap();
        md.feed(img(&[10.0], &[true])).unwrap();
        md.feed(img(&[3.0], &[true])).unwrap();
        assert_eq!(md.finish().pixels.to_f64()[[0, 0, 0]], 3.0);
    }

    #[test]
    fn highest_lowest_do_not_short_circuit_and_take_global_extremum() {
        // Two assets that both fully cover the tile. The second carries a
        // higher value at the pixel, so a correct Highest must read it even
        // though the tile was already "filled" after the first asset.
        let mut hi = Reducer::new(PixelSelection::Highest)
            .feed(img(&[3.0], &[true]))
            .unwrap();
        assert!(
            !hi.is_done(),
            "Highest must never short-circuit (it needs a global max)"
        );
        hi.feed(img(&[7.0], &[true])).unwrap();
        assert!(!hi.is_done());
        assert_eq!(hi.finish().pixels.to_f64()[[0, 0, 0]], 7.0);

        let mut lo = Reducer::new(PixelSelection::Lowest)
            .feed(img(&[3.0], &[true]))
            .unwrap();
        assert!(!lo.is_done());
        lo.feed(img(&[1.0], &[true])).unwrap();
        assert_eq!(lo.finish().pixels.to_f64()[[0, 0, 0]], 1.0);
    }

    #[test]
    fn first_is_done_is_o1_and_tracks_remaining() {
        // Empty reducer is not done; partial coverage is not done; full is.
        let r = Reducer::new(PixelSelection::First);
        assert!(!r.is_done(), "no assets fed → not done");
        let mut r = r
            .feed(img(&[1.0, 0.0, 0.0], &[true, false, false]))
            .unwrap();
        assert!(!r.is_done());
        r.feed(img(&[0.0, 2.0, 0.0], &[false, true, false]))
            .unwrap();
        assert!(!r.is_done());
        r.feed(img(&[0.0, 0.0, 3.0], &[false, false, true]))
            .unwrap();
        assert!(r.is_done(), "all three pixels filled → done");
    }

    #[test]
    fn empty_reducer_is_not_done() {
        let r = Reducer::new(PixelSelection::First);
        assert!(!r.is_done());
    }

    #[test]
    fn median_and_mean_are_nan_safe() {
        // Non-finite samples are invalid even when the supplied mask is true.
        let mut md = Reducer::new(PixelSelection::Median)
            .feed(img(&[1.0], &[true]))
            .unwrap();
        md.feed(img(&[f64::NAN], &[true])).unwrap();
        md.feed(img(&[3.0], &[true])).unwrap();
        let v = md.finish().pixels.to_f64()[[0, 0, 0]];
        // NaN is excluded: median of [1.0, 3.0] = 2.0
        assert!(v.is_finite()); // no panic
        assert_eq!(v, 2.0);

        let mut me = Reducer::new(PixelSelection::Mean)
            .feed(img(&[2.0], &[true]))
            .unwrap();
        me.feed(img(&[f64::NAN], &[true])).unwrap();
        me.feed(img(&[4.0], &[true])).unwrap();
        // NaN filtered out: mean of [2.0, 4.0] = 3.0
        assert_eq!(me.finish().pixels.to_f64()[[0, 0, 0]], 3.0);
    }
}
