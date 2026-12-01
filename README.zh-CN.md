# async-geotiff

[English](https://github.com/mapseekai/async-geotiff-rs/blob/main/README.md) | 中文 | [文档站](https://async-geotiff-rs.pages.dev/zh/) | [API 文档](https://docs.rs/async-geotiff)

纯 Rust 异步库，用于读取云优化 GeoTIFF（COG）并按 Raster Style 3.0 规范渲染 XYZ 地图瓦片。

**不依赖 GDAL。** 栅格 I/O 使用 [`async-tiff`](https://docs.rs/async-tiff) 和 [`object_store`](https://docs.rs/object_store)；通用重投影使用 [`proj`](https://docs.rs/proj)（依赖系统 `libproj`，通过 Cargo feature 启用）；仿射变换使用 [`raffine`](https://docs.rs/raffine)；色带使用 [`colorous`](https://docs.rs/colorous)；重采样使用 [`fast_image_resize`](https://docs.rs/fast_image_resize)；图像编码使用 [`image`](https://docs.rs/image)。

## 构建要求

- Rust >= 1.92（与 `Cargo.toml` 中的 `rust-version` 一致）。
- 默认的 `proj` feature 需要系统安装 `libproj` 9.x：
  - macOS：`brew install proj`
  - Debian/Ubuntu：`apt install libproj-dev libsqlite3-dev libtiff-dev clang`
- 不使用原生 PROJ 构建：`cargo build --no-default-features`（保留同坐标系瓦片以及内置的 EPSG:4326 <-> EPSG:3857 路径）。

## 快速开始

### 作为库使用

```toml
[dependencies]
async-geotiff = "0.13.0"
```

默认启用 `proj` 和 `mosaic` feature。如需去掉系统 `libproj` 依赖并保留镶嵌能力：

```toml
[dependencies]
async-geotiff = { version = "0.13.0", default-features = false, features = ["mosaic"] }
```

HTTP 服务仅位于 `examples/serve.rs`，库本身不依赖 Axum。业务代码直接调用 `CogReader`、`Tiler` 或 `MosaicTiler`。读取多个数据源时，克隆同一个 `BlockCache` 句柄并为每个 reader 分配唯一的 `source_id`，即可让所有 reader 共享同一份解码块内存预算。

完整代码示例、点查询与数据源快照一致性见[作为库使用](https://async-geotiff-rs.pages.dev/zh/docs/get-started/library-usage/)。

### 示例服务

在 Git 仓库根目录运行：

```bash
# 读取远程 COG
cargo run --release --example serve -- https://example.com/cog.tif

# 省略 URL，浏览本地 data/*.tif 文件
cargo run --release --example serve
```

打开内置查看器之一：

- `http://127.0.0.1:8080/maplibre`
- `http://127.0.0.1:8080/openlayers`
- `http://127.0.0.1:8080/leaflet`

默认监听 `127.0.0.1:8080`，可通过 `ASYNC_GEOTIFF_BIND` 修改：

```bash
ASYNC_GEOTIFF_BIND=0.0.0.0:8080 cargo run --release --example serve
```

直接请求瓦片：

```bash
curl 'http://127.0.0.1:8080/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=pseudocolor&bidx=1&method=linear&rescale=0,3000&colormap_name=viridis'
```

## 样式与波段计算

样式基于 `raster-style = "=0.4.0"`（协议 3.0 JSON 与 Q3 查询参数格式）。Rust 入口为 `TileStyle::from_json`、`TileStyle::from_raster_query` 和 `TileStyle::from_raster_style`。

```rust
let style = async_geotiff::style::TileStyle::from_json(r#"{
  "version": "3.0",
  "renderer": {"type": "rgb", "bidx": [1, 2, 3]},
  "stretch": {"method": "linear", "rescale": [[0, 3000]]}
}"#)?;
let bytes = tiler.tile(coord, &style).await?;
```

核心规则：

- HTTP 请求只接受完整 Q3 参数（`version=3.0&type=...`）。未知字段、旧版参数和未实现的规范能力均返回错误。
- 默认样式为灰度波段 1 并固定映射到 `[0, 255]`；高位深数据需显式指定拉伸参数。
- 波段计算（`renderer.expression`）支持从 1 开始的 `bN` 引用、括号、`+ - * /` 和一元负号。灰度与伪彩色接受一个表达式，RGB 接受三个以分号分隔的表达式。`expression` 与 `bidx` 互斥；引用波段的 NoData 和非有限结果输出透明像元。
- 镶嵌渲染在同一个样式文档的 `extensions` 中声明 Mosaic 1.0.0 Schema，添加 `raster:mosaic` 配置后调用 `mosaic.tile(coord, &style)`。
- 输出格式支持 PNG 和无损 WebP（需启用 `webp` feature）。

波段计算示例：

```bash
curl 'http://127.0.0.1:8080/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=gray&expression=(b5-b4)%2F(b5%2Bb4)&method=linear&rescale=-1,1'
```

完整能力范围与迁移对照见[样式指南](https://async-geotiff-rs.pages.dev/zh/docs/guides/styling/)，破坏性变更记录见 [CHANGELOG.md](https://github.com/mapseekai/async-geotiff-rs/blob/main/CHANGELOG.md)，路由与参数定义见[瓦片 API](https://async-geotiff-rs.pages.dev/zh/docs/reference/tile-api/)。

## 可选 STAC 示例

启用 `stac` feature 后，通过启动环境变量将 `/mosaic/tiles/...` 连接到固定的 STAC API、集合和 COG 资产键：

```bash
ASYNC_GEOTIFF_STAC_URL=https://earth-search.aws.element84.com/v1 \
ASYNC_GEOTIFF_STAC_COLLECTION=sentinel-2-l2a \
ASYNC_GEOTIFF_STAC_ASSET_KEY=visual \
cargo run --example serve --features stac
```

三个变量必须同时设置，且与 `ASYNC_GEOTIFF_MOSAIC` 互斥。它们只在进程启动时读取，HTTP 请求无法将其当作任意目标代理。资产读取继续受默认 `HttpAccessPolicy` 约束（拦截环回、链路本地和云元数据地址）。

STAC 发现限制分页体积与页数（单响应 1 MiB、累计响应 8 MiB、128 页、资产元数据 8 MiB）以及单瓦片资产上限（`MosaicConfig::max_assets_per_tile`）。在 Rust 中配置自定义认证、代理或超时时，将 `reqwest` 0.11 的 `ClientBuilder` 传入 `StacSource::with_http_client_builder`；详情见[镶嵌指南](https://async-geotiff-rs.pages.dev/zh/docs/guides/mosaics/)。

## 支持的瓦片网格与像素类型

- **TileMatrixSet：** `WebMercatorQuad`（EPSG:3857）和 `WorldCRS84Quad`（EPSG:4326）。
- **源 COG 像素类型：** U8、U16、I16、U32、I32、F32 和 F64（在读取与重投影边界统一转为 F64）。

## 架构

```text
示例 HTTP 请求（axum，examples/serve.rs）
  ├─ TMS.tile_bbox(z, x, y)            tile-grid
  ├─ CogReader.read_window              async-tiff + object_store
  │    └─ 从共享 BlockCache 读取原生解码块（单一字节预算）；
  │       未命中时合并请求，并在受信号量限制的 spawn_blocking 中解码
  ├─ warp::warp（src_crs != dst_crs）   proj 粗网格 + 双线性重投影
  │    └─ 受信号量限制的 spawn_blocking（Proj 为 !Send + !Sync）
  ├─ 渲染管线                           ndarray + raster-style
  │    ├─ 每波段拉伸
  │    ├─ gamma / opacity
  │    └─ gray / RGB / pseudocolor / categorized / single_color
  └─ PNG / 无损 WebP 编码               image（+ image-webp）
```

超出影像范围的瓦片返回 `Ok(None)`（示例服务映射为 HTTP 204）。

模块布局：

```text
src/
  error.rs            AgError + AgResult
  bounds.rs           Bbox + GeoTransform（封装 raffine::Affine）
  crs.rs              Crs 标识
  pixel.rs            PixelData + ImageData
  tms.rs              WebMercatorQuad + WorldCRS84Quad
  blocking.rs         用于 spawn_blocking 并发的 CpuLimiter
  request.rs          RequestLimiter、RequestOptions 与取消控制
  work_budget.rs      限制在途工作内存的 WorkBudget
  io/
    cog.rs            CogReader 打开、元数据与块读取编排
    block_cache.rs    共享解码块缓存（BlockKey/BlockCache）
    decode.rs         受信号量限制的单块解码辅助函数
    point.rs          CogReader::point 点查询
    snapshot.rs       SnapshotPolicy 与强校验器约束
    stats.rs          嵌入式统计与直方图
    window.rs         源瓦片范围与拼接辅助函数
  warp/               Projector + Resampling + 粗网格重投影
  render/             colormap、expression、encode、pipeline
  style/              Raster Style JSON/Q3 校验与渲染计划
  tiler.rs            单源瓦片编排器
  mosaic/             MosaicTiler、MosaicSource、MosaicJSON、STAC、HttpAccessPolicy
examples/
  serve.rs            示例服务入口与查看器装配
  serve/server.rs     示例服务的 Axum 路由
  maplibre.html       MapLibre 查看器
  openlayers.html     OpenLayers 查看器
  leaflet.html        Leaflet 查看器
```

## 并发与性能

CPU 密集型的解码、拼接、重投影和渲染任务在异步信号量保护下的 `spawn_blocking` 中执行。解码并发通过 `CogReader::builder().max_decode_tasks(n)`（或共享 `CpuLimiter`）配置，瓦片重投影与渲染并发通过 `TilerConfig::max_blocking_tasks` 配置。两者默认取主机可用并行度，并将 0 修正为 1 个 permit。

共享 `BlockCache` 默认分配 **512 MiB** 用于驻留解码块。正在进行的读取、解码缓冲区及其他在途工作由独立的 `WorkBudget` 计账（默认 512 MiB）。

- **优先调整缓存容量。** 512 MiB 可覆盖大型 RGB COG 的常见视口；多数据集服务或大范围平移缩放建议设为 1024 MiB。
- **结合业务影像实测 ZSTD 与 DEFLATE。** 压缩比、块大小和存储延迟共同决定解码开销。
- **保持 `ASYNC_GEOTIFF_MAX_TILE_TASKS` 为默认值**（可用 CPU 并行度，获取失败时回退为 4），除非性能分析证实存在 CPU 争用；设得过低会增加排队延迟。
- **冷读取采用 single-flight 合并。** 多个并发请求访问同一未缓存块时共享一次获取和解码。如果持有者取消（如客户端断开），等待者会重新发起获取而不是直接报错。

缓存与 CPU 调优见[生产运行](https://async-geotiff-rs.pages.dev/zh/docs/guides/production/)，可复现的本地基准见[本地负载测量](https://async-geotiff-rs.pages.dev/zh/docs/guides/local-workload/)。

## 可观测性

库只发出 [`tracing`](https://docs.rs/tracing) span，不依赖 OpenTelemetry。

**Span：** `Tiler::tile` 和 `CogReader::read_window` 带有 `#[tracing::instrument]`（包含 source ID、瓦片坐标、概览层级与输出格式），可通过 `tracing-opentelemetry` 导出：

```rust
use tracing_subscriber::prelude::*;
tracing_subscriber::registry()
    .with(tracing_subscriber::EnvFilter::new("async_geotiff=info"))
    .with(tracing_opentelemetry::layer().with_tracer(tracer))
    .init();
```

**缓存指标：** 定期读取 `BlockCache::stats()` 并上报到指标系统：

```rust
let s = block_cache.stats(); // BlockCacheStats { hits, misses, decoded, fetched, entries, resident_bytes }
// hit_ratio       = hits / (hits + misses)
// memory_pressure = resident_bytes / configured_budget
```

请求速率、延迟分位数和 HTTP 204 比例等边界指标应在调用处根据 `Ok(Some)` / `Ok(None)` / `Err` 记录。

## 许可证

MIT，详见 [LICENSE-MIT](https://github.com/mapseekai/async-geotiff-rs/blob/main/LICENSE-MIT)。
