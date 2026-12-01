---
title: 运行限制与源一致性
description: 工作内存预算、请求准入、超时取消、镶嵌排序与固定对象快照契约。
weight: 40
---

`async-geotiff` 0.13 的资源上限、取消语义、镶嵌排序规则与对象快照一致性契约。

## 工作内存 {#memory}

- **全局与注入预算：** 默认 reader、tiler 与 mosaic 池共享 `WorkBudget::global()`（**512 MiB**）。通过 `WorkBudget::new(bytes)` 创建独立预算，并经由 `ReaderConfig::work_budget`、`Tiler::with_work_budget` 和 `MosaicTiler::builder(...).work_budget(...)` 注入同一实例。通过 `used_bytes()`、`peak_bytes()`、`limit_bytes()` 查询计账。
- **重试与失败语义：** 底层预留失败立即返回 `AgError::ResourceLimit`。公开 tile、warp 与 mosaic 入口会释放失败一轮的预留，等待独占准入并在原 deadline 内重试一次。直接调用 `CogReader` 保持 fail-fast；单个请求本身超出预算时直接失败。
- **预留生命周期：** 克隆的预留会保持到最后一个持有者释放，包括调用方取消后仍在执行的阻塞任务以及受管响应缓冲区的整个生命周期。
- **计账范围：** `WorkBudget` 限制的是在途活跃工作内存，而非操作系统 RSS。常驻解码缓存（`BlockCacheConfig::max_bytes`）、调用方持有的已完成图像、分配器开销与 TLS/运行时状态单独计账。
- **内置解码器校验：** 默认解码器对未压缩、Deflate/OldDeflate、LZW、ZSTD 和 JPEG 块按声明的块形状校验输出大小（含类型/平面字节计算与 JPEG MCU 填充）；调用方自定义编解码器不在覆盖范围内。
- **后台预取：** 以非阻塞方式尝试获取预算，前台任务占用预算时直接跳过。

单次操作的 `ReaderConfig::default()` 限制（超限、非法元数据或算术溢出在抓取/分配前失败）：

| Reader 配置项 | 默认值 |
| --- | ---: |
| 源窗口像素数 | 16 × 1024 × 1024 |
| 窗口字节 / 压缩抓取批次 | 256 MiB |
| 每窗口块数 | 4096 |
| 单块声明解码字节 | 64 MiB |
| 打开时累计元数据字节 | 8 MiB |
| IFD 数量 | 256 |
| 每 IFD 条目数 | 4096 |
| 并发前台窗口数 | 8 |

## 请求准入与取消 {#requests}

- **请求准入（`RequestLimiter`）：** 默认共享限流器准入 **64** 个并发公开瓦片请求，超出立即返回 `AgError::Overloaded`。可通过 `Tiler::with_request_limiter` 与 `MosaicTilerBuilder::request_limiter` 共享自定义实例；镶嵌内部子资产读取不重复占用准入名额。
- **超时与取消：** 默认超时 **30 秒**（含 I/O 与 permit 等待），可通过 `TilerConfig` / `MosaicConfig` 的 `max_in_flight_requests` 与 `request_timeout` 配置。`tile_with_options` 与单源 `warp_tile_with_options` 接受包含单次超时与可克隆 `RequestCancellation` 的 `RequestOptions`：
  - 调用 `cancel()` 返回 `AgError::Cancelled`。
  - 超时返回 `AgError::DeadlineExceeded`。在截止时间到达或之后观察到的结果统一返回 `DeadlineExceeded`（即使底层结果或传输错误已就绪）；截止时间之前发生的传输错误保留原始错误。
  - 取消为协作式：中止后续管线阶段并丢弃未完成 I/O，但不会抢占正在执行的 CPU 指令或远端服务处理。已在执行的阻塞任务会保留准入名额与内存计账直至结束。
  - HTTP 客户端与 TLS 初始化在独立有界限流下脱离异步工作线程执行。
- **请求外打开 reader：** 直接打开 `CogReader` 不受瓦片超时约束；如需计入总超时，由调用方在外层包裹 timeout。
- **示例服务传递：** `ASYNC_GEOTIFF_MAX_IN_FLIGHT_REQUESTS` 与 `ASYNC_GEOTIFF_REQUEST_TIMEOUT_MS` 会透传到默认 COG、懒加载本地数据集、MosaicJSON 和 STAC 入口（包含数据集查找/打开），直接替换 64 请求与 30 秒默认值。传输层连接/读取超时保持独立。`ASYNC_GEOTIFF_PREFETCH_RING` 仅对单 COG reader 生效（镶嵌资产 reader 默认不预取）。
- **错误脱敏：** HTTP 镶嵌资产错误标签会移除 URL 中的 userinfo、查询字符串与 fragment（包括被访问策略拦截时）；对象存储 key 保留原语义。

## Mosaic 顺序与波段 {#mosaic}

- **资产顺序：** MosaicJSON 去重保留首次出现的绘制顺序；前缀查找按 quadkey 字典序遍历，同时保留各键内部列表顺序。
- **选择与元组：** `raster:mosaic` 指定 `pixel_selection`、`stage` 与从 1 开始的 `rank_channel`（仅 `Highest`/`Lowest`）。`before_channels` 使用按波段号升序去重的源依赖表；`after_channels` 使用计算后的输出通道。仅完整有效元组参与合并，`Highest`/`Lowest` 保留获胜资产的完整元组并按资产顺序打破并列。
- **独立重投影与输出：** 各依赖波段独立重投影，避免无关波段的 NoData 影响插值。Gamma、色表和透明度在归并后执行一次。仅支持 `none` 校准（已移除旧 `unscale` 参数）。`Tiler::warp_tile` 返回紧凑依赖波段（或在 `after_channels` 下返回计算通道），不再返回全部源波段。

## 对象快照 {#snapshots}

- **受管打开（`open_http`、`open_object_store`）：** 默认采用 `SnapshotPolicy::RequireValidator`，要求后端提供强 ETag 或不可变对象版本。条件读取与缓存键将元数据与像素固定到同一快照（本地 `LocalFileSystem` 受管打开同样提供 validator）；源变更时返回错误以避免混合版本瓦片，支持版本化的存储可继续返回固定旧版本。
- **不透明 reader（`.open(reader)`）：** `ObjectReader` 不暴露条件读取能力，调用 `.open(reader)` 时必须显式设置 `.snapshot_policy(SnapshotPolicy::AssumeImmutable)`。这属于调用方不可变承诺而非库验证的一致性；优先使用受管打开。
- **后端契约：** 一致性依赖后端提供真实 validator 与原子写入，无法检测复用旧 validator 修改字节的服务器或非原子原地文件写入。
- **刷新与失效：** 不提供自动刷新。直接 reader 需重新打开以获取新 validator；镶嵌可调用 `invalidate_source(key, source_id)` 或使用新的源版本标识触发重开。已持有的 reader `Arc` 保持原快照（旧版本不可获取时未缓存读取报错）；新缓存键包含 validator 与文件大小，避免复用过期解码块。
