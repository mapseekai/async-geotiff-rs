//! Public integration tests for src/io/window.rs.

#[path = "../support/fixtures.rs"]
mod fixtures;

use std::sync::Arc;

use async_geotiff::error::AgError;
use async_geotiff::io::window::{stitch, stitch_with_info, IfdInfo};
use async_geotiff::pixel::PixelData;
use async_tiff::reader::{Endianness, ObjectReader};
use async_tiff::tags::Tag;
use async_tiff::{Array, ImageFileDirectory, TagValue};
use bytes::Bytes;
use object_store::memory::InMemory;
use object_store::path::Path;
use object_store::ObjectStoreExt;

#[tokio::test]
async fn rejects_mixed_native_and_upcast_tiles_in_either_order() {
    let (ifd, native) = fixtures::decoded_fixture_block("uint16.tif", 0).await;
    let (_, mask) = fixtures::decoded_fixture_block("mask_16_32.tif", 1).await;
    let info = IfdInfo::from(&ifd).validate().unwrap();
    let coords = [(0, 0), (1, 0)];
    for tiles in [[&mask, &native], [&native, &mask]] {
        for result in [
            stitch(&tiles, &coords, &ifd, 31, 0, 2, 1),
            stitch_with_info(&tiles, &coords, &info, 31, 0, 2, 1),
        ] {
            assert!(
                matches!(&result, Err(AgError::Tiff(message))
                    if message == "stitch: mixed dtypes across tiles in one IFD"),
                "{result:?}"
            );
        }
    }
}

#[tokio::test]
async fn retains_native_pixels_and_converts_combined_upcast_tiles() {
    let (ifd, native) = fixtures::decoded_fixture_block("uint16.tif", 0).await;
    let (_, mask) = fixtures::decoded_fixture_block("mask_16_32.tif", 1).await;
    let signed = signed_block().await;
    let coords = [(0, 0), (1, 0)];
    assert!(matches!(
        stitch(&[&native, &native], &coords, &ifd, 31, 0, 2, 1).unwrap(),
        PixelData::U16(pixels) if pixels.as_slice() == Some(&[3200, 100])
    ));
    assert!(matches!(
        stitch(&[&mask, &signed], &coords, &ifd, 31, 0, 2, 1).unwrap(),
        PixelData::F32(pixels) if pixels.as_slice() == Some(&[0.0, -6.0])
    ));
}

async fn signed_block() -> Array {
    const SIDE: u32 = 32;
    const SAMPLES: u32 = SIDE * SIDE;
    let tags = [
        (Tag::ImageWidth, TagValue::Unsigned(SIDE)),
        (Tag::ImageLength, TagValue::Unsigned(SIDE)),
        (Tag::BitsPerSample, TagValue::Short(8)),
        (Tag::PhotometricInterpretation, TagValue::Short(1)),
        (Tag::SamplesPerPixel, TagValue::Short(1)),
        (Tag::TileWidth, TagValue::Unsigned(SIDE)),
        (Tag::TileLength, TagValue::Unsigned(SIDE)),
        (Tag::TileOffsets, TagValue::Unsigned(0)),
        (Tag::TileByteCounts, TagValue::Unsigned(SAMPLES)),
        (Tag::SampleFormat, TagValue::Short(2)),
    ];
    let ifd = ImageFileDirectory::from_tags(tags.into(), Endianness::LittleEndian).unwrap();
    let store = Arc::new(InMemory::new());
    let path = Path::from("int8_tile");
    let bytes = Bytes::from_static(&[(-6i8) as u8; SAMPLES as usize]);
    store.put(&path, bytes.into()).await.unwrap();
    let reader = ObjectReader::new(store, path);
    ifd.fetch_tile(0, 0, &reader)
        .await
        .unwrap()
        .decode(&Default::default())
        .unwrap()
}
