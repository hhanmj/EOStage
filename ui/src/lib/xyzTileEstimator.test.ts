import test from "node:test";
import assert from "node:assert/strict";
import {
  XYZ_JPEG_MAX_DIMENSION,
  XYZ_MAX_TILES_ARCHIVE,
  XYZ_MAX_TILES_BIGTIFF,
  XYZ_MAX_TILES_MOSAIC,
  XYZ_MAX_TILES_PNG_JPG,
  XYZ_MAX_TILES_SINGLE_ARCHIVE,
  estimateXyzTilesForBbox,
  formatCompactZoomRanges,
  formatTileCount,
  formatXyzByteSize,
  getXyzMaxTilesLimit,
  getXyzSourceMaxZoom,
  isGcj02XyzSource,
  lat2tile,
  lon2tile,
  normalizeXyzZooms,
} from "./xyzTileEstimator.ts";

test("lon2tile and lat2tile compute exact Web Mercator Z15 slippy coordinates", () => {
  // Hefei center (~117.28, 31.86) at Z15 (n = 32768)
  const x = lon2tile(117.28, 15);
  const y = lat2tile(31.86, 15);
  assert.equal(x, Math.floor(((117.28 + 180) / 360) * 32768));
  assert.ok(y > 0 && y < 32768);
  assert.equal(lon2tile(-180, 10), 0);
  assert.equal(lon2tile(180, 10), 1023);
});

test("normalizeXyzZooms deduplicates, sorts 1..22, and falls back cleanly", () => {
  assert.deepEqual(normalizeXyzZooms([18, 15, 15, 25, 0, 10]), [10, 15, 18]);
  assert.deepEqual(normalizeXyzZooms([], 16), [16]);
});

test("estimateXyzTilesForBbox sums tiles and scales output bytes across zoom levels & formats", () => {
  const bbox = { west: 117.15, south: 31.78, east: 117.35, north: 31.94 };
  const deflateEst = estimateXyzTilesForBbox(bbox, [12, 14], {
    format: "gtiff",
    compression: "DEFLATE",
    includeOverviews: false,
  });
  const noneEst = estimateXyzTilesForBbox(bbox, [12, 14], {
    format: "gtiff",
    compression: "NONE",
    includeOverviews: true,
  });
  const mbtilesEst = estimateXyzTilesForBbox(bbox, [12, 14], {
    format: "mbtiles",
  });

  assert.ok(deflateEst && noneEst && mbtilesEst);
  assert.equal(deflateEst.perZoom.length, 2);
  assert.equal(
    deflateEst.totalTiles,
    deflateEst.perZoom[0].tileCount + deflateEst.perZoom[1].tileCount,
  );
  assert.equal(deflateEst.maxWidthPx, deflateEst.perZoom[1].widthPx);
  assert.equal(deflateEst.maxHeightPx, deflateEst.perZoom[1].heightPx);
  assert.ok(deflateEst.totalEstimatedOutputBytes < noneEst.totalEstimatedOutputBytes);
  assert.ok(mbtilesEst.totalEstimatedOutputBytes > 0);
  assert.equal(deflateEst.exceedsHardLimit, false);
  assert.equal(deflateEst.exceedsSafeLimit, false);
  assert.equal(deflateEst.needsCogStagingDisk, false);
  assert.equal(deflateEst.clippedByPolygon, false);
  assert.equal(deflateEst.savedTilesByClip, 0);
  assert.ok(
    deflateEst.estimatedPeakMemoryBytes >= 32 * 1024 * 1024 &&
      deflateEst.estimatedPeakMemoryBytes <= 128 * 1024 * 1024,
  );

  const cogEst = estimateXyzTilesForBbox(bbox, [12, 14], {
    format: "cog",
    compression: "DEFLATE",
    includeOverviews: true,
  });
  assert.ok(cogEst);
  assert.equal(cogEst.needsCogStagingDisk, true);
  assert.equal(mbtilesEst.estimatedPeakMemoryBytes, 24 * 1024 * 1024);
});

