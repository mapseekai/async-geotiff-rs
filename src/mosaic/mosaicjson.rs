//! `MosaicJsonSource` — read-only consumer of a pre-built cogeo-mosaic
//! MosaicJSON document (quadkey index). Building the index is out of scope.

use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;

use crate::bounds::Bbox;
use crate::error::{AgError, AgResult};
use crate::mosaic::quadkey::{lookup, QuadkeyLookup};
use crate::mosaic::source::{
    AssetDiscovery, AssetRef, DiscoveredAssets, DiscoveryOptions, MosaicSource,
};
use crate::tms::{TileCoord, TileMatrixSet};

// MosaicJson mirrors the MosaicJSON 0.0.3 schema. Some fields are not
// interpreted by the renderer yet, but they are preserved so crate users can
// expose metadata or implement their own policy on top.
/// MosaicJSON 0.0.3 document.
#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct MosaicJson {
    /// MosaicJSON specification version; the source accepts `0.0.3`.
    pub mosaicjson: String,
    /// Optional human-readable mosaic name.
    #[serde(default)]
    pub name: Option<String>,
    /// Optional description retained from the document.
    #[serde(default)]
    pub description: Option<String>,
    /// Producer's dataset version, defaulting to `1.0.0`.
    #[serde(default = "default_version")]
    pub version: String,
    /// Attribution text retained for consuming applications.
    #[serde(default)]
    pub attribution: Option<String>,
    /// Declared minimum display zoom and default quadkey index zoom.
    pub minzoom: u8,
    /// Declared maximum display zoom; source lookup also supports other valid tiles.
    pub maxzoom: u8,
    /// Fixed length of the quadkeys in `tiles`; defaults to `minzoom`.
    #[serde(default)]
    pub quadkey_zoom: Option<u8>,
    /// WGS84 mosaic extent `[west, south, east, north]`; defaults to the world.
    #[serde(default = "world_bounds")]
    pub bounds: [f64; 4],
    /// Suggested `[longitude, latitude, zoom]`, discarded if outside the declared bounds.
    #[serde(default)]
    pub center: Option<[f64; 3]>,
    /// WebMercator quadkeys mapped to assets in paint order, first asset on top.
    pub tiles: HashMap<String, Vec<String>>,
    /// Producer's asset type hint, retained without changing transport selection.
    #[serde(default)]
    pub asset_type: Option<String>,
    /// Literal prefix prepended to every asset location during lookup.
    #[serde(default)]
    pub asset_prefix: Option<String>,
    /// Optional sample type name; unrecognized names are discarded by the source.
    #[serde(default)]
    pub data_type: Option<String>,
    /// Producer's RGBA color metadata; rendering uses the supplied Raster Style.
    #[serde(default)]
    pub colormap: BTreeMap<String, [f64; 4]>,
    /// Retained tile matrix metadata; it does not change the WebMercator index.
    #[serde(default)]
    pub tilematrixset: Option<Value>,
    /// Producer-defined layer metadata, retained without interpretation.
    #[serde(default)]
    pub layers: BTreeMap<String, Value>,
    /// Unrecognized top-level extension fields retained for callers.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Recognized MosaicJSON sample type hints; these do not override TIFF metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosaicDataType {
    /// Signed 8-bit integer samples.
    Int8,
    /// Signed 16-bit integer samples.
    Int16,
    /// Signed 32-bit integer samples.
    Int32,
    /// Signed 64-bit integer samples.
    Int64,
    /// Unsigned 8-bit integer samples.
    UInt8,
    /// Unsigned 16-bit integer samples.
    UInt16,
    /// Unsigned 32-bit integer samples.
    UInt32,
    /// Unsigned 64-bit integer samples.
    UInt64,
    /// Half-precision floating-point samples.
    Float16,
    /// Single-precision floating-point samples.
    Float32,
    /// Double-precision floating-point samples.
    Float64,
    /// Complex samples with signed 16-bit integer components.
    CInt16,
    /// Complex samples with signed 32-bit integer components.
    CInt32,
    /// Complex samples with single-precision floating-point components.
    CFloat32,
    /// Complex samples with double-precision floating-point components.
    CFloat64,
    /// Explicit producer declaration of another sample type.
    Other,
}

