//! Public integration tests for src/render/encode.rs.

use std::error::Error;

use async_geotiff::error::AgError;
use async_geotiff::render::encode::{self, TileFormat};
use ndarray::Array3;

#[test]
fn png_encoder_failure_preserves_its_image_error() {
    let image = Array3::zeros((0, 1, 4));
    let error =
        encode::encode(&image, TileFormat::Png).expect_err("PNG requires nonempty dimensions");
    assert!(matches!(error, AgError::Encode(_)));
    assert!(error
        .source()
        .is_some_and(|source| source.is::<image::ImageError>()));
}
