---
title: 样式与波段计算
description: 使用 Raster Style 3.0 JSON 和 Q3 输入配置栅格渲染、拉伸、波段表达式、颜色公式与镶嵌选择。
weight: 10
---

样式解析基于 `raster-style = "=0.4.0"`（协议 `3.0`，Rust 1.92），适用于 `Tiler::tile` 与 `MosaicTiler::tile`。SDK 负责结构与语义校验，渲染器在执行前拒绝未支持的能力、未知字段和重复单值参数。

## Rust 与 HTTP 输入 {#recipes}

### Rust API

```rust
use async_geotiff::style::TileStyle;

let style = TileStyle::from_json(r#"{
  "version": "3.0",
  "extensions": ["https://mapseekai.github.io/raster-style/extensions/raster/tile/v1.0.0/schema.json"],
  "renderer": {"type": "pseudocolor", "bidx": [1], "colormap_name": "viridis"},
  "stretch": {"method": "linear", "rescale": [[0, 3000]]},
  "raster:tile": {"format": "png", "tilesize": 256}
}"#)?;
```

- 入口函数：`TileStyle::from_json`、`TileStyle::from_raster_query`（原始 Q3 字符串，不含开头的 `?`）和 `TileStyle::from_raster_style(&RasterStyle)`（`RasterStyle` 从 `async_geotiff::style` 重新导出）。
- `TileStyle` 为不可变对象，不暴露可变字段；修改样式时需重新解析输入。`raster_style_json()` 返回规范化 JSON，`format()` 与 `tilesize()` 提供只读输出配置。
- Tile 和 Mosaic 为独立版本扩展：在 `extensions` 中声明精确的 Schema URL，并将参数写在 `raster:tile` 或 `raster:mosaic` 中。可使用 `raster_style::encode_query` 将已校验的 SDK 文档编码为 Q3。

### HTTP Q3

单波段伪彩色：

```text
/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=pseudocolor&bidx=1&method=linear&rescale=0,3000&colormap_name=viridis
```

RGB 将同一组拉伸范围广播到三个输出通道：

```text
version=3.0&type=rgb&bidx=1&bidx=2&bidx=3&method=linear&rescale=0,3000
```

- `dataset`、`mode` 和 `_v` 属于示例服务上下文，不属于样式文档；TMS 与瓦片坐标保留在路径中。
- 向 `from_raster_query` 传入原始查询片段，不要预先 URL 解码：`+` 编码为 `%2B`，空格编码为 `%20`。在 Q3 中，`extensions` 为百分号编码的 JSON URL 数组，`extension_fields` 为百分号编码的 JSON 扩展对象。
- 默认输出格式为 PNG。无损 WebP 需启用 `webp` feature，声明 Tile 1.0.0 扩展并设置 `raster:tile: {format: "webp", lossless: true}`，且使用 `.webp` 路径（路径后缀与样式格式必须一致）。

## 渲染、拉伸与重采样 {#stretch}

- **渲染器：** `gray`、`rgb`、`pseudocolor`、`categorized`、`single_color`。
- **拉伸方法：** 支持全部 7 种方法：`none`、`linear`、`minmax`、`percentile`、`stddev`、`histogram_equalization`、`curve`。
  - `method=none`（或省略）在显示路径上固定映射到 `[0, 255]`，不触发统计计算。
  - `method=linear` 必须提供 `rescale`（RGB 支持一组广播范围或三组逐通道范围）。
  - `range_policy=clamp|transparent` 作用于显示路径，在颜色映射前判断越界。
- **色带与颜色控制：**
  - 命名色带使用固定依赖 `colorous` 的 256 项表：`viridis`、`magma`、`inferno`、`plasma`、`cividis`、`turbo`、`greys`。
  - 原生 `colormap` 对象按精确数据值匹配；区间数组采用半开区间 `[lo, hi)`（末区间同样不含上界）。使用显式拉伸或 Gamma 时，`pseudocolor` 按 0–255 索引查表；`categorized` 始终按精确数据值匹配。
  - `gray` 支持 `renderer_invert`；`single_color` 接受有效的 0 值和负值。
  - `opacity` 乘以输出 Alpha；量化后 Alpha 为 0 时输出透明黑色。
- **重采样：**
  - 数值路径支持 `nearest`、`bilinear`、`cubic`、`cubic_spline`、`lanczos` 和 `average`，各依赖波段独立重采样并传播有效性掩膜。
  - `categorized` 仅支持显式精确值表与 `nearest`，始终读取原始分辨率层（概览层无法保证类别不变）。
  - `cubic_spline` 在整数像素中心也会平滑，因此瓦片网格与源网格完全对齐时仍会执行该核。`cubic`、`cubic_spline` 和 `lanczos` 在接近数值上限的有限 `f64` 常量上避免中间溢出；非有限样本保持无效。
  - 源 Alpha 波段会在读取像元前直接报错。

## 统计拉伸网格 {#statistical-grid}

统计与曲线方法的 Q3 参数示例：

```text
method=percentile&percentiles=2,98
method=stddev&stddev=2
method=histogram_equalization
method=curve&curves=[[[0,0],[128,0.5],[255,1]]]
```