impl MosaicDataType {
    /// Parse a lowercase MosaicJSON type name, returning `None` for unknown names.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "int8" => Some(Self::Int8),
            "int16" => Some(Self::Int16),
            "int32" => Some(Self::Int32),
            "int64" => Some(Self::Int64),
            "uint8" => Some(Self::UInt8),
            "uint16" => Some(Self::UInt16),
            "uint32" => Some(Self::UInt32),
            "uint64" => Some(Self::UInt64),
            "float16" => Some(Self::Float16),
            "float32" => Some(Self::Float32),
            "float64" => Some(Self::Float64),
            "cint16" => Some(Self::CInt16),
            "cint32" => Some(Self::CInt32),
            "cfloat32" => Some(Self::CFloat32),
            "cfloat64" => Some(Self::CFloat64),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

fn world_bounds() -> [f64; 4] {
    [-180.0, -90.0, 180.0, 90.0]
}

fn default_version() -> String {
    "1.0.0".into()
}

/// A [`MosaicSource`] backed by a cogeo-mosaic MosaicJSON quadkey index.
///
/// Use [`str::parse`] to construct the source from a MosaicJSON document.
/// The quadkey index uses the WebMercatorQuad tile matrix.
#[derive(Clone)]
pub struct MosaicJsonSource {
    doc: Arc<MosaicJson>,
    tile_keys: Arc<Vec<String>>,
    quadkey_zoom: u8,
    bbox: Bbox,
}

impl FromStr for MosaicJsonSource {
    type Err = AgError;

    /// Parse and validate a MosaicJSON document from a JSON string.
    ///
    /// # Errors
    /// Returns [`AgError::Mosaic`] for invalid JSON or an invalid MosaicJSON document.
    fn from_str(json: &str) -> AgResult<Self> {
        let mut doc: MosaicJson = serde_json::from_str(json)
            .map_err(|e| AgError::Mosaic(format!("parse MosaicJSON: {e}")))?;
        validate_document(&mut doc)?;
        let quadkey_zoom = doc.quadkey_zoom.unwrap_or(doc.minzoom);
        let bounds = doc.bounds;
        let mut tile_keys: Vec<_> = doc.tiles.keys().cloned().collect();
        tile_keys.sort_unstable();
        Ok(Self {
            tile_keys: Arc::new(tile_keys),
            quadkey_zoom,
            bbox: Bbox::new(bounds[0], bounds[1], bounds[2], bounds[3]),
            doc: Arc::new(doc),
        })
    }
}

impl MosaicJsonSource {
    /// WGS84 bounds of the whole mosaic (mosaic-level, not per-asset).
    pub fn bounds(&self) -> Bbox {
        self.bbox
    }

    /// Parsed MosaicJSON document, including metadata and unknown extension
    /// fields preserved in [`MosaicJson::extra`].
    pub fn document(&self) -> &MosaicJson {
        &self.doc
    }
}

fn prefix_key_range(keys: &[String], prefix: &str) -> std::ops::Range<usize> {
    let start = keys.partition_point(|key| key.as_str() < prefix);
    let mut upper = prefix.to_owned();
    upper.push('4');
    let end = keys.partition_point(|key| key < &upper);
    start..end
}

fn validate_document(doc: &mut MosaicJson) -> AgResult<()> {
    if doc.mosaicjson != "0.0.3" {
        return Err(AgError::Mosaic(format!(
            "unsupported MosaicJSON version {}; expected 0.0.3",
            doc.mosaicjson
        )));
    }
    if doc.minzoom > 30 || doc.maxzoom > 30 {
        return Err(AgError::Mosaic(
            "minzoom/maxzoom must be between 0 and 30".into(),
        ));
    }
    if doc.maxzoom < doc.minzoom {
        return Err(AgError::Mosaic("maxzoom must be >= minzoom".into()));
    }
    let quadkey_zoom = doc.quadkey_zoom.unwrap_or(doc.minzoom);
    if quadkey_zoom > 30 || quadkey_zoom > doc.maxzoom {
        return Err(AgError::Mosaic(
            "quadkey_zoom must be between 0 and maxzoom".into(),
        ));
    }
    if doc.tiles.is_empty() {
        return Err(AgError::Mosaic("MosaicJSON has no tiles".into()));
    }
    for key in doc.tiles.keys() {
        if key.len() != usize::from(quadkey_zoom)
            || key.len() > 30
            || !key.bytes().all(|b| matches!(b, b'0'..=b'3'))
        {
            return Err(AgError::Mosaic(format!(
                "invalid quadkey {key:?}; expected length {quadkey_zoom}"
            )));
        }
    }
    if doc.bounds[0] > doc.bounds[2] || doc.bounds[1] > doc.bounds[3] {
        return Err(AgError::Mosaic(
            "bounds must be [left, bottom, right, top]".into(),
        ));
    }
    if let Some(center) = doc.center {
        let [lon, lat, zoom] = center;
        if lon < doc.bounds[0]
            || lon > doc.bounds[2]
            || lat < doc.bounds[1]
            || lat > doc.bounds[3]
            || zoom < f64::from(doc.minzoom)
            || zoom > f64::from(doc.maxzoom)
        {
            doc.center = None;
        }
    }
    if doc
        .data_type
        .as_deref()
        .and_then(MosaicDataType::parse)
        .is_none()
    {
        doc.data_type = None;
    }
    Ok(())
}

#[async_trait::async_trait]
impl MosaicSource for MosaicJsonSource {
    async fn statistics_assets(&self) -> AgResult<Vec<AssetRef>> {
        // A flat collection cannot represent per-quadkey coverage and paint order.
        if self.quadkey_zoom != 0 {
            return Err(AgError::query(
                "statistics",
                "MosaicJSON statistical stretch requires quadkey_zoom=0; partitioned statistics are unsupported",
            ));
        }
        self.assets_for_tile(TileCoord {
            tms: TileMatrixSet::WebMercatorQuad,
            z: 0,
            x: 0,
            y: 0,
        })
        .await
    }

