---
title: 架构
description: 瓦片处理管线、核心组件职责与并发执行模型。
weight: 20
---

`async-geotiff` 将异步字节范围 I/O 与 CPU 密集型的解码、重投影、渲染和编码阶段分离。本文说明各公开组件在瓦片管线中的职责，以及内存与 CPU 预算的共享方式。

```mermaid
flowchart LR
    Client[HTTP 客户端或 Rust 调用方] --> Style[TileStyle]
    Client --> Tiler[Tiler]
    Tiler --> Grid[TileMatrixSet]
    Tiler --> Reader[CogReader]
    Reader --> Store[object_store / HTTP 范围读取]
    Reader <--> Cache[共享 BlockCache]
    Reader --> CPU[CpuLimiter + spawn_blocking]
    CPU --> Warp[重投影与重采样]
    Warp --> Render[拉伸 / 色带 / 合成]
    Style --> Render
    Render --> Encode[PNG / lossless WebP]
    Encode --> Result[Option&lt;Bytes&gt;]
    Mosaic[MosaicTiler] --> ReaderPool[ReaderPool]
    ReaderPool --> Reader
    Mosaic --> Render
```

## 主要组件 {#components}

| 组件 | 职责 |
| --- | --- |
| `CogReader` | 打开 COG，读取元数据与概览层，拉取并拼接原生块，执行窗口读取或点查询。 |
| `BlockCache` | 在单一字节预算下跨 reader 共享解码后的原生块，合并并发冷读取。 |
| `Tiler` | 计算目标瓦片范围、选择概览层、读取源窗口、按需重投影并编码输出。 |
| `TileStyle` | 校验 Raster Style 3.0 JSON/Q3 输入并生成渲染计划。 |
| `MosaicTiler` | 发现资产、通过 `ReaderPool` 复用 reader、逐资产重投影、归并重叠像元并统一渲染。 |
| `CpuLimiter` | 限制跨 reader 与 tiler 的 CPU 阻塞任务并发数。 |

## 瓦片数据流 {#tile-flow}

1. `TileCoord` 在受支持的 `TileMatrixSet` 中定位目标瓦片 `(z, x, y)`。
2. `Tiler` 计算目标地理范围，并与源数据集范围做相交判断。
3. 根据目标地面分辨率选择最接近的概览层级。
4. `CogReader` 复用 `BlockCache` 中的命中块，仅对缺失原生块发起范围请求。
5. 同 CRS 走仿射路径；跨 CRS 走反向重投影（EPSG:4326 <-> EPSG:3857 使用内置闭式公式，其他坐标系对需要 `proj` feature）。
6. 源 NoData 在插值前被掩蔽。渲染管线计算波段或表达式，依次应用拉伸、Gamma、颜色映射与透明度，最后编码为 PNG 或无损 WebP。暂不支持元数据 scale/offset 校准，遇到此类请求时直接报错。

## 并发模型 {#concurrency}

Tokio 负责异步元数据与字节范围 I/O；解码、拼接、重投影、镶嵌归并、渲染和编码在异步信号量保护下的 `spawn_blocking` 中执行。

- **共享缓存：** 在单 COG reader 与 `MosaicTiler`（经由 `ReaderPool`）之间共用同一个 `BlockCache`，使所有驻留解码块受单一字节预算约束。
- **CPU 限流：** 非镶嵌场景下的 `CogReader` 与 `Tiler` 可共享同一个 `CpuLimiter`。`MosaicTiler` 目前使用独立的内部限流器，无法与外部 `CpuLimiter` 共享 permit，因此单 COG 与镶嵌混合负载不会自动共用进程级 CPU 上限。
