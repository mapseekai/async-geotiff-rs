//! Public integration tests for src/io/block_cache.rs.

use std::io;
use std::sync::Arc;

use async_geotiff::error::AgError;
use async_geotiff::io::{BlockCache, BlockKey, BlockKind, DecodedBlock};
use tokio::sync::oneshot;

#[path = "../support/fixtures.rs"]
mod fixtures;

fn block_key() -> BlockKey {
    BlockKey {
        source: "uint16.tif".into(),
        level: 0,
        kind: BlockKind::Data,
        tx: 0,
        ty: 0,
    }
}

#[tokio::test]
async fn concurrent_initializers_share_error_and_allow_retry() {
    let cache = BlockCache::new(Default::default());
    let key = block_key();
    let (release, wait) = oneshot::channel();
    let first = cache.try_get_with(key.clone(), async {
        wait.await.unwrap();
        Err(AgError::ResourceLimit("decode budget".into()))
    });
    let second = cache.try_get_with(key.clone(), async { Err(AgError::Cancelled) });
    tokio::pin!(first, second);
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut second).is_pending());
    release.send(()).unwrap();

    let (first, second) = tokio::join!(first, second);
    let first = first.err().expect("initializer should fail");
    let second = second.err().expect("waiter should receive the failure");
    assert!(matches!(first.as_ref(), AgError::ResourceLimit(msg) if msg == "decode budget"));
    assert!(Arc::ptr_eq(&first, &second));
    assert!(cache.get(&key).await.is_none());

    let block = cache
        .try_get_with(key.clone(), async {
            let (_, array) = fixtures::decoded_fixture_block("uint16.tif", 0).await;
            Ok(DecodedBlock::new(array))
        })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&block, &cache.get(&key).await.unwrap()));
}

#[tokio::test]
async fn initializer_error_keeps_its_source() {
    let cache = BlockCache::new(Default::default());
    let result = cache
        .try_get_with(block_key(), async {
            Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short read").into())
        })
        .await;
    let error = result.err().expect("initializer should fail");
    assert!(matches!(error.as_ref(), AgError::Io(_)));
    let source = std::error::Error::source(error.as_ref())
        .and_then(|error| error.downcast_ref::<io::Error>())
        .unwrap();
    assert_eq!(source.kind(), io::ErrorKind::UnexpectedEof);
}
