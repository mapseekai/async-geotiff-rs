// Execute the actual inline viewers with delayed metadata and lightweight map stubs.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const {pathToFileURL} = require("node:url");
const vm = require("node:vm");

const examples = new URL("../../examples/", pathToFileURL(__filename));
const TILE_SCHEMA = "https://mapseekai.github.io/raster-style/extensions/raster/tile/v1.0.0/schema.json";
const MOSAIC_SCHEMA = "https://mapseekai.github.io/raster-style/extensions/raster/mosaic/v1.0.0/schema.json";

async function checkViewerScenario(viewer, {
  method = null,
  defaultStretch = "none",
  invalidFields = null,
  page = `http://test/${viewer}`,
  tileOrigin = "http://test"
} = {}) {
  const html = fs.readFileSync(new URL(`${viewer}.html`, examples), "utf8");
  const location = new URL(page);
  const query = new URLSearchParams("dataset=single.tif&version=3.0&type=rgb&bidx=1&bidx=2&bidx=3");
  for (const [name, value] of query) location.searchParams.append(name, value);
  location.searchParams.set("extensions", JSON.stringify([TILE_SCHEMA]));
  location.searchParams.set("extension_fields", invalidFields ?? JSON.stringify({"raster:tile":{format:"png",tilesize:64}}));
  if (method !== null) location.searchParams.set("method", method);
  const requests = [], pending = [], maps = [], elements = new Map(), permalinks = [];
  class Element {
    constructor(name = "", value = "") { this.name = name; this.value = value; this.options = []; this.events = {}; }
    addEventListener(name, fn) { (this.events[name] ??= []).push(fn); }
    requestSubmit() { for (const fn of this.events.submit ?? []) fn({preventDefault() {}}); }
    appendChild(option) { this.options.push(option); if (!this.value) this.value = option.value; }
    add(option) { this.appendChild(option); }
    set innerHTML(_) { this.options = []; this.value = ""; }
  }
  for (const match of html.matchAll(/<(input|select|form|button|label|small|div)[^>]*\bid="([^"]+)"[^>]*>/g)) {
    const tag = match[0], name = tag.match(/\bname="([^"]*)"/)?.[1] ?? match[2];
    const element = new Element(name, tag.match(/\bvalue="([^"]*)"/)?.[1] ?? "");
    if (match[1] === "select") {
      const body = html.slice(match.index + tag.length, html.indexOf("</select>", match.index));
      element.options = [...body.matchAll(/<option[^>]*value="([^"]*)"/g)].map(m => ({value:m[1]}));
      element.value = element.options[0]?.value ?? "";
    }
    elements.set(match[2], element);
  }
  const record = url => { if (url?.includes("/tiles/")) requests.push(url); };
  class FakeMap {
    constructor(options = {}) {
      this.options = options;
      this.events = {}; this.loaded = false; this.sources = {...options.style?.sources}; this.layers = {};
      for (const source of Object.values(this.sources)) for (const url of source.tiles ?? []) record(url);
      maps.push(this);
    }
    on(event, fn) { (this.events[event] ??= []).push(fn); }
    once(event, fn) { this.on(event, fn); }
    emitLoad() { this.loaded = true; for (const fn of this.events.load ?? []) fn(); }
    isStyleLoaded() { return this.loaded; }
    addSource(id, source) { this.sources[id] = source; for (const url of source.tiles ?? []) record(url); }
    addLayer(layer) { this.layers[layer.id] = layer; }
    getLayer(id) { return this.layers[id]; }
    getSource(id) { return this.sources[id]; }
    removeLayer(id) { delete this.layers[id]; }
    removeSource(id) { delete this.sources[id]; }
    getCenter() { return {lng:0,lat:0}; }
    getZoom() { return 2; }
    getSize() { return [256,256]; }
    getView() { return {fit() {}}; }
    fitBounds() {} addControl() {} setPaintProperty() {}
  }
  class Layer { setSource() {} setOpacity() {} }
  const context = {
    console, URLSearchParams, Number, Boolean,
    window:{location, history:{replaceState:(_, __, url) => permalinks.push(url)}},
    document:{getElementById:id => elements.get(id), createElement:() => new Element()},
    Option: function(label, value) { this.value = value; this.textContent = label; },
    fetch:url => new Promise(resolve => pending.push({url,resolve})),
    maplibregl:{Map:FakeMap,NavigationControl:class {},ScaleControl:class {},setMaxParallelImageRequests() {}},
    L:{map:() => new FakeMap(),tileLayer:url => { record(url); return {addTo(){return this;},bringToBack(){},setOpacity(){}}; }},
    ol:{source:{XYZ:class {constructor({url}) {record(url);}},OSM:class {}},layer:{Tile:Layer},Map:FakeMap,View:class {},proj:{transformExtent:b=>b}},
  };
  vm.createContext(context);
  const assets = new Set();
  const run = () => {
    for (const [, attributes, inline] of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/g)) {
      const src = attributes.match(/\bsrc="([^"]+)"/)?.[1];
      if (!src) {
        vm.runInContext(inline, context);
        continue;
      }
      const url = new URL(src, location);
      if (url.protocol !== "file:" && url.origin !== location.origin) continue;
      const file = url.protocol === "file:" ? url : new URL(`.${url.pathname}`, examples);
      vm.runInContext(fs.readFileSync(file, "utf8"), context, {filename: file.pathname});
      assets.add(url.href);
    }
  };
  if (invalidFields !== null) {
    assert.throws(run);
    const alert = elements.get("style-error");
    assert.equal(alert.hidden, false);
    assert.match(alert.textContent, /^Invalid extension_fields:/);
    assert.equal(requests.length, 0);
    return;
  }
  run();
  assert.ok(assets.has(new URL("raster-style-params.js", location).href));
  const flush = async () => { for (let i=0;i<10;i++) await Promise.resolve(); };
  const reply = (urlFragment, payload, bands) => {
    const call = pending.find(p => p.url.includes(urlFragment)); assert.ok(call, `${viewer}: missing ${urlFragment}`);
    pending.splice(pending.indexOf(call), 1);
    call.resolve({ok:true,json:async()=>payload,headers:{get:name=>name === "x-raster-bands" ? bands ?? null : name === "x-raster-default-stretch" ? defaultStretch : null}});
  };
  assert.equal(requests.length,0,`${viewer}: raster fetched during bootstrap`);
  maps.forEach(map=>map.emitLoad());
  reply("/formats",[{value:"png",label:"PNG"},{value:"webp",label:"WEBP"}]); await flush();
  assert.equal(requests.length,0,`${viewer}: format readiness started raster before dataset`);
  reply("/datasets",["single.tif"]); await flush();
  assert.equal(requests.length,0,`${viewer}: dataset list started raster before metadata`);
  reply("/bounds",[0,0,1,1],"1"); await flush();
  assert.ok(requests.length > 0,`${viewer}: raster never started`);
  for (const url of requests) {
    const tileUrl = new URL(url);
    assert.equal(tileUrl.origin, tileOrigin);
    const params = tileUrl.searchParams;
    assert.equal(params.get("dataset"),"single.tif");
    assert.deepEqual(params.getAll("bidx"),["1"],`${viewer}: expected explicit single-band selection`);
    assert.equal(params.get("version"),"3.0");
    assert.equal(params.get("type"),"gray");
    const extensions = JSON.parse(params.get("extensions"));
    assert.deepEqual(extensions, [TILE_SCHEMA]);
    const tile = JSON.parse(params.get("extension_fields"))["raster:tile"];
    assert.equal(tile.format, "png");
    assert.equal(tile.tilesize, 64);
    for (const legacy of ["format", "tilesize", "lossless", "pixel_selection", "stage", "rank_channel"]) assert.equal(params.has(legacy), false);
    assert.equal(params.get("method"),method ?? defaultStretch);
    assert.equal(params.has("stretch"),false);
  }
  if (location.protocol === "file:") {
    assert.deepEqual([...maps[0].options.center], [0, 0]);
    assert.equal(maps[0].options.zoom, 2);
    assert.deepEqual(permalinks, []);
  }
  // A user's None selection survives later metadata, including UInt16 defaults.
  vm.runInContext('controls.stretch.value = "none"', context);
  for (const change of elements.get("stretch").events.change ?? []) await change();
  const bounds = vm.runInContext("flyToDataset()", context);
  reply("/bounds", [0,0,1,1], "1"); await bounds;
  assert.equal(new URL(vm.runInContext("tileUrl()", context)).searchParams.get("method"), "none");
  if (viewer === "leaflet") {
    const fits = [];
    maps[0].fitBounds = value => fits.push(value);
    for (const fn of maps[0].events.zoomstart) fn();
    const previous = vm.runInContext("flyToDataset()", context);
    reply("/bounds", [0,0,1,1], "1"); await flush();
    assert.equal(fits.length, 0, "Leaflet must wait for the active zoom");
    elements.get("dataset").value = "latest.tif";
    const latest = vm.runInContext("flyToDataset()", context);
    reply("/bounds", [20,30,21,31], "1"); await flush();
    for (const fn of maps[0].events.zoomend) fn();
    await Promise.all([previous, latest]);
    assert.equal(JSON.stringify(fits), "[[[30,20],[31,21]]]", "only the latest dataset may reposition the map");
  }
  vm.runInContext('controls.expression.value = "b1+b1;b1;b1"; controls.stretch.value = "linear"; controls.rescale.value = "0,100;0,200;0,300"', context);
  let generated = vm.runInContext("tileUrl()", context);
  let params = new URL(generated).searchParams;
  assert.equal(params.get("type"), "rgb");
  assert.deepEqual(params.getAll("rescale"), ["0,100", "0,200", "0,300"]);
  assert.equal(params.get("expression"), "b1+b1;b1;b1");
  assert.ok(generated.includes("%2B"), `${viewer}: literal plus must be encoded`);
  assert.equal(params.has("bidx"), false);
  assert.equal(elements.has("style-protocol"), false);
  assert.equal(params.has("stretch"), false);
  assert.equal(params.has("pc"), false);
  for (const [method, key, value] of [["none",null,null],["linear","rescale","0,100"],["minmax",null,null],["percentile","percentiles","2,98"],["stddev","stddev","2"],["histogram_equalization",null,null],["curve","curves","[[[0,0],[128,0.5],[255,1]]]"]]) {
    vm.runInContext(`controls.stretch.value = ${JSON.stringify(method)}; syncStretchUi()`, context);
    const query = new URL(vm.runInContext("tileUrl()", context)).searchParams;
    assert.equal(query.get("method"),method);
    if (key) assert.equal(query.get(key),value);
    for (const other of ["rescale","percentiles","stddev","curves"]) {
      if (other !== key) assert.equal(query.has(other),false,`${viewer}: stale ${other} with ${method}`);
    }
  }
  vm.runInContext('controls.stretch.value = "linear"', context);
  vm.runInContext('controls.opacity.value = "0.4"', context);
  assert.equal(new URL(vm.runInContext("tileUrl()", context)).searchParams.get("opacity"), "0.4");
  elements.get("expression").value = "";
  elements.get("dataset").value = "a + 雪.tif";
  elements.get("bidx").value = "3, 1, 2";
  elements.get("colormap").value = "viridis";
  elements.get("format").value = "webp";
  const rgb = new URL(vm.runInContext("tileUrl()", context));
  assert.ok(rgb.pathname.endsWith(".webp"));
  assert.match(rgb.search, /dataset=a%20%2B%20%E9%9B%AA\.tif/);
  assert.equal(rgb.searchParams.get("type"), "rgb");
  assert.deepEqual(rgb.searchParams.getAll("bidx"), ["3", "1", "2"]);
  assert.deepEqual(rgb.searchParams.getAll("rescale"), ["0,100", "0,200", "0,300"]);
  assert.equal(rgb.searchParams.has("colormap_name"), false);
  assert.equal(rgb.searchParams.get("extension_fields"),
    '{"raster:tile":{"format":"webp","lossless":true,"tilesize":64}}');
  const isMaplibre = viewer === "maplibre";
  assert.deepEqual([...rgb.searchParams.keys()], [
    ...(isMaplibre ? [] : ["_v"]),
    "bidx", "bidx", "bidx", "dataset", "extension_fields", "extensions", "method",
    ...(isMaplibre ? ["mode"] : []),
    "opacity", "reproject", "resampling", "rescale", "rescale", "rescale", "type", "version",
    ...(isMaplibre ? ["_v"] : [])
  ]);
  elements.get("bidx").value = "";
  elements.get("format").value = "";
  const pseudocolor = new URL(vm.runInContext("tileUrl()", context));
  assert.ok(pseudocolor.pathname.endsWith(".png"));
  assert.equal(pseudocolor.searchParams.get("type"), "pseudocolor");
  assert.equal(pseudocolor.searchParams.get("colormap_name"), "viridis");
  assert.deepEqual(pseudocolor.searchParams.getAll("bidx"), ["1"]);
  assert.deepEqual(pseudocolor.searchParams.getAll("rescale"), ["0,100"]);

  if (isMaplibre) {
    vm.runInContext('controls.mode.value = "mosaic"; controls.stage.value = "after_channels"; controls.pixelSelection.value = "highest"; controls.rankChannel.value = "2"; syncSourceUi()', context);
    generated = vm.runInContext("tileUrl()", context);
    params = new URL(generated).searchParams;
    assert.ok(new URL(generated).pathname.startsWith("/mosaic/tiles/"));
    assert.deepEqual(JSON.parse(params.get("extensions")), [MOSAIC_SCHEMA, TILE_SCHEMA]);
    assert.equal(params.get("extension_fields"),
      '{"raster:mosaic":{"pixel_selection":"highest","rank_channel":2,"stage":"after_channels"},"raster:tile":{"format":"png","tilesize":64}}');
    assert.equal(params.get("version"), "3.0");
    assert.equal(params.has("dataset"), false);
    vm.runInContext('controls.pixelSelection.value = "first"; syncSourceUi()', context);
    assert.equal("rank_channel" in JSON.parse(new URL(vm.runInContext("tileUrl()", context)).searchParams.get("extension_fields"))["raster:mosaic"], false);
    assert.equal(elements.get("rank_channel").disabled, true);
    // A source refresh makes isStyleLoaded() false without another map load.
    // Applying again must immediately use the latest controls.
    maps[0].loaded = false;
    const before = requests.length;
    vm.runInContext('controls.expression.value = "b1+10"; controls.rescale.value = "0,10000"; controls.pixelSelection.value = "highest"; controls.rankChannel.value = "1"; document.getElementById("style-form").requestSubmit()', context);
    assert.ok(requests.length > before, "MapLibre dropped Apply while tiles were loading");
    const latestParams = new URL(requests.at(-1)).searchParams;
    assert.equal(latestParams.get("expression"), "b1+10");
    assert.equal(latestParams.get("rescale"), "0,10000");
    const latestMosaic = JSON.parse(latestParams.get("extension_fields"))["raster:mosaic"];
    assert.equal(latestMosaic.pixel_selection, "highest");
    assert.equal(latestMosaic.stage, "after_channels");
  }
  console.log(`${viewer}: delayed metadata, default ${defaultStretch}, explicit ${method ?? "auto"} passed`);
}
module.exports = async function checkViewer(viewer) {
  await checkViewerScenario(viewer);
  await checkViewerScenario(viewer, {defaultStretch: "minmax"});
  await checkViewerScenario(viewer, {method: "none", defaultStretch: "minmax"});
  for (const invalidFields of ["{", "null", "[]", "1", '{"raster:tile":null}', '{"raster:mosaic":[]}']) {
    await checkViewerScenario(viewer, {invalidFields});
  }
  if (viewer === "maplibre") {
    await checkViewerScenario(viewer, {page: "http://test/"});
    const page = new URL("maplibre.html", examples);
    await checkViewerScenario(viewer, {page, tileOrigin: "http://127.0.0.1:8080"});
    page.searchParams.set("tile_origin", "http://tiles.test/");
    await checkViewerScenario(viewer, {page, tileOrigin: "http://tiles.test"});
  }
};
