---
title: Cargo features
description: async-geotiff 的编译期 feature 标志、默认配置与依赖影响。
weight: 20
---

`async-geotiff` 0.13 的编译期 feature 列表。PNG 编码始终编译；`serve`、`mosaic_source` 和 `mosaic_json` 示例要求启用 `mosaic`。

| Feature | 默认 | 作用 |
| --- | ---: | --- |
| `proj` | 是 | 通过系统 `libproj` 启用通用 CRS 转换。 |
| `mosaic` | 是 | 启用 `MosaicTiler`、`MosaicSource`、MosaicJSON 与异步资产扇出。 |
| `webp` | 否 | 通过 `image` 启用无损 WebP 编码。 |
| `jpeg` | 否 | 启用底层 JPEG 编码器（Raster Style 样式请求暂不支持 JPEG）。 |
| `stac` | 否 | 添加 `StacSource`，并隐含启用 `mosaic`。 |
| `perf-tracing` | 否 | 发出详细的内部耗时事件。 |
| `tokio-console` | 否 | 启用 Tokio Console 集成，并隐含启用 `perf-tracing`。 |

常用构建命令：

```bash
# 默认：proj + mosaic + PNG
cargo build --release

# 最小构建：不含 libproj 与镶嵌
cargo build --release --no-default-features

# 示例服务启用 PNG 与无损 WebP
cargo run --release --example serve --features webp

# 示例服务启用 STAC 镶嵌源
cargo run --release --example serve --features stac

# 全量 feature 测试
cargo test --all-features --locked
```
