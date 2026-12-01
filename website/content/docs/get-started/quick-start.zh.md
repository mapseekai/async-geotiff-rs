---
title: 快速上手
description: 启动示例瓦片服务，验证远程或本地 COG 的渲染输出。
weight: 20
---

在源码仓库中运行内置 Axum 示例服务，验证远程或本地 COG 的瓦片响应和查看器渲染效果。

## 克隆并运行 {#run}

```bash
git clone https://github.com/mapseekai/async-geotiff-rs.git
cd async-geotiff-rs
COG_URL='https://raw.githubusercontent.com/cogeotiff/rio-tiler/0b08b7f35a8b639cee2f35a0cb565034f7b55bfd/tests/fixtures/cog.tif'
cargo run --release --example serve -- "$COG_URL"
```

上述固定版本的 `rio-tiler` 测试文件约 800 KiB，支持 HTTP Range 请求，用于首次运行验证。服务默认监听 `127.0.0.1:8080`，启动后在终端打印查看器与瓦片 URL。

打开内置查看器（自动居中到数据集范围）：

- <http://127.0.0.1:8080/maplibre>
- <http://127.0.0.1:8080/openlayers>
- <http://127.0.0.1:8080/leaflet>

直接请求 0 级瓦片：

```bash
curl --fail --output tile.png \
  'http://127.0.0.1:8080/tiles/WebMercatorQuad/0/0/0.png?version=3.0&type=gray&bidx=1'
```

预期结果：

- **范围内瓦片：** 返回 HTTP `200`，并在当前目录生成 `tile.png`。
- **范围外瓦片：** 坐标合法但完全落在源数据范围之外时返回 HTTP `204 No Content`，不会生成空白 PNG。此时可通过查看器在自动计算的数据集中心与缩放级别查看有效瓦片。

## 浏览本地文件 {#local-files}

不传 URL 参数时，服务扫描 `data/*.tif` 和 `data/*.tiff`，并在查看器中提供数据集切换器：

```bash
mkdir -p data
cp /path/to/example.tif data/
cargo run --release --example serve
```

## 可选输出格式 {#formats}

PNG 始终可用。启用无损 WebP 需在编译时开启 `webp` feature：

```bash
cargo run --release --features webp --example serve -- \
  https://example.com/cog.tif
```

`GET /formats` 仅返回当前二进制实际编译进来的编码器。
