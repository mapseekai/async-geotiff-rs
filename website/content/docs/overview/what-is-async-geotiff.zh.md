---
title: 什么是 async-geotiff？
description: async-geotiff 的支持范围、核心能力与职责边界。
weight: 10
---

`async-geotiff` 是纯 Rust 栅格库，用于异步读取云优化 GeoTIFF（COG）并渲染 XYZ 地图瓦片。它只拉取与目标瓦片相交的字节范围，解码原生 TIFF 块，按需重投影，应用 Raster Style 3.0 样式，最后编码为图像字节。

## 支持范围 {#capabilities}

- 通过 HTTPS 或调用方配置的 `object_store` 后端异步读取 COG。
- 跨 reader 共享、按字节限制容量的原生解码块缓存。
- `WebMercatorQuad`（EPSG:3857）和 `WorldCRS84Quad`（EPSG:4326）瓦片网格。
- 源 COG 像素类型：U8、U16、I16、U32、I32、F32、F64。
- 重采样核：nearest、bilinear、cubic、cubic-spline、Lanczos、average。
- Raster Style 3.0 渲染：拉伸、色带、RGB 合成、颜色公式与算术波段计算。
- 默认输出 PNG；启用 `webp` feature 后支持无损 WebP。
- 基于 MosaicJSON、STAC 或自定义资产源的多资产镶嵌。

## 职责边界 {#boundaries}

- **不依赖 GDAL 运行时：** TIFF I/O 由 `async-tiff` 和 `object_store` 完成。默认 `proj` feature 仅对无内置转换路径的坐标系对调用系统 `libproj`。
- **库不包含 Web 框架：** Axum HTTP 服务与 MapLibre、OpenLayers、Leaflet 查看器均位于 `examples/`。业务代码可直接调用 `CogReader`、`Tiler` 或 `MosaicTiler`。
- **不管理存储凭据：** 访问 S3、GCS、MinIO 等对象存储时，由调用方先配置好 `object_store` 认证实例再传入库中。
- **不绑定可观测性后端：** 库只输出 `tracing` span 并暴露 `BlockCache::stats()`，由宿主应用接入 OpenTelemetry、Prometheus 或日志系统。

> [!NOTE]
> 完全位于数据集或投影有效范围之外的瓦片返回 `Ok(None)`；示例服务将其映射为 `204 No Content`。