    async fn assets_for_tile(&self, coord: TileCoord) -> AgResult<Vec<AssetRef>> {
        Ok(self
            .assets_for_tile_with_options(coord, &DiscoveryOptions::default())
            .await?
            .into_assets())
    }

    async fn statistics_assets_with_options(
        &self,
        options: &DiscoveryOptions,
    ) -> AgResult<DiscoveredAssets> {
        if self.quadkey_zoom != 0 {
            return Err(AgError::query("statistics", "MosaicJSON statistical stretch requires quadkey_zoom=0; partitioned statistics are unsupported"));
        }
        self.assets_for_tile_with_options(
            TileCoord {
                tms: TileMatrixSet::WebMercatorQuad,
                z: 0,
                x: 0,
                y: 0,
            },
            options,
        )
        .await
    }

    async fn assets_for_tile_with_options(
        &self,
        coord: TileCoord,
        options: &DiscoveryOptions,
    ) -> AgResult<DiscoveredAssets> {
        if coord.tms != TileMatrixSet::WebMercatorQuad {
            return Err(AgError::query(
                "tms",
                "MosaicJSON quadkey indexes only support WebMercatorQuad",
            ));
        }
        crate::tms::Tms::cached(coord.tms)?.validate_tile(coord.z, coord.x, coord.y)?;
        let source = self.clone();
        let options = options.clone();
        let permit = options.cpu_limiter.acquire().await?;
        let request = crate::request::RequestContext::current();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::request::RequestContext::run_blocking(request.as_ref(), || {
                let mut discovery = AssetDiscovery::new(options.clone());
                let mut add = |urls: &[String]| -> AgResult<()> {
                    for url in urls {
                        if let Some(request) = &request {
                            request.check()?;
                        }
                        let prefix = source.doc.asset_prefix.as_deref().unwrap_or("");
                        let asset_bytes = prefix
                            .len()
                            .checked_add(url.len())
                            .filter(|n| *n <= options.max_asset_bytes)
                            .ok_or_else(|| {
                                AgError::ResourceLimit(
                                    "asset URL exceeds discovery byte limit".into(),
                                )
                            })?;
                        if prefix.is_empty() {
                            discovery.push(url, url, source.bbox)?;
                        } else {
                            let _temporary = options.work_budget.try_reserve(asset_bytes as u64)?;
                            let full_url = format!("{prefix}{url}");
                            discovery.push(&full_url, &full_url, source.bbox)?;
                        }
                    }
                    Ok(())
                };
                match lookup(coord.z, coord.x, coord.y, source.quadkey_zoom) {
                    QuadkeyLookup::Exact(key) => {
                        if let Some(urls) = source.doc.tiles.get(&key) {
                            add(urls)?;
                        }
                    }
                    QuadkeyLookup::Prefix(prefix) => {
                        for key in &source.tile_keys[prefix_key_range(&source.tile_keys, &prefix)] {
                            if let Some(request) = &request {
                                request.check()?;
                            }
                            if let Some(urls) = source.doc.tiles.get(key) {
                                add(urls)?;
                            }
                        }
                    }
                }
                Ok(discovery.finish())
            })
        })
        .await
        .map_err(|e| AgError::Mosaic(format!("discovery join: {e}")))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"{
      "mosaicjson": "0.0.3",
      "name": "fixture",
      "version": "1.2.3",
      "attribution": "test",
      "minzoom": 7,
      "maxzoom": 12,
      "quadkey_zoom": 7,
      "bounds": [0.0, 0.0, 10.0, 10.0],
      "center": [5.0, 5.0, 8],
      "asset_type": "COG",
      "asset_prefix": "https://x/",
      "data_type": "uint16",
      "colormap": {"0": [0, 0, 0, 0]},
      "tilematrixset": {"id": "WebMercatorQuad"},
      "layers": {"rgb": {"bidx": ["b1", "b2", "b3"]}},
      "vendor:extension": {"ok": true},
      "tiles": {
        "1230123": ["a.tif", "b.tif"],
        "1230120": ["c.tif"]
      }
    }"#;

    fn coord_for_quadkey(quadkey: &str) -> TileCoord {
        let (mut x, mut y) = (0u32, 0u32);
        for ch in quadkey.chars() {
            x <<= 1;
            y <<= 1;
            match ch {
                '0' => {}
                '1' => x |= 1,
                '2' => y |= 1,
                '3' => {
                    x |= 1;
                    y |= 1;
                }
                _ => unreachable!(),
            }
        }
        TileCoord {
            tms: TileMatrixSet::WebMercatorQuad,
            z: quadkey.len() as u8,
            x,
            y,
        }
    }

    #[test]
    fn prefix_key_range_limits_candidates() {
        let keys = ["0000000", "1230120", "1230123", "2000000"]
            .map(str::to_owned)
            .to_vec();

        let matching = prefix_key_range(&keys, "123012");
        assert_eq!(&keys[matching], &["1230120", "1230123"]);

        let all = prefix_key_range(&keys, "");
        assert_eq!(all, 0..keys.len());
    }

    #[tokio::test]
    async fn invalid_coordinates_fail_before_quadkey_lookup() {
        let source: MosaicJsonSource = DOC.parse().unwrap();
        for (z, x, y) in [(1, 2, 0), (1, 0, 2), (33, 17, 19), (u8::MAX, 0, 0)] {
            let coord = TileCoord {
                tms: TileMatrixSet::WebMercatorQuad,
                z,
                x,
                y,
            };
            assert!(matches!(source.assets_for_tile(coord).await,
                Err(AgError::TileOutOfBounds { z: ez, x: ex, y: ey }) if (ez, ex, ey) == (z, x, y)));
            assert!(
                matches!(source.assets_for_tile_with_options(coord, &DiscoveryOptions::default()).await,
                Err(AgError::TileOutOfBounds { z: ez, x: ex, y: ey }) if (ez, ex, ey) == (z, x, y))
            );
        }
    }

    #[tokio::test]
    async fn lower_zoom_unions_matching_prefix_assets() {
        let source: MosaicJsonSource = DOC.parse().unwrap();
        let got = source
            .assets_for_tile(coord_for_quadkey("123012"))
            .await
            .unwrap();
        let urls: Vec<_> = got.iter().map(|asset| asset.url.as_str()).collect();

        assert_eq!(
            urls,
            vec!["https://x/c.tif", "https://x/a.tif", "https://x/b.tif"]
        );
    }

    #[tokio::test]
    async fn zoom_zero_empty_prefix_returns_all_assets() {
        let source: MosaicJsonSource = DOC.parse().unwrap();
        let got = source.assets_for_tile(coord_for_quadkey("")).await.unwrap();
        let urls: Vec<_> = got.iter().map(|asset| asset.url.as_str()).collect();

        assert_eq!(
            urls,
            vec!["https://x/c.tif", "https://x/a.tif", "https://x/b.tif"]
        );
    }

    #[tokio::test]
    async fn exact_zoom_returns_listed_assets() {
        let s: MosaicJsonSource = DOC.parse().unwrap();
        let got = s
            .assets_for_tile(coord_for_quadkey("1230123"))
            .await
            .unwrap();
        let urls: Vec<_> = got.iter().map(|a| a.url.as_str()).collect();
        assert_eq!(urls, vec!["https://x/a.tif", "https://x/b.tif"]);
    }

    #[test]
    fn preserves_mosaicjson_003_metadata_and_unknown_fields() {
        let s: MosaicJsonSource = DOC.parse().unwrap();
        let doc = s.document();
        assert_eq!(doc.name.as_deref(), Some("fixture"));
        assert_eq!(doc.version, "1.2.3");
        assert_eq!(doc.attribution.as_deref(), Some("test"));
        assert_eq!(doc.center, Some([5.0, 5.0, 8.0]));
        assert_eq!(doc.asset_type.as_deref(), Some("COG"));
        assert_eq!(doc.asset_prefix.as_deref(), Some("https://x/"));
        assert_eq!(doc.data_type.as_deref(), Some("uint16"));
        assert_eq!(doc.colormap["0"], [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(doc.tilematrixset.as_ref().unwrap()["id"], "WebMercatorQuad");
        assert!(doc.layers.contains_key("rgb"));
        assert!(doc.extra.contains_key("vendor:extension"));
    }

    #[tokio::test]
    async fn bounded_discovery_counts_unique_urls_and_keeps_leases() {
        let doc = r#"{"mosaicjson":"0.0.3","minzoom":0,"maxzoom":1,"quadkey_zoom":0,"tiles":{"": ["a", "a", "b"]}}"#;
        let source: MosaicJsonSource = doc.parse().unwrap();
        let budget = crate::work_budget::WorkBudget::new(4096);
        let options = DiscoveryOptions {
            max_assets: 2,
            work_budget: budget.clone(),
            ..DiscoveryOptions::default()
        };
        let assets = source
            .statistics_assets_with_options(&options)
            .await
            .unwrap();
        assert_eq!(
            assets
                .assets()
                .iter()
                .map(|a| a.url.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(budget.used_bytes() > 0);
        drop(assets);
        assert_eq!(budget.used_bytes(), 0);
        let capped = DiscoveryOptions {
            max_assets: 1,
            ..options.clone()
        };
        assert!(source
            .assets_for_tile_with_options(coord_for_quadkey(""), &capped)
            .await
            .is_err());
        assert!(source
            .statistics_assets_with_options(&capped)
            .await
            .is_err());
        assert_eq!(budget.used_bytes(), 0);
        let tiny = DiscoveryOptions {
            max_asset_bytes: 1,
            ..options
        };
        assert!(matches!(
            source.statistics_assets_with_options(&tiny).await,
            Err(AgError::ResourceLimit(_))
        ));
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn syntax_and_document_validation_report_mosaic_errors() {
        let empty_tiles = r#"{"mosaicjson":"0.0.3","minzoom":1,"maxzoom":2,"bounds":[-180,-90,180,90],"tiles":{}}"#;
        let result: AgResult<MosaicJsonSource> = empty_tiles.parse();
        assert!(matches!(result, Err(AgError::Mosaic(msg)) if msg.contains("has no tiles")));
        let result: AgResult<MosaicJsonSource> = "{".parse();
        assert!(matches!(result, Err(AgError::Mosaic(msg)) if msg.contains("parse MosaicJSON")));
    }

    #[tokio::test]
    async fn rejects_non_webmercator_tile_matrix_set() {
        let s: MosaicJsonSource = DOC.parse().unwrap();
        let coord = TileCoord {
            tms: TileMatrixSet::WorldCrs84Quad,
            z: 7,
            x: 0,
            y: 0,
        };
        assert!(matches!(s.assets_for_tile(coord).await,
            Err(AgError::Query { name, .. }) if name == "tms"));
        assert!(
            matches!(s.assets_for_tile_with_options(coord, &DiscoveryOptions::default()).await,
            Err(AgError::Query { name, .. }) if name == "tms")
        );
    }

    #[test]
    fn invalid_optional_data_type_is_ignored() {
        let doc = r#"{
          "mosaicjson": "0.0.3",
          "minzoom": 1,
          "maxzoom": 2,
          "quadkey_zoom": 1,
          "bounds": [-180, -90, 180, 90],
          "data_type": "bogus",
          "tiles": {"0": ["a.tif"]}
        }"#;
        let s: MosaicJsonSource = doc.parse().unwrap();
        assert!(s.document().data_type.is_none());
    }

    #[test]
    fn invalid_quadkey_zoom_or_key_is_error() {
        let bad_zoom = r#"{
          "mosaicjson": "0.0.3",
          "minzoom": 1,
          "maxzoom": 2,
          "quadkey_zoom": 3,
          "bounds": [-180, -90, 180, 90],
          "tiles": {"000": ["a.tif"]}
        }"#;
        let result: AgResult<MosaicJsonSource> = bad_zoom.parse();
        assert!(result.is_err());

        let bad_key = r#"{
          "mosaicjson": "0.0.3",
          "minzoom": 1,
          "maxzoom": 2,
          "quadkey_zoom": 1,
          "bounds": [-180, -90, 180, 90],
          "tiles": {"04": ["a.tif"]}
        }"#;
        let result: AgResult<MosaicJsonSource> = bad_key.parse();
        assert!(result.is_err());
    }
}
