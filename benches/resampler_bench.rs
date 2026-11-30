//! Measures bilinear sampling on contiguous and strided bands and box-mean downsampling.
//!
//! Band construction and mask validation run before the timed loops.

use async_geotiff::warp::resampler::{BandView, Resampling};
use criterion::{criterion_group, criterion_main, Criterion};
use ndarray::Array2;
use std::hint::black_box;

const SRC_SIDE_PX: usize = 512;
const DST_SIDE_PX: usize = 256;

fn sample_bilinear_grid(band: &BandView<'_>) -> f64 {
    let kernel = Resampling::Bilinear;
    let scale = SRC_SIDE_PX as f64 / DST_SIDE_PX as f64;
    let mut acc = 0.0;
    for r in 0..DST_SIDE_PX {
        for c in 0..DST_SIDE_PX {
            // Fractional source coords with a sub-pixel offset, the same
            // shape of access the scalar cross-CRS warp generates.
            let src_col = (c as f64 + 0.37) * scale;
            let src_row = (r as f64 + 0.62) * scale;
            acc += kernel.sample_masked(band, src_col, src_row, 0.0);
        }
    }
    acc
}

fn bench(c: &mut Criterion) {
    let base = Array2::<f64>::from_shape_fn((SRC_SIDE_PX, SRC_SIDE_PX), |(y, x)| {
        (y * SRC_SIDE_PX + x) as f64
    });
    let mask = Array2::<bool>::from_elem((SRC_SIDE_PX, SRC_SIDE_PX), true);
    let contiguous = BandView::unmasked(base.view());
    let contiguous_masked = BandView::try_new(base.view(), mask.view()).unwrap();
    let strided = BandView::unmasked(base.t());
    let strided_masked = BandView::try_new(base.t(), mask.t()).unwrap();

    let mut g = c.benchmark_group("resampler_sample_masked");

    // Contiguous (standard layout) -> as_slice() fast path.
    g.bench_function("contiguous_fastpath", |b| {
        b.iter(|| black_box(sample_bilinear_grid(&contiguous)))
    });
    g.bench_function("contiguous_fastpath_masked", |b| {
        b.iter(|| black_box(sample_bilinear_grid(&contiguous_masked)))
    });

    g.bench_function("strided_fallback", |b| {
        b.iter(|| black_box(sample_bilinear_grid(&strided)))
    });
    g.bench_function("strided_fallback_masked", |b| {
        b.iter(|| black_box(sample_bilinear_grid(&strided_masked)))
    });

    // Average kernel: 512 -> 256 downsample, ~2px footprint.
    for (name, band) in [
        ("average_downsample", &contiguous),
        ("average_downsample_masked", &contiguous_masked),
    ] {
        g.bench_function(name, |b| {
            b.iter(|| {
                let kernel = Resampling::Average;
                let band = black_box(band);
                let scale = SRC_SIDE_PX as f64 / DST_SIDE_PX as f64;
                let mut acc = 0.0;
                for r in 0..DST_SIDE_PX {
                    for c in 0..DST_SIDE_PX {
                        let src_col = (c as f64 + 0.5) * scale;
                        let src_row = (r as f64 + 0.5) * scale;
                        acc += kernel.sample_average(
                            band,
                            src_col,
                            src_row,
                            scale * 0.5,
                            scale * 0.5,
                            0.0,
                        );
                    }
                }
                black_box(acc)
            })
        });
    }

    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
