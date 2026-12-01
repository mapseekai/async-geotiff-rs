---
title: 示例 HTTP API
description: examples/serve.rs 的路由表、Q3 查询参数、扩展声明与 HTTP 状态码参考。
weight: 10
---

`examples/serve.rs` 的 HTTP 路由与参数参考。这些接口仅属于示例服务，`async-geotiff` 库本身不依赖 Axum。

## 路由 {#routes}

| 方法与路径 | 用途 |
| --- | --- |
| `GET /tiles/{tms}/{z}/{x}/{y}.{ext}` | 渲染当前选中的单 COG 瓦片。 |
| `GET /mosaic/tiles/{tms}/{z}/{x}/{y}.{ext}` | 渲染已配置的 MosaicJSON 或 STAC 镶嵌瓦片。 |
| `GET /datasets` | 列出 `data/` 下发现的本地 TIFF 文件。 |
| `GET /cache/stats` | 返回 `BlockCache::stats()` 的 JSON 统计。 |
| `GET /formats` | 返回当前二进制编译支持的输出格式。 |
| `GET /bounds` | 返回内置查看器使用的数据集边界。 |
| `GET`、`HEAD /data/{name}` | 以 HTTP Range 方式提供 `data/` 下的本地 TIFF。 |

- 支持的 `{tms}`：`WebMercatorQuad`、`WorldCRS84Quad`。
- 支持的 `{ext}`：`png`，以及启用 `webp` feature 后的无损 `webp`。
- 默认输出瓦片尺寸：`256 × 256`。

## Raster Style Q3 参数 {#parameters}

两条瓦片路由均要求完整 Q3 参数（`version=3.0&type=...`）。未知字段、旧版参数与未支持的能力直接报错。`dataset`、`mode` 和 `_v` 为示例服务的单值上下文参数（不属于样式文档）；资产 URL 不通过查询参数传入。

| 参数 | 是否可重复 | 含义 |
| --- | --- | --- |
| `version` / `type` | 否 | `3.0` 与 `gray` / `rgb` / `pseudocolor` / `categorized` / `single_color`。 |
| `bidx` | 是 | 从 1 开始的源波段索引（RGB 必须恰好 3 个）。 |
| `expression` | 否 | 灰度/伪彩色为 1 个表达式，RGB 为 3 个分号分隔表达式；与 `bidx` 互斥。 |
| `method` / `rescale` | 仅 `rescale` | `none`、`linear`、`minmax`、`percentile`、`stddev`、`histogram_equalization`、`curve`。 |
| `colormap_name` / `colormap` | 否 | 命名色带或原生精确值/半开区间色表。 |
| `nodata` | 否 | 有限数值或 `nan`。 |
| `color_formula` | 否 | 按顺序执行的受支持 Gamma 操作。 |
| `opacity` | 否 | `0`–`1`（默认 `1`）。 |
| `resampling` / `reproject` | 否 | `nearest`、`bilinear`、`cubic`、`cubic_spline`、`lanczos`、`average`。 |
| `extensions` | 否 | 百分号编码的 JSON 数组，声明精确版本 Schema URL。 |
| `extension_fields` | 否 | 百分号编码的 JSON 对象，包含 `raster:tile` 和/或 `raster:mosaic`。 |

扩展声明规则：

- **Tile 1.0.0**（`https://mapseekai.github.io/raster-style/extensions/raster/tile/v1.0.0/schema.json`）：`raster:tile` 支持 `tilesize`（`64`、`128`、`256`、`512`、`1024`）与 `format`（`png`，或带 `lossless: true` 的 `webp`），且格式必须与路径后缀 `{ext}` 一致。
- **Mosaic 1.0.0**（`https://mapseekai.github.io/raster-style/extensions/raster/mosaic/v1.0.0/schema.json`）：`raster:mosaic` 必填 `pixel_selection` 与 `stage`，`highest`/`lowest` 可选填从 1 开始的 `rank_channel`。
- 旧版瓦片与镶嵌短参数均报错。原始 Q3 中的 `+` 必须编码为 `%2B`，不要预先解码查询片段。完整语义见[样式指南](/zh/docs/guides/styling/)。

## 状态码 {#responses}

| 状态码 | 含义 |
| --- | --- |
| `200 OK` | 编码后的 PNG 或无损 WebP 字节。 |
| `204 No Content` | 瓦片坐标合法，但完全位于源数据或投影有效范围之外。 |
| `4xx` | 样式参数无效、能力不支持或坐标格式错误。 |
| `408 Request Timeout` | 请求已取消（`AgError::Cancelled`）。 |
| `503 Service Unavailable` | 达到请求准入上限（`AgError::Overloaded`）。 |
| `504 Gateway Timeout` | 请求超过截止时间（`AgError::DeadlineExceeded`）。 |