test("formatTileCount and formatXyzByteSize format KB, MB, and GB readably", () => {
  assert.equal(formatTileCount(12345), "12,345");
  assert.equal(formatXyzByteSize(512 * 1024), "512 KB");
  assert.equal(formatXyzByteSize(24.5 * 1024 * 1024), "24.5 MB");
  assert.equal(formatXyzByteSize(2.35 * 1024 * 1024 * 1024), "2.35 GB");
});

test("xyzTileEstimator enforces per-source maxZoom, 500k BigTIFF / 65536 PNG-JPG / 2M PMTiles-MBTiles ceilings, compression ratios, and JPEG 65535 px guard", () => {
  assert.equal(getXyzSourceMaxZoom("nasa_blue_marble"), 8);
  assert.equal(getXyzSourceMaxZoom("nasa_modis_terra_true_color"), 9);
  assert.equal(getXyzSourceMaxZoom("nasa_viirs_snpp_true_color"), 9);
  assert.equal(getXyzSourceMaxZoom("tianditu_terrain"), 14);
  assert.equal(getXyzSourceMaxZoom("tianditu_terrain_label"), 14);
  assert.equal(getXyzSourceMaxZoom("tianditu_terrain_labels"), 14);
  assert.equal(getXyzSourceMaxZoom("tiandituterrainlabel"), 14);
  assert.equal(getXyzSourceMaxZoom("eox_sentinel2_2024"), 14);
  assert.equal(getXyzSourceMaxZoom("eoxsentinel22024"), 14);
  assert.equal(getXyzSourceMaxZoom("eoxsentinel2"), 14);
  assert.equal(getXyzSourceMaxZoom("s2cloudless"), 14);
  assert.equal(getXyzSourceMaxZoom("carto_light"), 16);
  assert.equal(getXyzSourceMaxZoom("opentopomap"), 17);
  assert.equal(getXyzSourceMaxZoom("tianditu_satellite"), 18);
  assert.equal(getXyzSourceMaxZoom("tianditu_vector"), 18);
  assert.equal(getXyzSourceMaxZoom("tianditu_satellite_label"), 18);
  assert.equal(getXyzSourceMaxZoom("tianditu_satellite_labels"), 18);
  assert.equal(getXyzSourceMaxZoom("tianditusatellitelabel"), 18);
  assert.equal(getXyzSourceMaxZoom("tianditu_image_label"), 18);
  assert.equal(getXyzSourceMaxZoom("tianditu_vector_label"), 18);
  assert.equal(getXyzSourceMaxZoom("tianditu_vector_labels"), 18);
  assert.equal(getXyzSourceMaxZoom("tiandituvectorlabel"), 18);
  assert.equal(getXyzSourceMaxZoom("gaode_satellite"), 18);
  assert.equal(getXyzSourceMaxZoom("osm"), 19);
  assert.equal(getXyzSourceMaxZoom("arcgis_topo"), 19);
  assert.equal(getXyzSourceMaxZoom("arcgis_satellite"), 20);
  assert.equal(getXyzSourceMaxZoom("esri_wayback"), 20);
  assert.equal(getXyzSourceMaxZoom("wayback_3692"), 20);
  assert.equal(getXyzSourceMaxZoom("google_satellite"), 21);

  const probedOver = estimateXyzTilesForBbox(
    { west: 117.27, south: 31.85, east: 117.28, north: 31.86 },
    [20],
    { source: "esri_wayback", maxZoomOverride: 19 },
  );
  assert.ok(probedOver);
  assert.equal(probedOver.maxZoom, 19);
  assert.equal(probedOver.exceedsSourceMaxZoom, true);
  assert.equal(getXyzSourceMaxZoom("custom"), 22);

  assert.deepEqual(normalizeXyzZooms([15, 19, 22], 15, "tianditu_satellite"), [15]);
  assert.deepEqual(normalizeXyzZooms([20], 15, "tianditu_satellite"), [15]);
  assert.deepEqual(normalizeXyzZooms([18, 20], 15, "arcgis_satellite"), [18, 20]);

  assert.equal(XYZ_MAX_TILES_BIGTIFF, 500_000);
  assert.equal(XYZ_MAX_TILES_MOSAIC, 500_000);
  assert.equal(XYZ_MAX_TILES_PNG_JPG, 65_536);
  assert.equal(getXyzMaxTilesLimit("gtiff", true), 500_000);
  assert.equal(getXyzMaxTilesLimit("gtiff", true, 32768), 2_000_000);
  assert.equal(getXyzMaxTilesLimit("cog", true), 500_000);
  assert.equal(getXyzMaxTilesLimit("envi", true), 500_000);
  assert.equal(getXyzMaxTilesLimit("vrt", false), 500_000);
  assert.equal(getXyzMaxTilesLimit("png", true), 65_536);
  assert.equal(getXyzMaxTilesLimit("jpg", true), 65_536);
  assert.equal(getXyzMaxTilesLimit("mbtiles", true), XYZ_MAX_TILES_SINGLE_ARCHIVE);
  assert.equal(getXyzMaxTilesLimit("pmtiles", true), XYZ_MAX_TILES_SINGLE_ARCHIVE);
  assert.equal(getXyzMaxTilesLimit("pmtiles", false), XYZ_MAX_TILES_SINGLE_ARCHIVE);
  assert.equal(getXyzMaxTilesLimit("zip", false), XYZ_MAX_TILES_ARCHIVE);
  assert.equal(getXyzMaxTilesLimit("raw_folder", false), XYZ_MAX_TILES_ARCHIVE);

  // Compression ratios: JPEG 75 (~0.18x) < Deflate (~0.55x) < LZW (~0.65x); pyramids = x1.33
  const ratioBox = { west: 117.2, south: 31.8, east: 117.3, north: 31.9 };
  const jpegEst = estimateXyzTilesForBbox(ratioBox, [13], {
    format: "gtiff",
    compression: "JPEG_75",
    includeOverviews: false,
  });
  const deflateEst = estimateXyzTilesForBbox(ratioBox, [13], {
    format: "gtiff",
    compression: "DEFLATE",
    includeOverviews: false,
  });
  const deflatePyrEst = estimateXyzTilesForBbox(ratioBox, [13], {
    format: "gtiff",
    compression: "DEFLATE",
    includeOverviews: true,
  });
  const lzwEst = estimateXyzTilesForBbox(ratioBox, [13], {
    format: "gtiff",
    compression: "LZW",
    includeOverviews: false,
  });
  assert.ok(jpegEst && deflateEst && deflatePyrEst && lzwEst);
  assert.ok(jpegEst.totalEstimatedOutputBytes < deflateEst.totalEstimatedOutputBytes);
  assert.ok(deflateEst.totalEstimatedOutputBytes < lzwEst.totalEstimatedOutputBytes);
  assert.equal(
    Math.round(deflateEst.totalEstimatedOutputBytes * 1.33),
    deflatePyrEst.totalEstimatedOutputBytes,
  );

  // ~125k tiles at Z18: rejected under PNG/JPG single image (65,536) but accepted under BigTIFF (500k) & MBTiles/PMTiles (2M)
  const midBbox = { west: 117.0, south: 31.6, east: 117.5, north: 32.0 };
  const pngMid = estimateXyzTilesForBbox(midBbox, [18], {
    source: "arcgis_satellite",
    exportFormat: "png",
    stitchMosaic: true,
  });
  const gtiffMid = estimateXyzTilesForBbox(midBbox, [18], {
    source: "arcgis_satellite",
    exportFormat: "gtiff",
    stitchMosaic: true,
  });
  const mbtMid = estimateXyzTilesForBbox(midBbox, [18], {
    source: "arcgis_satellite",
    exportFormat: "mbtiles",
    stitchMosaic: true,
  });
  const pmtMid = estimateXyzTilesForBbox(midBbox, [18], {
    source: "arcgis_satellite",
    exportFormat: "pmtiles",
    stitchMosaic: true,
  });
  assert.ok(pngMid && gtiffMid && mbtMid && pmtMid);
  assert.equal(gtiffMid.totalTiles, mbtMid.totalTiles);
  assert.equal(pmtMid.totalTiles, mbtMid.totalTiles);
  assert.equal(pmtMid.estimatedPeakMemoryBytes, 24 * 1024 * 1024);
  assert.ok(gtiffMid.totalTiles > 65_536 && gtiffMid.totalTiles <= 500_000);
  assert.equal(pngMid.exceedsHardLimit, true);
  assert.equal(gtiffMid.exceedsHardLimit, false);
  assert.equal(gtiffMid.suggestsGridSplit, false);
  assert.equal(mbtMid.exceedsHardLimit, false);
  assert.equal(pmtMid.exceedsHardLimit, false);

  // ~750k tiles exceeds single BigTIFF (500k) -> suggestsGridSplit=true, passes when gridSplitMaxPx enabled or MBTiles/PMTiles (2M)
  const largeBbox = { west: 116.4, south: 31.1, east: 117.6, north: 32.1 };
  const zipLarge = estimateXyzTilesForBbox(largeBbox, [18], {
    source: "tianditu_satellite",
    exportFormat: "zip",
    stitchMosaic: false,
  });
  const gtiffLarge = estimateXyzTilesForBbox(largeBbox, [18], {
    source: "tianditu_satellite",
    exportFormat: "gtiff",
    stitchMosaic: true,
  });
  const gtiffSplitLarge = estimateXyzTilesForBbox(largeBbox, [18], {
    source: "tianditu_satellite",
    exportFormat: "gtiff",
    stitchMosaic: true,
    gridSplitMaxPx: 32768,
  });
  const mbtLarge = estimateXyzTilesForBbox(largeBbox, [18], {
    source: "tianditu_satellite",
    exportFormat: "mbtiles",
    stitchMosaic: false,
  });
  const pmtLarge = estimateXyzTilesForBbox(largeBbox, [18], {
    source: "tianditu_satellite",
    exportFormat: "pmtiles",
    stitchMosaic: false,
  });
  assert.ok(zipLarge && gtiffLarge && gtiffSplitLarge && mbtLarge && pmtLarge);
  assert.equal(zipLarge.maxTilesLimit, 200_000);
  assert.equal(zipLarge.exceedsHardLimit, true);
  assert.equal(gtiffLarge.maxTilesLimit, 500_000);
  assert.equal(gtiffLarge.exceedsHardLimit, true);
  assert.equal(gtiffLarge.suggestsGridSplit, true);
  assert.equal(gtiffSplitLarge.maxTilesLimit, 2_000_000);
  assert.equal(gtiffSplitLarge.exceedsHardLimit, false);
  assert.equal(gtiffSplitLarge.suggestsGridSplit, false);
  assert.equal(mbtLarge.maxTilesLimit, 2_000_000);
  assert.equal(mbtLarge.exceedsHardLimit, false);
  assert.equal(pmtLarge.maxTilesLimit, 2_000_000);
  assert.equal(pmtLarge.exceedsHardLimit, false);

  // > 2M tiles fails even in single-archive streaming mode (PMTiles)
  const hugeEst = estimateXyzTilesForBbox(
    { west: 115.0, south: 30.0, east: 118.0, north: 33.0 },
    [18],
    { source: "tianditu_satellite", exportFormat: "pmtiles", stitchMosaic: false },
  );
  assert.ok(hugeEst);
  assert.equal(hugeEst.maxTilesLimit, 2_000_000);
  assert.equal(hugeEst.exceedsHardLimit, true);

  // Out-of-ceiling zoom flagged explicitly
  const overZoom = estimateXyzTilesForBbox(
    { west: 117.27, south: 31.85, east: 117.28, north: 31.86 },
    [20],
    { source: "tianditu_satellite", exportFormat: "gtiff", stitchMosaic: true },
  );
  assert.ok(overZoom);
  assert.equal(overZoom.maxZoom, 18);
  assert.equal(overZoom.exceedsSourceMaxZoom, true);

  // Wide strip < 65,536 tiles but > 65,535 px triggers JPEG dimension guard
  const jpgStrip = estimateXyzTilesForBbox(
    { west: 117.0, south: 31.85, east: 117.45, north: 31.8505 },
    [18],
    { source: "arcgis_satellite", exportFormat: "jpg", stitchMosaic: true },
  );
  assert.ok(jpgStrip);
  assert.equal(jpgStrip.exceedsHardLimit, false);
  assert.ok(jpgStrip.maxGridWidthPx > XYZ_JPEG_MAX_DIMENSION);
  assert.equal(jpgStrip.exceedsJpegDimensionLimit, true);
});

