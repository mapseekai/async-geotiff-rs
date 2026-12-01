---
title: 环境要求
description: Rust 工具链、系统 libproj 依赖以及可选文档站构建要求。
weight: 10
---

列出构建和运行 `async-geotiff` 库、示例服务及 Hugo 文档站所需的工具链与系统依赖。

## 库与示例 {#library}

- Rust >= 1.92（与 `Cargo.toml` 中的 `rust-version` 一致）。
- 系统 `libproj` 9.x（默认 `proj` feature 需要）。
- Git（从源码仓库构建时需要）。

安装 `libproj`：

```bash
# macOS
brew install proj

# Debian / Ubuntu
sudo apt install libproj-dev libsqlite3-dev libtiff-dev clang
```

其他平台可通过系统包管理器安装 `libproj`，或关闭默认 features 构建（仓库暂不提供 Windows 专用安装命令）。

仅需同 CRS 瓦片或内置 EPSG:4326 <-> EPSG:3857 路径时，可去掉原生 PROJ 依赖：

```bash
cargo build --no-default-features
```

## 文档站 {#documentation}

构建 `website/` 需要 Go >= 1.27 和 Hugo Extended >= 0.165.0（`hugo version` 输出必须包含 `extended`）：

```bash
go version
hugo version
```

Rust 库本身不依赖 Go 或 Hugo。
