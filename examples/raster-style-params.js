function applyRasterStyleParams(params, controls, datasetBandCount, {extensions = [], fields = {}} = {}) {
  params.set("version", "3.0");
  const expression = params.get("expression");
  if (!expression && !params.has("bidx")) {
    const bands = controls.colormap.value || datasetBandCount < 3 ? [1] : [1, 2, 3];
    for (const band of bands) params.append("bidx", String(band));
  }
  const count = expression ? expression.split(";").length : params.getAll("bidx").length;
  params.set("type", count === 3 ? "rgb" : (controls.colormap.value ? "pseudocolor" : "gray"));
  if (count === 3) params.delete("colormap_name");
  params.set("method", controls.stretch.value);
  params.set("opacity", controls.opacity.value);
  if (count === 1 && params.getAll("rescale").length > 1) {
    const first = params.get("rescale");
    params.delete("rescale");
    params.append("rescale", first);
  }
  const tile = {format: controls.format.value || "png"};
  if (tile.format === "webp") tile.lossless = true;
  tile.tilesize = Number(controls.tilesize.value || "256");
  params.set("extensions", JSON.stringify([
    ...extensions,
    "https://mapseekai.github.io/raster-style/extensions/raster/tile/v1.0.0/schema.json"
  ]));
  params.set("extension_fields", JSON.stringify({...fields, "raster:tile": tile}));
  params.sort();
  return params;
}
