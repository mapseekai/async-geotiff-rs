---
title: 版本发布与 crates.io
description: async-geotiff 的打包范围、发布前验证命令、发布流程以及 0.12 到 0.13 升级要点。
weight: 40
---

`async-geotiff`（Rust 导入名 `async_geotiff`）的 `.crate` 打包范围、发布前验证命令、crates.io 发布流程与版本升级要点。

## 打包范围 {#contents}

`Cargo.toml` 通过显式 `include` 列表控制 `.crate` 归档内容：

- **包含：** 库源码（`src/`）、示例与 HTML 查看器（`examples/`）、集成测试与合成夹具（`tests/`）、重采样微基准（`benches/resampler_bench.rs`）、Cargo 清单、README、`CHANGELOG.md` 与 `LICENSE-MIT`。测试与夹具一同打包，因为测试和示例会直接嵌入夹具字节。
- **排除：** `website/`、`scripts/`、代理说明文件、本地影像（`data/`）与构建产物（`target/`）。

## 发布前验证 {#verify}

打标签前完成以下步骤：

1. 更新 `Cargo.toml`、`Cargo.lock`、`CHANGELOG.md` 以及中英文文档站页面。
2. 运行五组 Cargo feature 测试矩阵（含全目标与文档测试）、查看器测试以及严格模式 Hugo 构建。
3. 检查并演练注册表归档：

```sh
cargo +stable package --list --locked
cargo +stable publish --dry-run --locked
```

`.crate` 归档生成在 `target/package/`。提交前本地预览可附加 `--allow-dirty`，正式发布时必须省略。`docs.rs` 构建关闭默认 features（避免依赖系统 `libproj`），同时为 mosaic、STAC 和编码器生成文档；应用侧依赖仍默认启用标准 features。

## 发布流程 {#publish}

提交发布变更并推送与版本号一致的标签：

```sh
git tag v0.13.0
git push origin main v0.13.0
```

- **GitHub Release 与文档部署：** `Release` workflow 会核对标签与 `Cargo.toml` 版本号、安装原生依赖、运行测试、生成 `.crate` 归档并附加到 GitHub Release，随后触发 Cloudflare Pages 部署该精确提交的文档。仅推送标签不会上传到 crates.io。
- **crates.io 发布（CLI）：** 使用已验证邮箱的 crates.io 账号及具备发布权限的 token：

```sh
cargo login
cargo +stable publish --locked
```

- **crates.io 发布（GitHub Actions）：** 配置仓库 secret `CARGO_REGISTRY_TOKEN`，在对应版本标签上手动触发 `Release` workflow 并勾选 `publish_to_crates_io`。严禁将 token 写入命令行参数、日志或提交文件。

已发布版本不可覆盖，上传前需确认归档内容与版本号。详见 [Cargo 发布指南](https://doc.rust-lang.org/cargo/reference/publishing.html)。

## 从 0.12 升级到 0.13 {#migration}

- **Raster Style：** 维持 `raster-style = "=0.4.0"`（协议 3.0 / Q3）。
- **STAC 自定义 HTTP 客户端：** 将 `StacSource::with_http_client`（现返回错误）替换为 `StacSource::with_http_client_builder`，传入未构建的 `reqwest` 0.11 `ClientBuilder`；重定向与请求头规则见[镶嵌与 STAC](/zh/docs/guides/mosaics/)。
- **0.13.0 核心修复：** 独立掩膜瓦片网格、极区地理范围、Alpha 点查询、精确对齐网格的 `cubic_spline` 重采样、极端有限 `f64` 重采样、`Histogram::quantile` 溢出处理以及示例服务超时与准入配置透传。