test("quadtree polygon-first estimation prunes non-rectangular AOIs, respects holes & GCJ-02, and enforces limit post-pruning", () => {
  // Diamond polygon occupies ~50% of its bounding box
  const diamondBbox = { west: 117.0, south: 31.5, east: 117.4, north: 31.9 };
  const diamondGeoJson = {
    type: "Polygon",
    coordinates: [
      [
        [117.2, 31.5],
        [117.4, 31.7],
        [117.2, 31.9],
        [117.0, 31.7],
        [117.2, 31.5],
      ],
    ],
  };

  const unclipped = estimateXyzTilesForBbox(diamondBbox, [15], {
    source: "arcgis_satellite",
    exportFormat: "pmtiles",
    clipToAoi: false,
    aoiGeometry: diamondGeoJson,
  });
  const clipped = estimateXyzTilesForBbox(diamondBbox, [15], {
    source: "arcgis_satellite",
    exportFormat: "pmtiles",
    clipToAoi: true,
    aoiGeometry: diamondGeoJson,
  });
  assert.ok(unclipped && clipped);
  assert.equal(unclipped.clippedByPolygon, false);
  assert.equal(clipped.clippedByPolygon, true);
  assert.equal(clipped.rawRectTotalTiles, unclipped.totalTiles);
  assert.ok(clipped.totalTiles < unclipped.totalTiles * 0.65);
  assert.ok(clipped.savedTilesByClip > 0);
  assert.ok(clipped.savedPercentByClip >= 35 && clipped.savedPercentByClip <= 55);

  // Polygon with a large interior hole removes interior tiles
  const holedGeoJson = {
    type: "Polygon",
    coordinates: [
      [
        [117.0, 31.5],
        [117.4, 31.5],
        [117.4, 31.9],
        [117.0, 31.9],
        [117.0, 31.5],
      ],
      [
        [117.1, 31.6],
        [117.3, 31.6],
        [117.3, 31.8],
        [117.1, 31.8],
        [117.1, 31.6],
      ],
    ],
  };
  const holedEst = estimateXyzTilesForBbox(diamondBbox, [15], {
    source: "arcgis_satellite",
    exportFormat: "pmtiles",
    clipToAoi: true,
    aoiGeometry: holedGeoJson,
  });
  assert.ok(holedEst);
  assert.equal(holedEst.clippedByPolygon, true);
  assert.ok(holedEst.savedPercentByClip >= 15);

  // Narrow diagonal corridor: bbox > 65,536 tiles at Z18 (exceeds PNG single-image cap),
  // but clipped polygon is far below 65,536 -> accepted!
  const corridorBbox = { west: 117.0, south: 31.5, east: 117.6, north: 32.1 };
  const corridorGeoJson = {
    type: "Polygon",
    coordinates: [
      [
        [117.0, 31.5],
        [117.02, 31.5],
        [117.6, 32.08],
        [117.6, 32.1],
        [117.58, 32.1],
        [117.0, 31.52],
        [117.0, 31.5],
      ],
    ],
  };
  const corridorUnclipped = estimateXyzTilesForBbox(corridorBbox, [18], {
    source: "arcgis_satellite",
    exportFormat: "png",
    stitchMosaic: true,
    clipToAoi: false,
    aoiGeometry: corridorGeoJson,
  });
  const corridorClipped = estimateXyzTilesForBbox(corridorBbox, [18], {
    source: "arcgis_satellite",
    exportFormat: "png",
    stitchMosaic: true,
    clipToAoi: true,
    aoiGeometry: corridorGeoJson,
  });
  assert.ok(corridorUnclipped && corridorClipped);
  assert.ok(corridorUnclipped.totalTiles > 65_536);
  assert.equal(corridorUnclipped.exceedsHardLimit, true);
  assert.equal(corridorClipped.clippedByPolygon, true);
  assert.ok(corridorClipped.totalTiles < 65_536);
  assert.equal(corridorClipped.exceedsHardLimit, false);
  assert.ok(corridorClipped.savedPercentByClip >= 80);

  // GCJ-02 alignment works cleanly on China coordinates
  const gaodeClipped = estimateXyzTilesForBbox(diamondBbox, [15], {
    source: "gaode_satellite",
    exportFormat: "pmtiles",
    clipToAoi: true,
    aoiGeometry: diamondGeoJson,
  });
  assert.ok(gaodeClipped);
  assert.equal(gaodeClipped.clippedByPolygon, true);
  assert.ok(gaodeClipped.savedTilesByClip > 0);
});

