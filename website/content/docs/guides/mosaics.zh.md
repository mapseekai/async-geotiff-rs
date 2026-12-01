---
title: 镶嵌与 STAC
description: 使用 MosaicJSON、STAC 或自定义 MosaicSource 合成重叠 COG 资产，并配置并发上限与 HTTP 访问策略。
weight: 20
---

默认启用的 `mosaic` feature 提供 `MosaicTiler` 与 `MosaicSource` trait。`MosaicSource` 将瓦片坐标映射为有序的 COG 资产列表，`MosaicTiler` 打开并重投影这些资产、归并重叠像元，最后统一渲染。如需禁用镶嵌但保留 `proj`，使用 `--no-default-features --features proj` 构建。

## MosaicJSON {#mosaicjson}

运行内置示例或指定本地 MosaicJSON 文件：

```bash
cargo run --example mosaic_json
cargo run --example mosaic_json -- /path/to/mosaic.json
```

解析器支持 MosaicJSON 0.0.3。由于其 quadkey 索引定义在 `WebMercatorQuad` 下，在 `WorldCRS84Quad` 中查询 MosaicJSON 数据源会返回错误。

启动示例服务并通过 `/mosaic/tiles/...` 提供镶嵌瓦片：

```bash
ASYNC_GEOTIFF_MOSAIC=/path/to/mosaic.json \
  cargo run --release --example serve
```

## Raster Style 3.0 镶嵌配置 {#style}

```rust
let style = TileStyle::from_json(r#"{
  "version": "3.0",
  "extensions": ["https://mapseekai.github.io/raster-style/extensions/raster/mosaic/v1.0.0/schema.json"],
  "renderer": {"type": "rgb", "bidx": [3, 2, 1]},
  "stretch": {"method": "linear", "rescale": [[0, 3000]]},
  "raster:mosaic": {"pixel_selection": "highest", "stage": "before_channels", "rank_channel": 1}
}"#)?;
let tile = mosaic.tile(coord, &style).await?;
```

- `before_channels` 先合并去重后的源依赖波段，再执行表达式；`after_channels` 先对每个源计算表达式，再合并输出通道。上例的依赖表为 `[1, 2, 3]`，因此 `rank_channel: 1` 比较源波段 1；改为 `after_channels` 后则比较第一个输出通道（源波段 3）。
- 极值并列时保留顺序靠前数据源的完整元组。`mean` 和 `median` 按完整有效元组逐通道计算，并在极值有限输入下避免中间计算溢出。
- 资产列表始终由服务端 `MosaicSource` 提供，不写入 JSON/Q3 样式。暂不支持源 Alpha 波段，请求时返回能力错误。详见[样式指南](/zh/docs/guides/styling/)。

Q3 示例：

```text
/mosaic/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=rgb&bidx=3&bidx=2&bidx=1&method=linear&rescale=0,3000&extensions=%5B%22https%3A%2F%2Fmapseekai.github.io%2Fraster-style%2Fextensions%2Fraster%2Fmosaic%2Fv1.0.0%2Fschema.json%22%5D&extension_fields=%7B%22raster%3Amosaic%22%3A%7B%22pixel_selection%22%3A%22mean%22%2C%22stage%22%3A%22after_channels%22%7D%7D
```

在 MapLibre 查看器中，将 **Source** 切换为 **mosaic** 后可调整合并阶段与 `rank_channel`。

## 像元选择与并发上限 {#selection}

| 策略 | 行为 |
| --- | --- |
| `First` | 首个有效像元生效；瓦片被完全覆盖后提前终止。 |
| `Highest` | 取 `rank_channel` 最大的完整元组。 |
| `Lowest` | 取 `rank_channel` 最小的完整元组。 |
| `Mean` | 对有效样本流式求均值，内存占用不随资产数增长。 |
| `Median` | 对有效样本求中位数，需保留全部参与图像直至结束（保留上限 256 MiB，同时受 `WorkBudget` 约束）。 |