- 百分位对排序样本做线性插值；标准差使用总体标准差；直方图均衡使用经验 CDF（无分桶近似）。
- 曲线控制点格式为 `[数据值, 归一化输出]`（一条广播曲线或三条 RGB 曲线；Q3 URL 中需对 JSON 做百分号编码）。
- **绑定网格：** `Tiler` 与 `MosaicTiler` 在完整数据源足迹（或固定镶嵌的联合足迹）上绑定固定的 **1024 × 1024 EPSG:4326 网格**。网格北向上、经纬度像元中心等距，并继承各源的覆盖与有效性掩膜。概览层按各源完整范围和固定网格尺寸选择，与瓦片缩放级别无关，并执行相同的重采样、NoData、表达式、元组有效性与镶嵌阶段。统计绝不取自单张请求瓦片或未经验证的嵌入式 GDAL 汇总值。
- **采样与边界：** 省略 `statistics` 时默认采用 dataset/mosaic 范围、`sample` 精度及最多 1,000,000 个行优先等距采样位。`statistics={"scope":"dataset","accuracy":"exact"}` 遍历该绑定网格的全部像元（而非源数据原生分辨率的全部像元）。无效样本直接丢弃不补采；空统计输出透明；常量范围映射到 `0.5`。
- **缓存与预算：** 解析后的统计计划跨瓦片共享，按 reader 实例/顺序与完整规范化样式缓存（最多保留 2 个计划以限制 CDF 内存）。概览读取与 median 缓冲均受现有 CPU 与内存预算约束，超限时报错。
- **镶嵌与底层限制：** `quadkey_zoom=0` 的 MosaicJSON 提供固定完整集合用于统计；分区 MosaicJSON 的统计拉伸直接报错（摊平索引会丢失覆盖掩膜与分区绘制顺序）。自定义 `MosaicSource` 需在 `statistics_assets()` 返回与瓦片选择语义一致的完整集合。底层 `render(ImageData, ...)` 对统计方法要求调用方传入已解析计划，应通过 `Tiler` 或 `MosaicTiler` 绑定。

## 表达式与颜色公式 {#expressions}

### 波段计算表达式

支持十进制字面量、括号、一元负号、`+ - * /` 和从 1 开始的 `bN` 波段引用。RGB 用 `;` 分隔三个通道表达式。

```text
version=3.0&type=gray&expression=(b5-b4)%2F(b5%2Bb4)&method=linear&rescale=-1,1
```

- `expression` 与 `bidx` 互斥；表达式可与受支持的 Gamma 操作组合。
- 使用前需核对资产元数据中的波段定义（上述 NDVI 示例假设波段 5 为近红外、波段 4 为红光）。
- 无效输入、除零和非有限结果输出透明像元。
- 表达式输入大小受 SDK 与算术解析器共同限制。

### 颜色公式 {#color-formulas}

`effects.color_formula` 支持按数组顺序执行的 Gamma 操作：

```text
version=3.0&type=gray&bidx=1&color_formula=gamma%20rgb%202
```

## Mosaic 扩展 {#mosaic}

启用默认 `mosaic` feature 后，在 `extensions` 中声明官方 Mosaic 1.0.0 Schema URL 并添加 `raster:mosaic`：

```json
"raster:mosaic": {"pixel_selection": "highest", "stage": "after_channels", "rank_channel": 1}
```

- 五种选择方法（`first`、`highest`、`lowest`、`mean`、`median`）均支持 `before_channels` 与 `after_channels`。
- 调用 `mosaic.tile(coord, &style).await?`（或使用 `tile_with_options(coord, &style, &options)` 传入取消与超时控制）。
- `rank_channel` 从 1 开始，仅用于 `highest` 和 `lowest`：`before_channels` 索引按源波段号升序去重后的依赖表；`after_channels` 索引输出通道顺序。
- 只有来自同一数据源的完整有效元组才参与合并（不会跨源拼接通道）。Gamma、色表和 opacity 在合并后执行一次。源 Alpha 波段限制仍然适用。
- 资产列表保留在样式之外（由 MosaicJSON、STAC 或自定义 `MosaicSource` 提供）；详见[镶嵌指南](/zh/docs/guides/mosaics/)。

## 不支持的能力 {#unsupported}

包含以下任一项的请求会在执行前报错：

- 外部统计快照（`statistics.ref`）、`viewport` 统计范围、分区 MosaicJSON 统计拉伸、未绑定集合的动态 STAC 统计拉伸。
- 非 `none` 的元数据 calibration、`index`、连续 `color_mapping`、源调色板。
- `mode` 重采样、地形渲染、源 Alpha 波段、表达式中的函数/条件运算/科学计数法。
- 非 Gamma 颜色公式操作、第三方扩展、JPEG 和有损 WebP。

## 迁移对照 {#migration}

已移除的旧 API：`from_query`、`from_pairs`、`ValidatedTileStyle`、`compile_validated`、可变 `TileStyle` 字段、`Stretch`、`ColourDefinition`、`Colour`、`lut_from_stops` 以及独立的 mosaic selection 参数。`TileStyle::default()` 为灰度波段 1、固定 `[0, 255]` 映射。HTTP 请求必须提供 `version=3.0&type=...`，所有内置查看器仅生成 Q3。

| 旧版输入 | Raster Style 3.0 输入 |
| --- | --- |
| `bidx=1&colormap_name=viridis&rescale=0,3000` | 增加 `version=3.0&type=pseudocolor&method=linear` |
| RGB 三组相同 `rescale` | 改为一组广播 `rescale`，并显式指定 `type=rgb` 与三个 `bidx` |
| 省略拉伸（非 U8 自动 `stddev`） | 固定映射 `[0, 255]`；需要拉伸时显式指定 |
| `colormap` 中的连续 stops 数组 | 不可直接复用：原生数组为区间表（`color_mapping` 暂未实现） |
| `stretch=percent&pc=2,98` | `method=percentile&percentiles=2,98` |
