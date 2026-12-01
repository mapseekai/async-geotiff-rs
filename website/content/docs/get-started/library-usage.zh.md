---
title: 作为库使用
description: 在 Rust 中打开 COG、渲染瓦片、执行点查询、共享块缓存以及调用底层采样接口。
weight: 30
---

在 Rust 应用中直接集成 `async-geotiff`（无需引入示例 HTTP 服务）。本文按顺序介绍依赖配置、瓦片渲染、点查询、共享缓存以及底层采样与直方图接口。

## 添加依赖 {#setup}

```bash
cargo new async-geotiff-demo
cd async-geotiff-demo
```

```toml
[dependencies]
async-geotiff = "0.14.0"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

如需去掉系统 `libproj` 依赖并保留镶嵌 API，可配置 `default-features = false, features = ["mosaic"]`（此时通用 CRS 转换不可用）。本地源码调试可将 `version` 替换为 `path = "../async-geotiff-rs"`。

## 渲染一张瓦片 {#render-one-tile}

```rust
use std::sync::Arc;

use async_geotiff::io::CogReader;
use async_geotiff::style::TileStyle;
use async_geotiff::tiler::Tiler;
use async_geotiff::tms::{TileCoord, TileMatrixSet};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = "https://raw.githubusercontent.com/cogeotiff/rio-tiler/0b08b7f35a8b639cee2f35a0cb565034f7b55bfd/tests/fixtures/cog.tif";
    let reader = Arc::new(
        CogReader::builder()
            .source_id(url)
            .open_http(url)
            .await?,
    );
    let tiler = Tiler::new(reader);
    let style = TileStyle::from_raster_query(
        "version=3.0&type=pseudocolor&bidx=1&colormap_name=viridis&method=linear&rescale=0,3000",
    )?;
    let coord = TileCoord {
        tms: TileMatrixSet::WebMercatorQuad,
        z: 0,
        x: 0,
        y: 0,
    };

    if let Some(bytes) = tiler.tile(coord, &style).await? {
        std::fs::write("tile.png", bytes)?;
    } else {
        eprintln!("tile is outside the dataset or projection domain");
    }
    Ok(())
}
```

`TileStyle::from_raster_query` 接受与示例 HTTP 服务一致的 Q3 查询字符串（不含开头的 `?`）。

直接读取未渲染栅格数据时：

- `CogReader::read_window` 返回独占所有权的 `ImageData`。
- `Tiler::warp_tile` 返回 `Option<ImageData>`：源窗口为空或瓦片超出投影有效域时返回 `None`；有效窗口返回的 `Some(ImageData)` 中，掩膜仍可能全为无效。调用方可直接移动像素数组和掩膜进入后续计算。

## 点查询与地理范围 {#point-and-bounds}

- **`CogReader::point(x, y, &coord_crs, bidx)`** 按 `coord_crs` 坐标采样最近像元，不执行渲染；影像范围外返回 `None`。波段从 1 开始编号，对应 `read_window` 的输出波段；空切片按原顺序返回全部输出波段。
- **Alpha 与掩膜规则：** 没有独立 TIFF 掩膜时，首个 Alpha 通道会转为有效性掩膜并从输出波段中移除（因此普通 RGBA 点查询返回 RGB）。存在独立掩膜时保留原生波段并使用该掩膜。无效像元返回 `Some(PointValue { valid: false, .. })`，不会触发波段选择错误。渲染阶段仍受 Raster Style 对 Alpha 数据源的独立限制约束。
- **`wgs84_bounds()`** 返回数据集的地理包络。投影足迹包含极点时，包络覆盖该极点且经度跨 `[-180, 180]`。包络可能大于实际有效影像区域，精确覆盖需通过像元查询或掩膜确认。

## 共享内存与 CPU 预算 {#shared-budgets}

打开多个 COG 时，共用同一个 `BlockCache` 并为每个 reader 分配稳定且唯一的 `source_id`：

```rust
use async_geotiff::io::{BlockCache, BlockCacheConfig, CogReader};

let cache = BlockCache::new(BlockCacheConfig::default());

let first = CogReader::builder()
    .source_id("scene-a")
    .block_cache(cache.clone())
    .open_http("https://example.com/a.tif")
    .await?;

let second = CogReader::builder()
    .source_id("scene-b")
    .block_cache(cache)
    .open_http("https://example.com/b.tif")
    .await?;
```

共用同一 `BlockCache` 的 reader 共享默认 **512 MiB** 的驻留解码块预算。`source_id` 属于缓存键的一部分，只应在指向同一逻辑 COG 时复用。

## 底层采样、缓存与直方图接口 {#sample-band}

- **重采样核（`async_geotiff::warp::resampler`）：** 每个波段先调用 `BandView::try_new(values.view(), mask.view())?`（数值数组与掩膜行列不一致时返回 `AgError::Warp`），再将 `&band` 传给 `Resampling::sample_masked`、`sample_average`、`sample_average_polygon` 或 `sample_mode`。无掩膜时使用 `BandView::unmasked(values.view())` 或直接调用 `Resampling::sample`。
- **直接调用缓存（`BlockCache::try_get_with`）：** 通过 `as_ref()` 检查返回的 `Arc<AgError>`。等待同一初始化任务的并发调用方会收到同一错误实例（保留原始错误来源）；初始化失败后该键可被后续请求重试。
- **嵌入式直方图（`io::stats::Histogram::quantile`）：** 接受公开的 `u64` 分桶计数（含手动构造的直方图），累计过程不发生 `u64` 溢出。100% 分位返回最后一个非空桶的上边界，忽略尾部空桶（即使前置桶计数很大）。该接口独立于 Raster Style 的统计拉伸。