test("estimateXyzTilesForBbox accounts for overlay traffic without inflating tile cap and detects datum mismatch", () => {
  const bbox = { west: 117.2, south: 31.8, east: 117.3, north: 31.9 };
  const plain = estimateXyzTilesForBbox(bbox, [13], {
    source: "arcgis_satellite",
    exportFormat: "gtiff",
  });
  const withTdtOverlay = estimateXyzTilesForBbox(bbox, [13], {
    source: "arcgis_satellite",
    exportFormat: "gtiff",
    overlaySource: "tianditu_cia",
  });
  const withGaodeMismatch = estimateXyzTilesForBbox(bbox, [13], {
    source: "arcgis_satellite",
    exportFormat: "gtiff",
    overlaySource: "gaode_labels",
  });
  const gaodeMatched = estimateXyzTilesForBbox(bbox, [13], {
    source: "gaode_satellite",
    exportFormat: "gtiff",
    overlaySource: "gaode_labels",
  });
  assert.ok(plain && withTdtOverlay && withGaodeMismatch && gaodeMatched);
  assert.equal(withTdtOverlay.totalTiles, plain.totalTiles);
  assert.ok(withTdtOverlay.totalNetworkDownloadBytes > plain.totalNetworkDownloadBytes);
  assert.equal(withTdtOverlay.overlayActive, true);
  assert.equal(withTdtOverlay.overlayDatumMismatch, false);
  assert.equal(withGaodeMismatch.overlayDatumMismatch, true);
  assert.equal(gaodeMatched.overlayDatumMismatch, false);

  // Estimator GCJ-02 detection matches planner across autonavi/amap/qq/gtimg domains
  assert.equal(
    isGcj02XyzSource("custom", "auto", "https://rt0.map.gtimg.com/tile?z={z}&x={x}&y={y}"),
    true,
  );
  assert.equal(
    isGcj02XyzSource("custom", "auto", "https://p0.map.qq.com/sateTiles/{z}/{x}/{y}.jpg"),
    true,
  );
  assert.equal(
    isGcj02XyzSource("custom", "wgs84", "https://rt0.map.gtimg.com/tile?z={z}&x={x}&y={y}"),
    false,
  );
});

test("formatCompactZoomRanges condenses contiguous runs and deduplicates unsorted zooms", () => {
  assert.equal(formatCompactZoomRanges([]), "");
  assert.equal(formatCompactZoomRanges([12]), "Z12");
  assert.equal(
    formatCompactZoomRanges([10, 11, 12, 13, 14, 15, 16, 17, 18, 19]),
    "Z10–19",
  );
  assert.equal(formatCompactZoomRanges([14, 10, 11, 10]), "Z10–11, Z14");
  assert.equal(formatCompactZoomRanges([10, 12, 14]), "Z10, Z12, Z14");
});