`bidx` 与 `rank_channel` 均从 1 开始；`rank_channel` 指合并阶段的通道位置。`First` 和极值并列依赖资产顺序，因此 `MosaicSource` 应返回确定性顺序。

`MosaicConfig` 默认值：

- `chunk_size`：`8`（每批并发处理的资产数）。
- `reader_capacity`：`256`（每个 `MosaicTiler` 池中保留的已打开 reader 上限）。
- `max_assets_per_tile`：`64`（单瓦片资产硬上限；超限直接报错，不截断输出；设为 `0` 仅关闭数量上限）。

```rust
use async_geotiff::io::{BlockCache, BlockCacheConfig};
use async_geotiff::mosaic::{HttpAccessPolicy, MosaicConfig, MosaicTiler};

let cache = BlockCache::new(BlockCacheConfig::default());
let config = MosaicConfig {
    chunk_size: 4,
    reader_capacity: 64,
    max_assets_per_tile: 32,
    ..Default::default()
};
let mosaic = MosaicTiler::builder(source)
    .config(config)
    .block_cache(cache)
    .http_policy(HttpAccessPolicy::strict())
    .build();
```

面对不可信索引或低缩放级别请求时，应保持 `max_assets_per_tile` 开启，避免请求放大。

## STAC 数据源 {#stac}

启用 `stac` feature 并同时提供以下三个启动环境变量（与 `ASYNC_GEOTIFF_MOSAIC` 互斥）：

```bash
ASYNC_GEOTIFF_STAC_URL=https://earth-search.aws.element84.com/v1 \
ASYNC_GEOTIFF_STAC_COLLECTION=sentinel-2-l2a \
ASYNC_GEOTIFF_STAC_ASSET_KEY=visual \
  cargo run --release --example serve --features stac
```

三个配置在启动时固定，HTTP 查询参数无法将服务转为任意 STAC 或 COG 代理。启动后访问 <http://127.0.0.1:8080/maplibre>（启用 STAC 时默认进入 mosaic 模式）。

STAC 发现限制与客户端定制：

- **分页与元数据上限：** 按服务端顺序跟随同源 GET/POST 分页，硬限制为单响应 **1 MiB**、累计响应 **8 MiB**、**128 页**及资产元数据 **8 MiB**；超限直接报错，不返回不完整结果。
- **自定义 HTTP 客户端：** 需要自定义认证头、代理或超时时，将未 `build()` 的 `reqwest` 0.11 `ClientBuilder` 传入 `StacSource::with_http_client_builder(api_url, builder, collections, asset_key)?`。`StacSource` 保留原有配置，并将重定向策略替换为最多 10 次同源跳转（跨源跳转在发送凭据前拒绝），传输错误不暴露完整 URL。`StacSource::new` 签名保持不变。
- **已弃用构造函数：** `with_http_client` 和 `with_client` 会在发现阶段直接报错（已构建客户端的重定向策略无法覆盖）；迁移时请将认证头与超时配置放入 `ClientBuilder` 并改用 `with_http_client_builder`。

## HTTP 资产访问策略 {#http-policy}

| 策略 | 允许目标 | 拦截目标 |
| --- | --- | --- |
| 默认策略 | 公网与私网 HTTP(S) 主机 | 环回地址、链路本地地址、云元数据地址 |
| `HttpAccessPolicy::strict()` | 仅公网 HTTPS 主机 | HTTP、私有网段、环回、链路本地、云元数据地址 |
| `HttpAccessPolicy::permissive()` | 任意 HTTP(S) 主机（仅限运维完全受控的资产列表） | 无 |

- 示例服务会显式放行自身 HTTP 主机名以读取 `/data` 资产，其余主机沿用默认策略（无环境变量覆盖）。接收不可信 MosaicJSON 或 STAC 输入的服务应直接构造 `MosaicTiler` 并传入 `HttpAccessPolicy::strict()`。
- 镶嵌错误与日志会自动脱敏预签名 URL 中的查询字符串。
- `HttpAccessPolicy` 仅在 URL 解析阶段校验目标地址，不能替代出站网络防火墙、客户端超时、文档大小上限或业务层的日志脱敏。
