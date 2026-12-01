---
title: 本地负载测量与基准
description: 无需外部服务，在本地复现有界延迟、取消、内存准入、峰值 RSS 与重采样微基准测量。
weight: 50
---

用于在 macOS 或 Linux 上本地复现有界延迟、取消、提前内存拒绝与峰值 RSS 的开发期脚本和基准工具，不依赖外部凭据或数据集，也不会在应用依赖本库时运行。

## 运行方式 {#run}

先单独编译发布版二进制，避免编译器内存计入 RSS：

```sh
cargo build --release --locked --example load_audit --features mosaic
python3 scripts/run_load_audit.py --samples 32 --concurrency 4 --output target/load-audit/results.json
```

- 脚本仅依赖 Python 标准库，默认输出到被 Git 忽略的 `target/load-audit/results.json`。
- 可使用 `--concurrency 1` 或 `8` 搭配不同 `--output` 路径对比并发表现。
- 保护边界：采样数限制为 **4–128**，并发数限制为 **1–16**，运行超过 **120 秒**自动终止子进程。
- 所有网络请求均指向进程内临时 loopback HTTP 服务；驱动直接调用库瓦片 API，不经过示例服务的 Axum 路由。

## 负载与指标 {#workload}

- **合成夹具：** 64 × 64 Deflate TIFF，含 32 × 32 概览层、3 波段、4 个基础块与 NoData 角落；loopback 服务对每次 GET 注入 **2 ms** 延迟，输出 64 × 64 PNG。
- **测试场景：**
  - **冷请求（Cold）：** 包含 reader/客户端创建与元数据读取。
  - **热请求（Warm）：** 复用已打开的 reader 与缓存解码块。
  - **镶嵌（Mosaic）：** 3 个独立 URL 提供相同夹具像素，使用 `Mean` 归并器。
- **记录指标：**
  - Nearest-rank P50/P95/P99 延迟（32 次采样时 P99 即最大值，不能视为稳定的生产尾延迟）。
  - 前后缓存计数、单次冷请求缓存快照、GET 次数、服务端准备的响应字节数（不代表已送达已取消客户端）、最大活跃服务端处理器数，以及跨场景累计的全局 `WorkBudget` 峰值。
  - 环境与资源元数据：UTC 时间、OS/架构、逻辑 CPU 数、Rust 版本、Git 提交与工作区状态、二进制与夹具 SHA256、构建 profile、子进程 user/system CPU 时间，以及基于 `wait4` `ru_maxrss` 的全程峰值 RSS（macOS 为字节，Linux 由 KiB 换算为字节）。

## 取消与内存用例 {#cases}

- **取消用例（100 ms 服务端延迟）：**
  - 覆盖任务 future 中止、显式 `RequestCancellation`（**20 ms**）和超时 deadline（**10 ms**）。
  - 显式取消与超时用例在准入上限为 **2** 时并发发起 **8 个请求**，记录全部拒绝与终止结果。
  - 单源 reader 预先打开以专注测量在途瓦片读取；冷镶嵌用例额外覆盖客户端与元数据初始化。
  - 在请求返回时及 **250 ms** 稳定窗口后分别采样已准入 permit 与工作预算字节；客户端取消后远端处理器仍可能继续完成。
- **内存准入用例：**
  - 在 **64 KiB** 工作预算下提交 **8 次** 1024 × 1024 渲染。
  - 断言全部返回 `ResourceLimit` 错误、像素 GET 数为 0、结束后残留工作字节为 0。

## 测量局限 {#limitations}

- 有界批次包含批次屏障，不代表开放到达率（open-loop）压测。
- `ru_maxrss` 是整个负载进程的全程峰值，既非单场景峰值，也非进程树总量。
- 取消计数不会追踪所有后台 TLS 初始化任务，也不证明正在运行的解码器会被操作系统抢占。
- 64 KiB 内存用例验证的是提前拒绝逻辑，而非满预算下的峰值内存。
- 单机合成基准不能证明生产容量、恶意编解码输入的内存上界或无限请求流表现；使用 `python3 tests/fixtures/generate.py` 重建的 Deflate 字节亦受本地 `zlib` 实现影响。

## 重采样微基准 {#resampler}

```sh
cargo bench --locked --bench resampler_bench
```

对比 6 组核场景：连续与跨步内存布局下的带/不带掩膜 Bilinear 采样，以及带/不带掩膜 Average 降采样。仅测量重采样核本身开销，不包含 HTTP 延迟或跨 CRS 管线吞吐。`criterion` 仅为开发依赖。
