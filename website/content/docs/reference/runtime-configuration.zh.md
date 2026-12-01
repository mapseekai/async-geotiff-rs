---
title: 示例服务配置
description: 内置 Axum 示例服务（examples/serve.rs）接受的环境变量与运行行为。
weight: 30
---

`cargo run --example serve` 支持的环境变量。这些配置仅作用于示例服务，不是库级全局配置。无效数值会在启动时直接报错，不会被静默修正。

| 变量 | 默认值 | 含义 |
| --- | --- | --- |
| `ASYNC_GEOTIFF_BIND` | `127.0.0.1:8080` | HTTP 服务监听地址。 |
| `ASYNC_GEOTIFF_BLOCK_CACHE_MB` | `512` | 共享解码块缓存容量，单位 MiB（正整数）。 |
| `ASYNC_GEOTIFF_MAX_DECODE_TASKS` | 可用并行度 | 最大并发解码/拼接 CPU 任务数（正整数）。 |
| `ASYNC_GEOTIFF_MAX_TILE_TASKS` | 可用并行度 | 最大并发重投影/渲染 CPU 任务数（正整数）。 |
| `ASYNC_GEOTIFF_MAX_IN_FLIGHT_REQUESTS` | `64` | 共享瓦片请求准入上限（正整数）。 |
| `ASYNC_GEOTIFF_REQUEST_TIMEOUT_MS` | `30000` | 含数据集查找/打开的瓦片请求超时，单位毫秒（正整数）。 |
| `ASYNC_GEOTIFF_PREFETCH_RING` | `1` | 单 COG reader 的原生块预取圈数（`0` 为关闭）。 |
| `ASYNC_GEOTIFF_SLOW_TILE_MS` | 未设置 | 超过该正整数毫秒阈值时输出慢瓦片警告。 |
| `ASYNC_GEOTIFF_MOSAIC` | 未设置 | 启动时加载的 MosaicJSON 文件路径。 |
| `ASYNC_GEOTIFF_STAC_URL` | 未设置 | 固定 STAC API URL（需启用 `stac` feature 并配合后两个变量）。 |
| `ASYNC_GEOTIFF_STAC_COLLECTION` | 未设置 | 固定 STAC 集合 ID。 |
| `ASYNC_GEOTIFF_STAC_ASSET_KEY` | 未设置 | 固定 STAC COG 资产键。 |
| `ASYNC_GEOTIFF_TOKIO_CONSOLE` | 关闭 | 启用 `tokio-console` feature 编译时，设为 `1`/`true`/`yes`/`on` 开启 Tokio Console。 |
| `RUST_LOG` | `async_geotiff=debug,warn` | 示例服务的标准 tracing 日志过滤器。 |

## 行为说明 {#behavior}

- **Mosaic 与 STAC 互斥：** `ASYNC_GEOTIFF_MOSAIC` 与三个 `ASYNC_GEOTIFF_STAC_*` 变量互斥；三个 STAC 变量必须同时提供。示例服务不通过环境变量暴露 `MosaicConfig` 字段（如 `max_assets_per_tile`）。
- **CPU 限流器：** `ASYNC_GEOTIFF_MAX_DECODE_TASKS` 与 `ASYNC_GEOTIFF_MAX_TILE_TASKS` 属于组件级调优，不是单一进程级上限：命令行默认 COG 使用独立的解码与瓦片限流器；懒加载 `?dataset=` 共享一个容量为两者较大值的限流器；`MosaicTiler` 使用独立内部限流器。
- **准入、超时与状态码：** `ASYNC_GEOTIFF_MAX_IN_FLIGHT_REQUESTS` 与 `ASYNC_GEOTIFF_REQUEST_TIMEOUT_MS` 同时作用于默认 COG、懒加载 `?dataset=`、MosaicJSON 与 STAC 路径（直接替换库默认的 64 请求 / 30 秒上限）。超载、取消和超时错误（包括经过镶嵌打开与 TIFF 错误包装后）分别返回 `503`、`408` 和 `504`。截止时间优先级与协作式取消细则见[运行限制与源一致性](/zh/docs/guides/runtime-limits/)。
- **预取与脱敏：** `ASYNC_GEOTIFF_PREFETCH_RING` 仅对单 COG reader 生效（镶嵌资产 reader 保持零预取）。HTTP 镶嵌错误标签会移除 URL 中的 userinfo、查询字符串与 fragment；对象存储 key 保留原语义。

## 示例 {#example}

```bash
ASYNC_GEOTIFF_BIND=0.0.0.0:8080 \
ASYNC_GEOTIFF_BLOCK_CACHE_MB=1024 \
ASYNC_GEOTIFF_MAX_DECODE_TASKS=8 \
ASYNC_GEOTIFF_MAX_TILE_TASKS=8 \
ASYNC_GEOTIFF_PREFETCH_RING=0 \
ASYNC_GEOTIFF_SLOW_TILE_MS=500 \
RUST_LOG=async_geotiff=info \
  cargo run --release --example serve -- https://example.com/cog.tif
```
