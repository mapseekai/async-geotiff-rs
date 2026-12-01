---
title: 生产运行
description: 生产环境下配置共享缓存、CPU 并发边界、访问模式、可观测性与远程资产安全。
weight: 30
---

说明在生产服务中运行 `async-geotiff` 时的内存预算、CPU 并发边界、存储访问调优、可观测性接入与远程访问安全边界。

## 共享缓存与内存边界 {#cache}

`BlockCache` 默认分配 **512 MiB** 用于驻留解码块。多 reader 服务应克隆同一个 `BlockCache` 句柄供所有单 COG reader 与镶嵌共用，并为每个逻辑 COG 分配稳定且唯一的 `source_id` 以防缓存键冲突。

常驻缓存与在途工作内存分开计账：

- **常驻解码块（`BlockCache`）：** 由 `BlockCacheConfig::max_bytes` 限制（默认 512 MiB），不等于进程总 RSS。
- **在途活跃工作（`WorkBudget`）：** 默认瓦片入口共享 **512 MiB** 的 `WorkBudget` 与 64 请求的 `RequestLimiter`（均支持外部注入），覆盖在途压缩字节、解码/重投影缓冲区与受管响应缓冲。
- **单 COG 与镶嵌内存差异：** 单 COG 仅占用源读取窗口与目标瓦片缓冲；镶嵌额外占用 reader 池元数据与归并器状态，其中 `Median` 会保留全部参与图像直到归并完成（保留上限 256 MiB，同时受 `WorkBudget` 约束）。
- **进程 RSS：** 调用方保留的已完成图像、分配器开销与 TLS/运行时状态不计入库内预算。请用代表性负载压测确定容器内存；默认值、有界重试、取消与源快照契约见[运行限制与源一致性](/zh/docs/guides/runtime-limits/)。

定期轮询 `BlockCache::stats()`（`hits`、`misses`、`decoded`、`fetched`、`entries`、`resident_bytes`），计算命中率、fetch/decode 放大比与缓存压力（`resident_bytes / max_bytes`）。

## CPU 并发边界 {#cpu}

解码、拼接、重投影、镶嵌归并、渲染与编码在 `CpuLimiter` 保护下的 `spawn_blocking` 中执行。默认值取主机可用并行度，并将 0 修正为 1 个 permit。

- **单 COG（`CogReader` 与 `Tiler`）：** 在非镶嵌 reader 与 tiler 之间共享调用方创建的 `CpuLimiter`。`Tiler::new` 自动继承其 reader 的限流器：

```rust
use std::sync::Arc;

use async_geotiff::CpuLimiter;
use async_geotiff::io::CogReader;
use async_geotiff::tiler::Tiler;

let cpu = CpuLimiter::new(8);
let reader = Arc::new(
    CogReader::builder()
        .source_id("scene-a")
        .cpu_limiter(cpu.clone())
        .open_http("https://example.com/a.tif")
        .await?,
);
let tiler = Tiler::new(reader);
```

- **镶嵌（`MosaicTiler`）：** 内部在资产读取与最终渲染之间共享一个独立的限流器，目前不提供注入外部 `CpuLimiter` 的 builder 接口。因此单 COG 与镶嵌混合流量无法共用同一个进程级数值型 CPU 上限，需在库外通过请求并发数做粗粒度背压。
- **示例服务说明：** 命令行默认 COG 的解码与渲染各自使用独立限流器；懒加载本地数据集共享一个容量为 `max(ASYNC_GEOTIFF_MAX_DECODE_TASKS, ASYNC_GEOTIFF_MAX_TILE_TASKS)` 的 `AppState` 限流器；`MosaicTiler` 使用独立内部限流器。这两个环境变量属于组件级调优，不是全局 CPU 上限。
- **调优原则：** 不要在缺乏测量数据时预先压低并发上限；先观察 P95 延迟与 CPU 争用，过小的限流值会给每次请求引入排队延迟。

## 访问模式调优 {#access-patterns}

- 多数据集服务或大范围平移/缩放场景可将 `BlockCache` 调高至 1024 MiB。
- 读取延迟敏感时优先使用 ZSTD 压缩 COG 而非 DEFLATE。
- 示例服务默认预取一圈相邻块（`ASYNC_GEOTIFF_PREFETCH_RING=1`）；不希望增加额外对象存储 GET 时设为 `0`。
- 面对不可信或低缩放级别索引时保持 `MosaicConfig::max_assets_per_tile` 有界。

## 可观测性 {#observability}

- **链路追踪：** `Tiler::tile` 与 `CogReader::read_window` 发出 `tracing` span。需要 OTLP 导出时在宿主应用中挂载 `tracing-opentelemetry` layer（库不依赖 OpenTelemetry）。
- **指标采集：** 在 HTTP 或应用边界统计请求量、延迟分位数、错误率与 `Ok(None)` 比例；另行轮询 `BlockCache::stats()`。

## 远程访问安全 {#security}

- 处理不可信 MosaicJSON 或 STAC 输入时，为 `MosaicTiler` 配置 `HttpAccessPolicy::strict()`。
- 存储凭据配置在 `object_store` 实例上，不要写入资产标识。
- 避免在库外的应用中间件日志中打印原始预签名 URL。
